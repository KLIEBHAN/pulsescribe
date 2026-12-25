//! Offline release changelog built directly from `docs/releases/v*.md`.

use serde::Serialize;

include!(concat!(env!("OUT_DIR"), "/bundled_release_notes.rs"));

const INSTALL_NOTES_MARKER: &str = "<!-- install-notes -->";
const GITHUB_RELEASES_TAG_BASE: &str = "https://github.com/KLIEBHAN/pulsescribe/releases/tag";

/// One change item inside a release entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ChangelogChange {
    pub title: Option<String>,
    pub body: String,
}

/// Structured summary of one PulseScribe release parsed from `docs/releases/v*.md`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ChangelogEntry {
    pub version: String,
    pub date: Option<String>,
    pub summary: String,
    pub changes: Vec<ChangelogChange>,
    pub note: Option<String>,
    pub release_url: String,
}

/// Return the recent bundled releases sorted newest-first.
pub fn bundled_changelog() -> Vec<ChangelogEntry> {
    BUNDLED_RELEASE_NOTES
        .iter()
        .map(|(version, markdown)| parse_release_notes(version, markdown))
        .collect()
}

/// Parse one `docs/releases/v*.md` document (stripping everything after `<!-- install-notes -->`).
pub fn parse_release_notes(version: &str, markdown: &str) -> ChangelogEntry {
    let head = markdown
        .split(INSTALL_NOTES_MARKER)
        .next()
        .unwrap_or(markdown)
        .trim();

    let blocks = split_blocks(head);
    let mut date: Option<String> = None;
    let mut summary = String::new();
    let mut changes: Vec<ChangelogChange> = Vec::new();
    let mut notes: Vec<String> = Vec::new();

    for block in blocks {
        if date.is_none() {
            if let Some(parsed_date) = parse_release_date(&block) {
                date = Some(parsed_date);
                continue;
            }
        }

        if summary.is_empty() && !block.starts_with('>') && !is_bullet_block(&block) {
            summary = strip_version_headline_prefix(&block, version);
            continue;
        }

        if block.lines().all(|line| line.trim_start().starts_with('>')) {
            let text = block
                .lines()
                .map(|line| line.trim_start().trim_start_matches('>').trim())
                .filter(|line| !line.is_empty())
                .collect::<Vec<_>>()
                .join(" ");
            if !text.is_empty() {
                notes.push(text);
            }
            continue;
        }

        if is_bullet_block(&block) {
            for item in parse_bullet_items(&block) {
                changes.push(parse_change_item(&item));
            }
            continue;
        }

        let joined = join_wrapped_lines(&block);
        if !joined.is_empty() {
            changes.push(parse_change_item(&joined));
        }
    }

    ChangelogEntry {
        version: version.to_owned(),
        date,
        summary,
        changes,
        note: (!notes.is_empty()).then(|| notes.join(" ")),
        release_url: format!("{GITHUB_RELEASES_TAG_BASE}/v{version}"),
    }
}

fn split_blocks(input: &str) -> Vec<String> {
    let mut blocks = Vec::new();
    let mut current: Vec<&str> = Vec::new();
    for line in input.lines() {
        if line.trim().is_empty() {
            if !current.is_empty() {
                blocks.push(current.join("\n"));
                current.clear();
            }
        } else {
            current.push(line.trim_end());
        }
    }
    if !current.is_empty() {
        blocks.push(current.join("\n"));
    }
    blocks
}

fn join_wrapped_lines(block: &str) -> String {
    block
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn parse_release_date(block: &str) -> Option<String> {
    let single = join_wrapped_lines(block);
    let rest = strip_ascii_prefix_ignore_case(&single, "**release date:**")
        .or_else(|| strip_ascii_prefix_ignore_case(&single, "release date:"))?;
    let date = rest.trim();
    (!date.is_empty()).then(|| date.to_owned())
}

fn strip_ascii_prefix_ignore_case<'a>(input: &'a str, prefix: &str) -> Option<&'a str> {
    let head = input.get(..prefix.len())?;
    head.eq_ignore_ascii_case(prefix)
        .then(|| &input[prefix.len()..])
}

fn strip_version_headline_prefix(block: &str, version: &str) -> String {
    let line = join_wrapped_lines(block);
    let trimmed = line.trim_start_matches('#').trim();
    let candidates = [
        format!("PulseScribe {version} – "),
        format!("PulseScribe {version} — "),
        format!("PulseScribe {version} - "),
        format!("PulseScribe v{version} – "),
        format!("PulseScribe v{version} — "),
        format!("PulseScribe v{version} - "),
    ];
    for prefix in candidates {
        if let Some(rest) = trimmed.strip_prefix(&prefix) {
            return rest.trim().to_owned();
        }
    }
    trimmed.to_owned()
}

fn is_bullet_block(block: &str) -> bool {
    block.lines().next().is_some_and(|line| {
        let trimmed = line.trim_start();
        trimmed.starts_with("- ") || trimmed.starts_with("* ")
    })
}

fn parse_bullet_items(block: &str) -> Vec<String> {
    let mut items: Vec<String> = Vec::new();
    for line in block.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed
            .strip_prefix("- ")
            .or_else(|| trimmed.strip_prefix("* "))
        {
            items.push(rest.trim().to_owned());
        } else if let Some(last) = items.last_mut() {
            if !trimmed.is_empty() {
                last.push(' ');
                last.push_str(trimmed);
            }
        }
    }
    items
}

fn parse_change_item(text: &str) -> ChangelogChange {
    let trimmed = text.trim();
    if let Some(after_open) = trimmed.strip_prefix("**") {
        if let Some(close_idx) = after_open.find("**") {
            let raw_title = after_open[..close_idx].trim();
            let after_close = after_open[close_idx + 2..].trim();
            if !raw_title.is_empty() && !after_close.is_empty() {
                let title = raw_title
                    .trim_end_matches('.')
                    .trim_end_matches(':')
                    .trim()
                    .to_owned();
                let body = after_close
                    .strip_prefix('–')
                    .or_else(|| after_close.strip_prefix('—'))
                    .or_else(|| after_close.strip_prefix(':'))
                    .or_else(|| after_close.strip_prefix('-'))
                    .unwrap_or(after_close)
                    .trim()
                    .to_owned();
                if !title.is_empty() && !body.is_empty() {
                    return ChangelogChange {
                        title: Some(title),
                        body,
                    };
                }
            }
        }
    }

    ChangelogChange {
        title: None,
        body: trimmed.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn semver_tuple(version: &str) -> (u64, u64, u64) {
        let mut parts = version.split('.');
        let major = parts.next().unwrap().parse().unwrap();
        let minor = parts.next().unwrap().parse().unwrap();
        let patch = parts.next().unwrap().parse().unwrap();
        (major, minor, patch)
    }

    #[test]
    fn bundled_changelog_parses_recent_releases_cleanly_in_descending_order() {
        let entries = bundled_changelog();
        assert!(
            entries.len() >= 10 && entries.len() <= 15,
            "unexpected bundled release count: {}",
            entries.len()
        );

        for pair in entries.windows(2) {
            assert!(
                semver_tuple(&pair[0].version) > semver_tuple(&pair[1].version),
                "expected descending semver order: {} vs {}",
                pair[0].version,
                pair[1].version
            );
        }

        for entry in &entries {
            let date = entry
                .date
                .as_deref()
                .expect("every bundled release must declare a date");
            assert_eq!(
                date.len(),
                10,
                "expected YYYY-MM-DD date for v{}: {date}",
                entry.version
            );
            assert!(
                !entry.summary.is_empty(),
                "expected non-empty summary for v{}",
                entry.version
            );
            assert!(
                !entry.changes.is_empty(),
                "expected non-empty changes for v{}",
                entry.version
            );
            assert!(
                entry.release_url.ends_with(&format!("/v{}", entry.version)),
                "unexpected release_url: {}",
                entry.release_url
            );
            for change in &entry.changes {
                assert!(
                    !change.body.contains("SHA256SUMS.txt")
                        && !change.body.contains("<!-- install-notes -->"),
                    "install notes leaked into v{}: {:?}",
                    entry.version,
                    change
                );
            }
        }
    }

    #[test]
    fn parse_release_notes_extracts_lead_in_titles_bullets_and_blockquotes() {
        let sample = "\
**Release Date:** 2026-11-29

PulseScribe 2.4.2 – Fast preview and layout polish

**Snappier ANE preview.** Runs at `0.35 s` cadence.

- **Bullet item:** Keeps `code` inline.
- Plain bullet without title.

> **Upgrade note:** Automatic in-app updates apply from v2.2.0+.

<!-- install-notes -->

### Install / Update
- Download `SHA256SUMS.txt`.
";
        let entry = parse_release_notes("2.4.2", sample);
        assert_eq!(entry.version, "2.4.2");
        assert_eq!(entry.date.as_deref(), Some("2026-11-29"));
        assert_eq!(entry.summary, "Fast preview and layout polish");
        assert_eq!(
            entry.changes,
            vec![
                ChangelogChange {
                    title: Some("Snappier ANE preview".to_owned()),
                    body: "Runs at `0.35 s` cadence.".to_owned(),
                },
                ChangelogChange {
                    title: Some("Bullet item".to_owned()),
                    body: "Keeps `code` inline.".to_owned(),
                },
                ChangelogChange {
                    title: None,
                    body: "Plain bullet without title.".to_owned(),
                },
            ]
        );
        assert_eq!(
            entry.note.as_deref(),
            Some("**Upgrade note:** Automatic in-app updates apply from v2.2.0+.")
        );
    }

    #[test]
    fn release_version_is_consistent_across_manifests_ui_and_changelog() {
        let pkg_version = env!("CARGO_PKG_VERSION");
        let manifest_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));

        // 1. Tauri bundle config must match workspace Cargo.toml version.
        let tauri_raw = std::fs::read_to_string(manifest_dir.join("tauri.conf.json"))
            .expect("read apps/desktop/tauri.conf.json");
        let tauri_json: serde_json::Value =
            serde_json::from_str(&tauri_raw).expect("parse apps/desktop/tauri.conf.json");
        assert_eq!(
            tauri_json["version"].as_str(),
            Some(pkg_version),
            "apps/desktop/tauri.conf.json version must match Cargo.toml ({pkg_version})"
        );

        // 2. Desktop UI fallback version constant must match workspace Cargo.toml version,
        //    and UI modules must consume it instead of hardcoding version literals.
        let api_js = std::fs::read_to_string(manifest_dir.join("ui/api.js"))
            .expect("read apps/desktop/ui/api.js");
        let expected_const = format!("export const FALLBACK_APP_VERSION = \"{pkg_version}\";");
        assert!(
            api_js.lines().any(|line| line.trim() == expected_const),
            "apps/desktop/ui/api.js must declare `{expected_const}`"
        );

        let ui_dir = manifest_dir.join("ui");
        let mut references_fallback = false;
        for entry in std::fs::read_dir(&ui_dir).expect("read apps/desktop/ui") {
            let path = entry.expect("read apps/desktop/ui entry").path();
            if path.extension().and_then(|e| e.to_str()) != Some("js") {
                continue;
            }
            let file_name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            let content = std::fs::read_to_string(&path)
                .unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
            assert!(
                !content.contains("app.version || \""),
                "{} must not hardcode fallback version literals",
                path.display()
            );
            if file_name != "api.js" && content.contains("FALLBACK_APP_VERSION") {
                references_fallback = true;
            }
        }
        assert!(
            references_fallback,
            "at least one apps/desktop/ui/*.js module (other than api.js) must reference FALLBACK_APP_VERSION"
        );

        // 3. Stable releases must have matching release notes (`docs/releases/vX.Y.Z.md`)
        //    and a matching dated heading in `CHANGELOG.md`.
        if !pkg_version.contains('-') {
            let entries = bundled_changelog();
            let latest = entries
                .first()
                .expect("bundled_changelog must contain at least one release");
            assert_eq!(
                latest.version, pkg_version,
                "newest docs/releases/v*.md ({}) must match Cargo.toml ({pkg_version})",
                latest.version
            );
            let release_date = latest
                .date
                .as_deref()
                .expect("latest bundled release must declare a Release Date");

            let changelog_md = std::fs::read_to_string(manifest_dir.join("../../CHANGELOG.md"))
                .expect("read root CHANGELOG.md");
            let expected_heading = format!("## [{pkg_version}] - {release_date}");
            assert!(
                changelog_md
                    .lines()
                    .any(|line| line.trim() == expected_heading),
                "CHANGELOG.md must contain `{expected_heading}` matching docs/releases/v{pkg_version}.md"
            );
        }
    }
}
