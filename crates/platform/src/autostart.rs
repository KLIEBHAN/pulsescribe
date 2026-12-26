//! Per-user Launch-at-Login / Autostart management for macOS and Windows.
//!
//! - **macOS:** Manages `~/Library/LaunchAgents/com.kliebhan.pulsescribe.plist` atomically and
//!   refuses executables located inside macOS TCC-protected folders (`Documents`, `Desktop`,
//!   `Downloads`) or ephemeral mount/translocation paths (`/Volumes/`, `/AppTranslocation/`)
//!   so launchd never stalls TCC prompts or points at a non-persistent path.
//! - **Windows:** Manages `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` value
//!   `"PulseScribe"` (identical key/name to legacy Inno Setup so upgrading replaces stale entries
//!   instead of duplicating them).

#[cfg(any(target_os = "macos", test))]
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::PlatformError;

/// LaunchAgent bundle label on macOS.
#[cfg(any(target_os = "macos", test))]
const MACOS_LAUNCH_AGENT_LABEL: &str = "com.kliebhan.pulsescribe";

/// Per-user Windows Run registry key (matches legacy `installer_windows.iss`).
#[cfg(target_os = "windows")]
const WINDOWS_RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";

/// Per-user Windows Run registry value name (matches legacy `installer_windows.iss`).
#[cfg(target_os = "windows")]
const WINDOWS_RUN_VALUE: &str = "PulseScribe";

/// Current autostart availability and toggle state exposed to the desktop UI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutostartStatus {
    pub supported: bool,
    pub enabled: bool,
    pub detail: Option<String>,
}

/// Escape XML special characters for safe LaunchAgent plist generation.
#[cfg(any(target_os = "macos", test))]
fn escape_xml(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
    out
}

/// Unescape the five standard XML character entities used in generated LaunchAgent plists.
#[cfg(any(target_os = "macos", test))]
fn unescape_xml(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(idx) = rest.find('&') {
        out.push_str(&rest[..idx]);
        let after = &rest[idx..];
        if let Some(tail) = after.strip_prefix("&amp;") {
            out.push('&');
            rest = tail;
        } else if let Some(tail) = after.strip_prefix("&lt;") {
            out.push('<');
            rest = tail;
        } else if let Some(tail) = after.strip_prefix("&gt;") {
            out.push('>');
            rest = tail;
        } else if let Some(tail) = after.strip_prefix("&quot;") {
            out.push('"');
            rest = tail;
        } else if let Some(tail) = after.strip_prefix("&apos;") {
            out.push('\'');
            rest = tail;
        } else {
            out.push('&');
            rest = &after[1..];
        }
    }
    out.push_str(rest);
    out
}

/// Extract the executable path from a generated LaunchAgent plist when `ProgramArguments`
/// contains a single `<string>` entry.
#[cfg(any(target_os = "macos", test))]
fn extract_single_program_argument(plist: &str) -> Option<PathBuf> {
    let after_key = plist.split_once("<key>ProgramArguments</key>")?.1;
    let array_body = after_key.split_once("<array>")?.1.split_once("</array>")?.0;
    let after_open = array_body.split_once("<string>")?.1;
    let (raw_arg, trailing) = after_open.split_once("</string>")?;
    if trailing.contains("<string>") {
        return None;
    }
    let trimmed = raw_arg.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(PathBuf::from(unescape_xml(trimmed)))
}

/// Render a per-user macOS LaunchAgent `.plist` launching `exe_path` at login.
#[cfg(any(target_os = "macos", test))]
fn render_macos_launch_agent_plist(label: &str, exe_path: &Path) -> String {
    let escaped_label = escape_xml(label);
    let escaped_exe = escape_xml(&exe_path.to_string_lossy());
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>{escaped_label}</string>
  <key>ProgramArguments</key>
  <array>
    <string>{escaped_exe}</string>
  </array>
  <key>RunAtLoad</key>
  <true/>
  <key>KeepAlive</key>
  <false/>
  <key>AbandonProcessGroup</key>
  <true/>
  <key>ProcessType</key>
  <string>Interactive</string>
</dict>
</plist>
"#
    )
}

/// Canonicalize the deepest existing ancestor of `path` and re-append any non-existent suffix.
///
/// Prevents symlink mismatches (such as macOS `/var/folders` -> `/private/var/folders`) when
/// checking whether a not-yet-created executable path falls under a canonicalized `home_dir`.
#[cfg(any(target_os = "macos", test))]
fn normalize_path_for_prefix(path: &Path) -> PathBuf {
    let mut existing = path;
    let mut tail = Vec::new();
    while !existing.exists() {
        let Some(name) = existing.file_name() else {
            return path.to_path_buf();
        };
        tail.push(name.to_os_string());
        match existing.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => existing = parent,
            _ => return path.to_path_buf(),
        }
    }
    let mut resolved = std::fs::canonicalize(existing).unwrap_or_else(|_| existing.to_path_buf());
    for part in tail.into_iter().rev() {
        resolved.push(part);
    }
    resolved
}

/// Return `true` when `exe_path` resides inside a macOS TCC-protected user directory
/// (`~/Documents`, `~/Desktop`, or `~/Downloads`), where launchd services can stall TCC prompts.
#[cfg(any(target_os = "macos", test))]
fn is_macos_tcc_protected_dir(exe_path: &Path, home_dir: &Path) -> bool {
    let resolved_exe = normalize_path_for_prefix(exe_path);
    let resolved_home = normalize_path_for_prefix(home_dir);
    ["Documents", "Desktop", "Downloads"]
        .iter()
        .any(|folder| resolved_exe.starts_with(resolved_home.join(folder)))
}

/// Return `true` when `exe_path` resides inside a mounted disk image (`/Volumes/`) or a
/// Gatekeeper App Translocation path (`/AppTranslocation/`), neither of which persists across
/// reboots for a LaunchAgent.
#[cfg(any(target_os = "macos", test))]
fn is_macos_ephemeral_dir(exe_path: &Path) -> bool {
    let is_ephemeral = |path: &Path| {
        let s = path.to_string_lossy();
        s.starts_with("/Volumes/") || s.contains("/AppTranslocation/")
    };
    is_ephemeral(exe_path) || is_ephemeral(&normalize_path_for_prefix(exe_path))
}

/// Reject macOS executable locations that are unsafe or non-persistent for a LaunchAgent.
#[cfg(any(target_os = "macos", test))]
fn validate_macos_autostart_exe(exe_path: &Path, home_dir: &Path) -> Result<(), PlatformError> {
    if is_macos_ephemeral_dir(exe_path) {
        return Err(PlatformError::Autostart(
            "Move PulseScribe.app to /Applications before enabling Launch at Login (cannot enable Launch at Login from a mounted disk image or translocated path).".to_owned(),
        ));
    }
    if is_macos_tcc_protected_dir(exe_path, home_dir) {
        return Err(PlatformError::Autostart(
            "Move PulseScribe.app to /Applications before enabling Launch at Login (macOS TCC restricts LaunchAgents inside Documents, Desktop, or Downloads).".to_owned(),
        ));
    }
    Ok(())
}

/// Compute `~/Library/LaunchAgents/com.kliebhan.pulsescribe.plist` beneath `home_dir`.
#[cfg(any(target_os = "macos", test))]
fn macos_launch_agent_path(home_dir: &Path) -> PathBuf {
    home_dir
        .join("Library")
        .join("LaunchAgents")
        .join(format!("{MACOS_LAUNCH_AGENT_LABEL}.plist"))
}

/// Pure testable macOS LaunchAgent query against an explicit `home_dir`.
#[cfg(any(target_os = "macos", test))]
fn get_macos_autostart_in(home_dir: &Path) -> AutostartStatus {
    let plist_path = macos_launch_agent_path(home_dir);
    let enabled = plist_path.is_file();
    AutostartStatus {
        supported: true,
        enabled,
        detail: Some(plist_path.display().to_string()),
    }
}

/// Pure testable macOS LaunchAgent toggle against explicit `home_dir` and `exe_path`.
#[cfg(any(target_os = "macos", test))]
fn set_macos_autostart_in(
    home_dir: &Path,
    exe_path: &Path,
    enabled: bool,
) -> Result<AutostartStatus, PlatformError> {
    let plist_path = macos_launch_agent_path(home_dir);
    if enabled {
        validate_macos_autostart_exe(exe_path, home_dir)?;
        if let Some(parent) = plist_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let plist = render_macos_launch_agent_plist(MACOS_LAUNCH_AGENT_LABEL, exe_path);
        pulsescribe_core::atomic_io::write_text_atomic_restricted(&plist_path, &plist)?;
    } else if let Err(err) = std::fs::remove_file(&plist_path) {
        if err.kind() != std::io::ErrorKind::NotFound {
            return Err(PlatformError::Io(err));
        }
    }
    Ok(get_macos_autostart_in(home_dir))
}

/// Migrate an existing macOS LaunchAgent plist that predates `AbandonProcessGroup` so `launchd`
/// does not terminate the detached in-app update helper when PulseScribe exits.
///
/// Transitional migration for plists written by v2.16.3 and earlier; removable once active macOS
/// installations have upgraded past v2.16.3.
#[cfg(any(target_os = "macos", test))]
fn refresh_macos_autostart_plist_in(
    home_dir: &Path,
    current_exe: &Path,
) -> Result<bool, PlatformError> {
    let plist_path = macos_launch_agent_path(home_dir);
    if !plist_path.is_file() {
        return Ok(false);
    }
    let existing = std::fs::read_to_string(&plist_path)?;
    if existing.contains("<key>AbandonProcessGroup</key>") {
        return Ok(false);
    }
    let Some(plist_exe) = extract_single_program_argument(&existing) else {
        return Ok(false);
    };
    let matches_current =
        normalize_path_for_prefix(&plist_exe) == normalize_path_for_prefix(current_exe);
    if !matches_current && !plist_exe.is_file() {
        return Ok(false);
    }
    if validate_macos_autostart_exe(&plist_exe, home_dir).is_err() {
        return Ok(false);
    }
    let updated = render_macos_launch_agent_plist(MACOS_LAUNCH_AGENT_LABEL, &plist_exe);
    pulsescribe_core::atomic_io::write_text_atomic_restricted(&plist_path, &updated)?;
    Ok(true)
}

/// Refresh an existing per-user autostart entry if it lacks required keys (e.g., macOS
/// `AbandonProcessGroup` from pre-v2.17 plists). Returns `Ok(true)` when rewritten.
pub fn refresh_autostart_if_needed() -> Result<bool, PlatformError> {
    #[cfg(target_os = "macos")]
    {
        let Some(home) = std::env::var_os("HOME").map(PathBuf::from) else {
            return Ok(false);
        };
        let exe = std::env::current_exe()?;
        refresh_macos_autostart_plist_in(&home, &exe)
    }
    #[cfg(not(target_os = "macos"))]
    {
        Ok(false)
    }
}

/// Query the current OS autostart state for PulseScribe.
pub fn get_autostart_status() -> AutostartStatus {
    #[cfg(target_os = "macos")]
    {
        match std::env::var_os("HOME").map(PathBuf::from) {
            Some(home) => get_macos_autostart_in(&home),
            None => AutostartStatus {
                supported: false,
                enabled: false,
                detail: Some("HOME directory unavailable".to_owned()),
            },
        }
    }
    #[cfg(target_os = "windows")]
    {
        windows_imp::get_status()
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        AutostartStatus {
            supported: false,
            enabled: false,
            detail: Some("Launch at Login is currently supported on macOS and Windows.".to_owned()),
        }
    }
}

/// Enable or disable OS autostart for the currently running PulseScribe executable.
pub fn set_autostart_enabled(enabled: bool) -> Result<AutostartStatus, PlatformError> {
    #[cfg(target_os = "macos")]
    {
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .ok_or_else(|| PlatformError::Autostart("HOME directory unavailable".to_owned()))?;
        let exe = std::env::current_exe()?;
        set_macos_autostart_in(&home, &exe, enabled)
    }
    #[cfg(target_os = "windows")]
    {
        let exe = std::env::current_exe()?;
        windows_imp::set_enabled(&exe, enabled)
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = enabled;
        Err(PlatformError::Unavailable(
            "Launch at Login is only supported on macOS and Windows",
        ))
    }
}

#[cfg(target_os = "windows")]
mod windows_imp {
    use std::os::windows::process::CommandExt;
    use std::path::Path;
    use std::process::Command;

    use super::{AutostartStatus, WINDOWS_RUN_KEY, WINDOWS_RUN_VALUE};
    use crate::PlatformError;

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    fn reg_command() -> Command {
        let mut cmd = Command::new("reg.exe");
        cmd.creation_flags(CREATE_NO_WINDOW);
        cmd
    }

    pub fn get_status() -> AutostartStatus {
        let output = reg_command()
            .args(["query", WINDOWS_RUN_KEY, "/v", WINDOWS_RUN_VALUE])
            .output();
        match output {
            Ok(out) => AutostartStatus {
                supported: true,
                enabled: out.status.success(),
                detail: Some(format!(r"{WINDOWS_RUN_KEY}\{WINDOWS_RUN_VALUE}")),
            },
            Err(err) => AutostartStatus {
                supported: false,
                enabled: false,
                detail: Some(format!("Registry query failed: {err}")),
            },
        }
    }

    pub fn set_enabled(exe_path: &Path, enabled: bool) -> Result<AutostartStatus, PlatformError> {
        if enabled {
            let exe_str = exe_path.to_str().ok_or_else(|| {
                PlatformError::Autostart("Executable path is not valid UTF-8".to_owned())
            })?;
            if exe_str.contains('"') || exe_str.chars().any(|c| c.is_control()) {
                return Err(PlatformError::Autostart(
                    "Executable path contains invalid characters".to_owned(),
                ));
            }
            let quoted = format!("\"{exe_str}\"");
            let out = reg_command()
                .args([
                    "add",
                    WINDOWS_RUN_KEY,
                    "/v",
                    WINDOWS_RUN_VALUE,
                    "/t",
                    "REG_SZ",
                    "/d",
                    &quoted,
                    "/f",
                ])
                .output()?;
            if !out.status.success() {
                let stderr = String::from_utf8_lossy(&out.stderr);
                return Err(PlatformError::Autostart(format!(
                    "Failed to write autostart registry value: {}",
                    stderr.trim()
                )));
            }
        } else {
            let out = reg_command()
                .args(["delete", WINDOWS_RUN_KEY, "/v", WINDOWS_RUN_VALUE, "/f"])
                .output()?;
            // Exit code 1 occurs when the value is already absent; verify final state below.
            if !out.status.success() && get_status().enabled {
                let stderr = String::from_utf8_lossy(&out.stderr);
                return Err(PlatformError::Autostart(format!(
                    "Failed to remove autostart registry value: {}",
                    stderr.trim()
                )));
            }
        }
        Ok(get_status())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn plist_escapes_xml_special_characters_and_sets_abandon_process_group() {
        let exe =
            Path::new("/Applications/Pulse & <Scribe>.app/Contents/MacOS/pulsescribe-desktop");
        let plist = render_macos_launch_agent_plist(MACOS_LAUNCH_AGENT_LABEL, exe);
        assert!(plist.contains("Pulse &amp; &lt;Scribe&gt;.app"));
        assert!(plist.contains("<key>AbandonProcessGroup</key>\n  <true/>"));
        assert_eq!(
            extract_single_program_argument(&plist),
            Some(exe.to_path_buf())
        );
    }

    #[test]
    fn macos_ephemeral_guard_rejects_volumes_and_app_translocation() {
        let home = tempfile::tempdir().unwrap();
        let dmg_exe =
            Path::new("/Volumes/PulseScribe/PulseScribe.app/Contents/MacOS/pulsescribe-desktop");
        let translocated_exe = Path::new(
            "/private/var/folders/xx/AppTranslocation/ABC/d/PulseScribe.app/Contents/MacOS/pulsescribe-desktop",
        );
        let app_exe = Path::new("/Applications/PulseScribe.app/Contents/MacOS/pulsescribe-desktop");

        assert!(is_macos_ephemeral_dir(dmg_exe));
        assert!(is_macos_ephemeral_dir(translocated_exe));
        assert!(!is_macos_ephemeral_dir(app_exe));

        let dmg_err = set_macos_autostart_in(home.path(), dmg_exe, true).unwrap_err();
        assert!(dmg_err.to_string().contains("/Applications"));

        let translocated_err =
            set_macos_autostart_in(home.path(), translocated_exe, true).unwrap_err();
        assert!(translocated_err.to_string().contains("/Applications"));
    }

    #[test]
    fn refresh_macos_autostart_plist_upgrades_legacy_plist_and_skips_unsafe_or_current() {
        let home = tempfile::tempdir().unwrap();
        let exe = Path::new("/Applications/PulseScribe.app/Contents/MacOS/pulsescribe-desktop");
        let plist_path = macos_launch_agent_path(home.path());

        // Missing plist is a no-op.
        assert!(!refresh_macos_autostart_plist_in(home.path(), exe).unwrap());

        // Legacy plist without AbandonProcessGroup pointing at current_exe gets upgraded.
        fs::create_dir_all(plist_path.parent().unwrap()).unwrap();
        let legacy = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>com.kliebhan.pulsescribe</string>
  <key>ProgramArguments</key>
  <array>
    <string>/Applications/PulseScribe.app/Contents/MacOS/pulsescribe-desktop</string>
  </array>
  <key>RunAtLoad</key>
  <true/>
  <key>KeepAlive</key>
  <false/>
  <key>ProcessType</key>
  <string>Interactive</string>
</dict>
</plist>
"#;
        fs::write(&plist_path, legacy).unwrap();

        assert!(refresh_macos_autostart_plist_in(home.path(), exe).unwrap());
        let upgraded = fs::read_to_string(&plist_path).unwrap();
        assert!(upgraded.contains("<key>AbandonProcessGroup</key>\n  <true/>"));
        assert_eq!(
            extract_single_program_argument(&upgraded),
            Some(exe.to_path_buf())
        );

        // Already-upgraded plist is not rewritten again.
        assert!(!refresh_macos_autostart_plist_in(home.path(), exe).unwrap());

        // Legacy plist pointing to an ephemeral /Volumes path is left untouched.
        let bad_dmg_plist = legacy.replace(
            "/Applications/PulseScribe.app/Contents/MacOS/pulsescribe-desktop",
            "/Volumes/PulseScribe/PulseScribe.app/Contents/MacOS/pulsescribe-desktop",
        );
        fs::write(&plist_path, &bad_dmg_plist).unwrap();
        assert!(!refresh_macos_autostart_plist_in(home.path(), exe).unwrap());
        assert!(!fs::read_to_string(&plist_path)
            .unwrap()
            .contains("AbandonProcessGroup"));

        // Legacy plist pointing to a TCC-protected folder is left untouched.
        let downloads_exe = home.path().join("Downloads/pulsescribe-desktop");
        let bad_tcc_plist = legacy.replace(
            "/Applications/PulseScribe.app/Contents/MacOS/pulsescribe-desktop",
            &downloads_exe.to_string_lossy(),
        );
        fs::write(&plist_path, &bad_tcc_plist).unwrap();
        assert!(!refresh_macos_autostart_plist_in(home.path(), &downloads_exe).unwrap());
        assert!(!fs::read_to_string(&plist_path)
            .unwrap()
            .contains("AbandonProcessGroup"));

        // Legacy plist pointing to a different existing valid executable preserves that target.
        let valid_bin_dir = home.path().join("workspace/bin");
        fs::create_dir_all(&valid_bin_dir).unwrap();
        let valid_bin = valid_bin_dir.join("pulsescribe-desktop");
        fs::write(&valid_bin, b"bin").unwrap();
        let other_valid_plist = legacy.replace(
            "/Applications/PulseScribe.app/Contents/MacOS/pulsescribe-desktop",
            &valid_bin.to_string_lossy(),
        );
        fs::write(&plist_path, &other_valid_plist).unwrap();
        assert!(refresh_macos_autostart_plist_in(home.path(), exe).unwrap());
        let preserved = fs::read_to_string(&plist_path).unwrap();
        assert!(preserved.contains("<key>AbandonProcessGroup</key>\n  <true/>"));
        assert_eq!(extract_single_program_argument(&preserved), Some(valid_bin));
    }

    #[test]
    fn macos_tcc_guard_rejects_documents_desktop_downloads_and_allows_applications() {
        let home = tempfile::tempdir().unwrap();
        let docs_exe = home
            .path()
            .join("Documents/PulseScribe.app/Contents/MacOS/pulsescribe-desktop");
        let desktop_exe = home.path().join("Desktop/pulsescribe-desktop");
        let downloads_exe = home.path().join("Downloads/pulsescribe-desktop");
        let app_exe =
            PathBuf::from("/Applications/PulseScribe.app/Contents/MacOS/pulsescribe-desktop");
        let workspace_exe = home.path().join("workspace/pulsescribe-desktop");

        assert!(is_macos_tcc_protected_dir(&docs_exe, home.path()));
        assert!(is_macos_tcc_protected_dir(&desktop_exe, home.path()));
        assert!(is_macos_tcc_protected_dir(&downloads_exe, home.path()));
        assert!(!is_macos_tcc_protected_dir(&app_exe, home.path()));
        assert!(!is_macos_tcc_protected_dir(&workspace_exe, home.path()));

        let err = set_macos_autostart_in(home.path(), &downloads_exe, true).unwrap_err();
        assert!(err.to_string().contains("/Applications"));
    }

    #[test]
    fn macos_launch_agent_toggle_writes_and_removes_plist_cleanly() {
        let home = tempfile::tempdir().unwrap();
        let exe = Path::new("/Applications/PulseScribe.app/Contents/MacOS/pulsescribe-desktop");

        assert!(!get_macos_autostart_in(home.path()).enabled);

        let enabled = set_macos_autostart_in(home.path(), exe, true).unwrap();
        assert!(enabled.supported);
        assert!(enabled.enabled);
        let plist_path = macos_launch_agent_path(home.path());
        let body = fs::read_to_string(&plist_path).unwrap();
        assert!(body.contains("/Applications/PulseScribe.app/Contents/MacOS/pulsescribe-desktop"));

        let disabled = set_macos_autostart_in(home.path(), exe, false).unwrap();
        assert!(!disabled.enabled);
        assert!(!plist_path.exists());

        // Disabling again when already absent stays idempotent.
        assert!(
            !set_macos_autostart_in(home.path(), exe, false)
                .unwrap()
                .enabled
        );
    }
}
