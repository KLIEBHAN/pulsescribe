//! Typed Tauri v2 IPC commands bridging the lazy WebView UI to `pulsescribe-*` crates.

mod content;
mod file_transcription;
mod hotkeys;
mod models;
mod settings;
mod system;
#[cfg(test)]
mod tests;

pub use content::*;
pub use file_transcription::*;
pub use hotkeys::*;
pub use models::*;
pub use settings::*;
pub use system::*;

use std::path::Path;
#[cfg(any(target_os = "macos", target_os = "windows"))]
use std::process::Command;

use pulsescribe_core::daemon_status_feedback::{
    build_daemon_status_hint, build_daemon_status_label, StatusDetail,
};
use pulsescribe_core::paths::ensure_private_dir;
use pulsescribe_core::{load_ui_language_pref, status_de, AppState, DaemonStatusError, UiLanguage};
use pulsescribe_platform::PlatformKind;
use tauri::State;
use url::Url;

use crate::state::DesktopState;

/// Mask an API key for display (keeps only short non-sensitive prefix/suffix hint).
pub fn mask_secret(secret: &str) -> String {
    let trimmed = secret.trim();
    let chars: Vec<char> = trimmed.chars().collect();
    if chars.len() <= 8 {
        return "••••".to_owned();
    }
    let prefix: String = chars[..3].iter().collect();
    let suffix: String = chars[chars.len() - 4..].iter().collect();
    format!("{prefix}…{suffix}")
}

/// Strip credentials, query parameters, and fragments from a URL before placing it in diagnostics.
pub fn redact_url_for_diagnostics(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let Ok(mut url) = Url::parse(trimmed) else {
        return "[REDACTED_URL]".to_owned();
    };
    if !url.username().is_empty() || url.password().is_some() {
        let _ = url.set_username("REDACTED");
        let _ = url.set_password(None);
    }
    let had_query = url.query().is_some();
    url.set_query(None);
    url.set_fragment(None);
    if had_query {
        format!("{url}?[REDACTED]")
    } else {
        url.into()
    }
}

/// Redact common secret tokens from diagnostic log tails before writing or returning them.
pub fn redact_log_text(raw: &str) -> String {
    raw.lines()
        .map(|line| {
            let lower = line.to_ascii_lowercase();
            if lower.contains("api_key=")
                || lower.contains("bearer ")
                || lower.contains("authorization:")
                || lower.contains("token=")
                || lower.contains("x-goog-api-key")
                || lower.contains("aiza")
                || line.contains("sk-")
                || line.contains("gsk_")
            {
                "[REDACTED_LOG_LINE]"
            } else {
                line
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Open a local directory in Finder (macOS) or Explorer (Windows), reaping the launcher child.
pub fn open_directory_in_os(dir: &Path) -> Result<(), String> {
    ensure_private_dir(dir).map_err(|err| format!("Failed to prepare config directory: {err}"))?;
    if !dir.is_dir() {
        return Err(format!("Config path is not a directory: {}", dir.display()));
    }
    #[cfg(target_os = "macos")]
    {
        let mut child = Command::new("open")
            .arg(dir)
            .spawn()
            .map_err(|err| format!("Failed to open Finder: {err}"))?;
        std::thread::spawn(move || {
            let _ = child.wait();
        });
        Ok(())
    }
    #[cfg(target_os = "windows")]
    {
        let mut child = Command::new("explorer")
            .arg(dir)
            .spawn()
            .map_err(|err| format!("Failed to open Explorer: {err}"))?;
        std::thread::spawn(move || {
            let _ = child.wait();
        });
        Ok(())
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = dir;
        Err("Opening config folder is unsupported on this OS".to_owned())
    }
}

fn localized_app_status(
    state: AppState,
    detail: Option<&str>,
    error: Option<&DaemonStatusError>,
    lang: UiLanguage,
) -> (String, String) {
    match lang {
        UiLanguage::En => {
            let status_detail = match (error, detail) {
                (Some(err), _) => StatusDetail::Error(err),
                (None, Some(text)) => StatusDetail::Text(text),
                (None, None) => StatusDetail::None,
            };
            (
                build_daemon_status_label(state, status_detail, false, 80),
                build_daemon_status_hint(state, status_detail, 140),
            )
        }
        UiLanguage::De => (
            status_de::label(state, detail, error),
            status_de::hint(state, detail, error),
        ),
    }
}

#[tauri::command]
pub fn get_app_state(state: State<'_, DesktopState>) -> AppStatePayload {
    let cached = state.cached_status();
    let cfg = state.daemon.config();
    let platform = PlatformKind::current();

    let (ui_language, resolved_ui_language) = load_ui_language_pref(&state.preferences);
    let (status_label, status_hint) = localized_app_status(
        cached.state,
        cached.detail.as_deref(),
        cached.error.as_ref(),
        resolved_ui_language,
    );

    AppStatePayload {
        version: env!("CARGO_PKG_VERSION").to_owned(),
        platform: match platform {
            PlatformKind::MacOs => "macos",
            PlatformKind::Windows => "windows",
            PlatformKind::Linux => "linux",
            PlatformKind::Other => "other",
        }
        .to_owned(),
        paste_shortcut: platform.paste_shortcut_hint().to_owned(),
        config_dir: state.config_dir.display().to_string(),
        daemon_state: cached.state,
        status_label,
        status_hint,
        last_test_transcript: cached.last_test_transcript,
        last_test_error: cached.last_test_error,
        onboarding_step: state.preferences.get_onboarding_step(),
        onboarding_choice: state.preferences.get_onboarding_choice(),
        initial_route: state.pending_route(),
        toggle_hotkey: cfg.hotkeys.toggle,
        hold_hotkey: cfg.hotkeys.hold,
        secondary_toggle_hotkey: cfg.hotkeys.secondary_toggle,
        secondary_hold_hotkey: cfg.hotkeys.secondary_hold,
        recording_mode: cfg.recording_mode.as_str().to_owned(),
        mode: cfg.mode.as_str().to_owned(),
        ui_language: ui_language.to_owned(),
        resolved_ui_language: resolved_ui_language.as_str().to_owned(),
    }
}
