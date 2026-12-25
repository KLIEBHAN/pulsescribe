//! GitHub Releases discovery, SHA-256 verification, and streamed update downloads.

use std::fs::OpenOptions;
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use reqwest::Client;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub const GITHUB_REPOSITORY: &str = "KLIEBHAN/pulsescribe";
pub const GITHUB_LATEST_RELEASE_URL: &str =
    "https://api.github.com/repos/KLIEBHAN/pulsescribe/releases/latest";
pub const GITHUB_RELEASES_DOWNLOAD_BASE: &str =
    "https://github.com/KLIEBHAN/pulsescribe/releases/download";

/// True when this binary was compiled with local offline ASR backends (Full variant).
pub const IS_FULL_VARIANT: bool = cfg!(any(
    feature = "local-whisper",
    feature = "local-sherpa",
    feature = "local-coreml"
));

/// Upper bound on any downloaded installer package (2 GiB).
pub const MAX_PACKAGE_BYTES: u64 = 2 * 1024 * 1024 * 1024;
/// Upper bound on release metadata and `SHA256SUMS.txt` payloads (1 MiB).
pub const MAX_METADATA_BYTES: usize = 1024 * 1024;

const METADATA_REQUEST_TIMEOUT: Duration = Duration::from_secs(15);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const READ_INACTIVITY_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_RELEASE_NOTES_CHARS: usize = 4_000;
const INSTALL_NOTES_MARKER: &str = "<!-- install-notes -->";

/// Lifecycle phase of the in-app updater state machine.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpdatePhase {
    #[default]
    Idle,
    Checking,
    Available,
    Downloading,
    Preparing,
    Ready,
    Error,
}

/// Which stage failed when [`UpdatePhase::Error`] is reported.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpdateErrorContext {
    Check,
    Download,
    Install,
}

/// Verified metadata for a newer stable GitHub Release asset matching this platform/variant.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateOffer {
    pub version: String,
    pub tag_name: String,
    pub release_url: String,
    pub release_notes: String,
    pub asset_name: Option<String>,
    pub asset_url: Option<String>,
    pub size: Option<u64>,
    pub sha256: Option<String>,
}

/// Snapshot emitted to the tray menu and Settings WebView.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateStateSnapshot {
    pub current_version: String,
    pub status: UpdatePhase,
    pub latest_version: Option<String>,
    pub release_url: Option<String>,
    pub release_notes: Option<String>,
    pub asset_name: Option<String>,
    pub percent: u8,
    pub automatic: bool,
    pub can_install_in_app: bool,
    pub manual: bool,
    /// Unix time in milliseconds of the last check that got an answer.
    pub checked_at_ms: Option<u64>,
    pub hint: Option<String>,
    pub error: Option<String>,
    pub error_context: Option<UpdateErrorContext>,
}

impl UpdateStateSnapshot {
    pub fn idle(current_version: impl Into<String>, can_install_in_app: bool) -> Self {
        Self {
            current_version: current_version.into(),
            status: UpdatePhase::Idle,
            latest_version: None,
            release_url: None,
            release_notes: None,
            asset_name: None,
            percent: 0,
            automatic: false,
            can_install_in_app,
            manual: false,
            checked_at_ms: None,
            hint: None,
            error: None,
            error_context: None,
        }
    }
}

#[derive(Debug, Deserialize)]
pub struct GitHubRelease {
    pub tag_name: String,
    #[serde(default)]
    pub draft: bool,
    #[serde(default)]
    pub prerelease: bool,
    pub html_url: Option<String>,
    pub body: Option<String>,
    #[serde(default)]
    pub assets: Vec<GitHubReleaseAsset>,
}

#[derive(Debug, Deserialize)]
pub struct GitHubReleaseAsset {
    pub name: String,
    pub size: u64,
    pub digest: Option<String>,
}

/// HTTP client wrapper enforcing per-hop HTTPS-only redirects and bounded timeouts
/// at the type boundary for every updater network call.
#[derive(Debug, Clone)]
pub struct UpdaterHttpClient(Client);

impl UpdaterHttpClient {
    /// Construct a hardened updater HTTP client refusing any non-HTTPS redirect hop
    /// and enforcing bounded connection + read-inactivity timeouts.
    pub fn new() -> Result<Self, String> {
        let policy = reqwest::redirect::Policy::custom(|attempt| {
            if attempt.url().scheme() != "https" {
                return attempt.error("Update request redirected to an insecure address.");
            }
            if attempt.previous().len() >= 10 {
                return attempt.error("Too many redirects while fetching update.");
            }
            attempt.follow()
        });
        Client::builder()
            .user_agent(format!("PulseScribe/{}", env!("CARGO_PKG_VERSION")))
            .connect_timeout(CONNECT_TIMEOUT)
            .read_timeout(READ_INACTIVITY_TIMEOUT)
            .redirect(policy)
            .build()
            .map(Self)
            .map_err(|err| format!("Failed to initialize updater HTTP client: {err}"))
    }

    fn inner(&self) -> &Client {
        &self.0
    }
}

/// Parse a `vX.Y.Z` or `X.Y.Z` semantic version prefix (ignoring optional pre-release/build suffix).
pub fn parse_semver(raw: &str) -> Option<(u64, u64, u64)> {
    let trimmed = raw.trim();
    let without_prefix = trimmed
        .strip_prefix('v')
        .or_else(|| trimmed.strip_prefix('V'))
        .unwrap_or(trimmed);
    let core = without_prefix.split(['-', '+']).next()?;
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    let patch = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
}

/// Parse a strictly stable `vX.Y.Z` or `X.Y.Z` version (three numeric segments, no suffix).
pub fn parse_stable_version(raw: &str) -> Option<(String, (u64, u64, u64))> {
    let trimmed = raw.trim();
    let version = trimmed
        .strip_prefix('v')
        .or_else(|| trimmed.strip_prefix('V'))
        .unwrap_or(trimmed);
    let mut parts = version.split('.');
    let major_s = parts.next()?;
    let minor_s = parts.next()?;
    let patch_s = parts.next()?;
    if parts.next().is_some() {
        return None;
    }
    if [major_s, minor_s, patch_s]
        .iter()
        .any(|s| s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()))
    {
        return None;
    }
    let tuple = (
        major_s.parse::<u64>().ok()?,
        minor_s.parse::<u64>().ok()?,
        patch_s.parse::<u64>().ok()?,
    );
    Some((version.to_owned(), tuple))
}

/// Return `true` when `latest` parses to a strictly higher SemVer tuple than `current`,
/// or when both share `(major, minor, patch)` and `current` is a pre-release while `latest` is stable.
pub fn is_newer_version(current: &str, latest: &str) -> bool {
    let (Some(cur), Some(lat)) = (parse_semver(current), parse_semver(latest)) else {
        return false;
    };
    if lat != cur {
        return lat > cur;
    }
    let has_prerelease = |v: &str| v.split('+').next().is_some_and(|base| base.contains('-'));
    has_prerelease(current) && !has_prerelease(latest)
}

/// Return the expected GitHub Release installer asset filename for `(os, arch, is_full)`.
pub fn expected_asset_name(version: &str, os: &str, arch: &str, is_full: bool) -> Option<String> {
    let variant = if is_full { "Full" } else { "Slim" };
    match (os, arch) {
        ("macos", "aarch64") => Some(format!("PulseScribe-{version}-macOS-arm64-{variant}.dmg")),
        ("windows", "x86_64") => Some(format!(
            "PulseScribe-{version}-Windows-x64-{variant}-Setup.exe"
        )),
        _ => None,
    }
}

/// Validate a 64-character lowercase/uppercase hex SHA-256 string and normalize to lowercase.
pub fn normalize_sha256_hex(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.len() == 64 && trimmed.bytes().all(|b| b.is_ascii_hexdigit()) {
        Some(trimmed.to_ascii_lowercase())
    } else {
        None
    }
}

/// Parse a `SHA256SUMS.txt` manifest and return the lowercase SHA-256 digest matching `asset_name`.
pub fn parse_sha256sums(contents: &str, asset_name: &str) -> Option<String> {
    let stripped = contents.strip_prefix('\u{feff}').unwrap_or(contents);
    for line in stripped.lines() {
        let mut parts = line.split_whitespace();
        let Some(hash) = parts.next() else {
            continue;
        };
        let Some(name) = parts.next() else {
            continue;
        };
        if parts.next().is_some() {
            continue;
        }
        if name.trim_start_matches('*') == asset_name {
            if let Some(valid) = normalize_sha256_hex(hash) {
                return Some(valid);
            }
        }
    }
    None
}

/// Strip install instructions after `<!-- install-notes -->` and clamp very long notes.
pub fn clean_release_notes(body: Option<&str>) -> String {
    let Some(raw) = body else {
        return String::new();
    };
    let head = raw.split(INSTALL_NOTES_MARKER).next().unwrap_or(raw).trim();
    if head.chars().count() > MAX_RELEASE_NOTES_CHARS {
        let prefix: String = head.chars().take(MAX_RELEASE_NOTES_CHARS - 1).collect();
        format!("{}…", prefix.trim_end())
    } else {
        head.to_owned()
    }
}

/// Parse a GitHub Release payload into an [`UpdateOffer`] when it is strictly newer than `current`.
pub fn parse_release_offer(
    release: &GitHubRelease,
    current_version: &str,
    os: &str,
    arch: &str,
    is_full: bool,
) -> Result<Option<UpdateOffer>, String> {
    if release.draft || release.prerelease {
        return Ok(None);
    }
    let Some((version, _)) = parse_stable_version(&release.tag_name) else {
        return Err("Release has no stable version tag.".to_owned());
    };
    if !is_newer_version(current_version, &release.tag_name) {
        return Ok(None);
    }

    let tag_name = release.tag_name.trim().to_owned();
    let release_url = release
        .html_url
        .as_deref()
        .filter(|url| url.starts_with("https://github.com/"))
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| {
            format!("https://github.com/{GITHUB_REPOSITORY}/releases/tag/{tag_name}")
        });
    let release_notes = clean_release_notes(release.body.as_deref());

    let Some(expected_name) = expected_asset_name(&version, os, arch, is_full) else {
        return Ok(Some(UpdateOffer {
            version,
            tag_name,
            release_url,
            release_notes,
            asset_name: None,
            asset_url: None,
            size: None,
            sha256: None,
        }));
    };

    let Some(asset) = release.assets.iter().find(|a| a.name == expected_name) else {
        return Err(format!(
            "Release v{version} does not yet contain {expected_name}. Try again later."
        ));
    };
    if asset.size == 0 || asset.size > MAX_PACKAGE_BYTES {
        return Err("Invalid update package size.".to_owned());
    }

    let sha256 = match asset.digest.as_deref() {
        Some(raw) => {
            let hex = raw
                .strip_prefix("sha256:")
                .and_then(normalize_sha256_hex)
                .ok_or_else(|| "Invalid update checksum digest.".to_owned())?;
            Some(hex)
        }
        None => None,
    };

    let asset_url = format!("{GITHUB_RELEASES_DOWNLOAD_BASE}/{tag_name}/{expected_name}");

    Ok(Some(UpdateOffer {
        version,
        tag_name,
        release_url,
        release_notes,
        asset_name: Some(expected_name),
        asset_url: Some(asset_url),
        size: Some(asset.size),
        sha256,
    }))
}

async fn read_bounded_bytes(resp: reqwest::Response, max_bytes: usize) -> Result<Vec<u8>, String> {
    let mut resp = resp;
    let mut out = Vec::new();
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|err| format!("Network read error: {err}"))?
    {
        if out.len().saturating_add(chunk.len()) > max_bytes {
            return Err("Update metadata exceeds maximum allowed size.".to_owned());
        }
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}

/// Fetch the latest stable GitHub Release and resolve its SHA-256 digest (asset digest or `SHA256SUMS.txt`).
pub async fn fetch_latest_offer(
    client: &UpdaterHttpClient,
    current_version: &str,
    os: &str,
    arch: &str,
    is_full: bool,
) -> Result<Option<UpdateOffer>, String> {
    let resp = client
        .inner()
        .get(GITHUB_LATEST_RELEASE_URL)
        .timeout(METADATA_REQUEST_TIMEOUT)
        .header(reqwest::header::ACCEPT, "application/vnd.github+json")
        .send()
        .await
        .map_err(|err| format!("Update check failed: {err}"))?;
    if resp.url().scheme() != "https" {
        return Err("Update metadata resolved to an insecure address.".to_owned());
    }
    if !resp.status().is_success() {
        return Err(format!(
            "GitHub Releases returned HTTP {}",
            resp.status().as_u16()
        ));
    }
    let body = read_bounded_bytes(resp, MAX_METADATA_BYTES).await?;
    let release: GitHubRelease =
        serde_json::from_slice(&body).map_err(|err| format!("Invalid release payload: {err}"))?;

    let Some(mut offer) = parse_release_offer(&release, current_version, os, arch, is_full)? else {
        return Ok(None);
    };

    // Fall back to `SHA256SUMS.txt` when GitHub's API did not populate `asset.digest`.
    if offer.sha256.is_none() {
        if let Some(asset_name) = offer.asset_name.as_deref() {
            let sums_url = format!(
                "{GITHUB_RELEASES_DOWNLOAD_BASE}/{}/SHA256SUMS.txt",
                offer.tag_name
            );
            let sums_resp = client
                .inner()
                .get(&sums_url)
                .timeout(METADATA_REQUEST_TIMEOUT)
                .send()
                .await
                .map_err(|err| format!("Could not fetch SHA256SUMS.txt: {err}"))?;
            if sums_resp.url().scheme() != "https" {
                return Err("Update checksums resolved to an insecure address.".to_owned());
            }
            if !sums_resp.status().is_success() {
                return Err(format!(
                    "SHA256SUMS.txt returned HTTP {}",
                    sums_resp.status().as_u16()
                ));
            }
            let sums_bytes = read_bounded_bytes(sums_resp, MAX_METADATA_BYTES).await?;
            let sums_text = String::from_utf8(sums_bytes)
                .map_err(|_| "SHA256SUMS.txt is not valid UTF-8.".to_owned())?;
            let checksum = parse_sha256sums(&sums_text, asset_name)
                .ok_or_else(|| "Release contains no checksum for this installer.".to_owned())?;
            offer.sha256 = Some(checksum);
        }
    }

    Ok(Some(offer))
}

/// Stream an update asset to `destination`, enforcing exact byte size, HTTPS origin,
/// cancellation checks, and SHA-256 checksum verification before returning.
pub async fn download_verified_asset<F>(
    client: &UpdaterHttpClient,
    offer: &UpdateOffer,
    destination: &Path,
    cancelled: &AtomicBool,
    mut on_progress: F,
) -> Result<(), String>
where
    F: FnMut(u8),
{
    let url = offer
        .asset_url
        .as_deref()
        .filter(|u| u.starts_with("https://"))
        .ok_or_else(|| "Update offer has no valid HTTPS download URL.".to_owned())?;
    let expected_size = offer
        .size
        .filter(|&s| s > 0 && s <= MAX_PACKAGE_BYTES)
        .ok_or_else(|| "Update offer has no valid package size.".to_owned())?;
    let expected_sha256 = offer
        .sha256
        .as_deref()
        .and_then(normalize_sha256_hex)
        .ok_or_else(|| "Update offer has no valid SHA-256 checksum.".to_owned())?;

    if cancelled.load(Ordering::Acquire) {
        return Err("Update download cancelled.".to_owned());
    }

    let mut resp = client
        .inner()
        .get(url)
        .send()
        .await
        .map_err(|err| format!("Could not start update download: {err}"))?;
    if !resp.status().is_success() {
        return Err(format!(
            "Update download returned HTTP {}",
            resp.status().as_u16()
        ));
    }
    if resp.url().scheme() != "https" {
        return Err("Update download resolved to an insecure address.".to_owned());
    }

    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(destination)
        .map_err(|err| format!("Could not create download file: {err}"))?;

    let download_result = async {
        let mut hasher = Sha256::new();
        let mut received: u64 = 0;
        let mut last_percent: Option<u8> = None;

        while let Some(chunk) = resp
            .chunk()
            .await
            .map_err(|err| format!("Download interrupted: {err}"))?
        {
            if cancelled.load(Ordering::Acquire) {
                return Err("Update download cancelled.".to_owned());
            }
            received = received
                .checked_add(chunk.len() as u64)
                .ok_or_else(|| "Update package size overflow.".to_owned())?;
            if received > expected_size {
                return Err("Update package exceeds its declared size.".to_owned());
            }
            hasher.update(&chunk);
            file.write_all(&chunk)
                .map_err(|err| format!("Could not write update package: {err}"))?;

            let pct = ((received.saturating_mul(100)) / expected_size).min(99) as u8;
            if last_percent != Some(pct) {
                last_percent = Some(pct);
                on_progress(pct);
            }
        }
        if cancelled.load(Ordering::Acquire) {
            return Err("Update download cancelled.".to_owned());
        }
        file.flush()
            .map_err(|err| format!("Could not flush update package: {err}"))?;

        if received != expected_size {
            return Err("The downloaded update is incomplete.".to_owned());
        }
        let actual_sha256 = format!("{:x}", hasher.finalize());
        if actual_sha256 != expected_sha256 {
            return Err("The downloaded update failed SHA-256 verification.".to_owned());
        }
        if cancelled.load(Ordering::Acquire) {
            return Err("Update download cancelled.".to_owned());
        }
        Ok(())
    }
    .await;

    drop(file);
    if download_result.is_err() {
        let _ = std::fs::remove_file(destination);
    }
    download_result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_parsing_and_comparison_handle_v_prefix_and_prereleases() {
        assert_eq!(parse_semver("0.1.0"), Some((0, 1, 0)));
        assert_eq!(parse_semver("v2.3.14"), Some((2, 3, 14)));
        assert_eq!(parse_semver("v1.2.0-rc.1+build.9"), Some((1, 2, 0)));
        assert_eq!(parse_semver("invalid"), None);
        assert_eq!(parse_semver("1.2.3.4"), None);

        assert_eq!(
            parse_stable_version("v2.1.0"),
            Some(("2.1.0".into(), (2, 1, 0)))
        );
        assert_eq!(parse_stable_version("v2.1.0-rc.1"), None);

        assert!(is_newer_version("0.1.0", "v0.2.0"));
        assert!(is_newer_version("0.1.0", "0.1.1"));
        assert!(is_newer_version("1.0.0-beta.1", "v1.0.0"));
        assert!(!is_newer_version("0.2.0", "v0.2.0"));
        assert!(!is_newer_version("0.2.0", "v0.1.9"));
        assert!(!is_newer_version("1.0.0", "v1.0.0-rc.1"));
        assert!(!is_newer_version("0.1.0+git-1", "v0.1.0"));
    }

    #[test]
    fn parse_release_offer_validates_asset_digest_and_strips_install_notes() {
        let digest = "a".repeat(64);
        let release = GitHubRelease {
            tag_name: "v2.2.0".to_owned(),
            draft: false,
            prerelease: false,
            html_url: Some("https://github.com/KLIEBHAN/pulsescribe/releases/tag/v2.2.0".into()),
            body: Some(
                "Highlights here.\n\n<!-- install-notes -->\n\nManual install steps.".into(),
            ),
            assets: vec![GitHubReleaseAsset {
                name: "PulseScribe-2.2.0-macOS-arm64-Full.dmg".to_owned(),
                size: 19_000_000,
                digest: Some(format!("sha256:{digest}")),
            }],
        };

        let offer = parse_release_offer(&release, "2.1.0", "macos", "aarch64", true)
            .expect("offer parses")
            .expect("update available");
        assert_eq!(offer.version, "2.2.0");
        assert_eq!(offer.release_notes, "Highlights here.");
        assert_eq!(
            offer.asset_name.as_deref(),
            Some("PulseScribe-2.2.0-macOS-arm64-Full.dmg")
        );
        assert_eq!(
            offer.asset_url.as_deref(),
            Some("https://github.com/KLIEBHAN/pulsescribe/releases/download/v2.2.0/PulseScribe-2.2.0-macOS-arm64-Full.dmg")
        );
        assert_eq!(offer.sha256.as_deref(), Some(digest.as_str()));

        // Same version returns Ok(None).
        assert!(
            parse_release_offer(&release, "2.2.0", "macos", "aarch64", true)
                .unwrap()
                .is_none()
        );

        // Missing Slim asset returns an error instead of silently offering Full.
        assert!(parse_release_offer(&release, "2.1.0", "macos", "aarch64", false).is_err());

        // Releases tagged without a leading `v` keep the original tag in URLs while normalizing version.
        let unprefixed = GitHubRelease {
            tag_name: "2.2.0".to_owned(),
            draft: false,
            prerelease: false,
            html_url: None,
            body: None,
            assets: vec![GitHubReleaseAsset {
                name: "PulseScribe-2.2.0-macOS-arm64-Full.dmg".to_owned(),
                size: 19_000_000,
                digest: None,
            }],
        };
        let offer_unprefixed = parse_release_offer(&unprefixed, "2.1.0", "macos", "aarch64", true)
            .expect("unprefixed tag parses")
            .expect("update available");
        assert_eq!(offer_unprefixed.version, "2.2.0");
        assert_eq!(offer_unprefixed.tag_name, "2.2.0");
        assert_eq!(
            offer_unprefixed.release_url,
            "https://github.com/KLIEBHAN/pulsescribe/releases/tag/2.2.0"
        );
        assert_eq!(
            offer_unprefixed.asset_url.as_deref(),
            Some("https://github.com/KLIEBHAN/pulsescribe/releases/download/2.2.0/PulseScribe-2.2.0-macOS-arm64-Full.dmg")
        );
    }

    #[test]
    fn parse_sha256sums_handles_bom_and_binary_marker() {
        let h1 = "0123456789abcdef".repeat(4);
        let h2 = "fedcba9876543210".repeat(4);
        let text = format!(
            "\u{feff}{h1}  PulseScribe-2.2.0-macOS-arm64-Full.dmg\n{h2} *PulseScribe-2.2.0-Windows-x64-Slim-Setup.exe\n"
        );
        assert_eq!(
            parse_sha256sums(&text, "PulseScribe-2.2.0-macOS-arm64-Full.dmg").as_deref(),
            Some(h1.as_str())
        );
        assert_eq!(
            parse_sha256sums(&text, "PulseScribe-2.2.0-Windows-x64-Slim-Setup.exe").as_deref(),
            Some(h2.as_str())
        );
        assert_eq!(parse_sha256sums(&text, "other.dmg"), None);
    }
}
