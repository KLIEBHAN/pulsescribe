use std::fs;
#[cfg(any(target_os = "macos", target_os = "windows"))]
use std::process::Command;
use std::sync::Arc;

use chrono::Local;
use pulsescribe_audio::list_input_devices;
use pulsescribe_core::atomic_io::write_text_atomic_restricted;
use pulsescribe_core::paths::AppPaths;
use pulsescribe_core::AppState;
use pulsescribe_local_asr::LocalRuntimeCapabilities;
use pulsescribe_platform::{get_autostart_status, set_autostart_enabled, AutostartStatus};
use serde::Serialize;
use tauri::{AppHandle, State};
use url::Url;

use crate::state::DesktopState;
use crate::updates::UpdateStateSnapshot;
use crate::{make_update_listener, publish_update_state};

use super::{
    build_settings_payload, open_directory_in_os, redact_log_text, redact_url_for_diagnostics,
    AudioDevicePayload,
};

#[derive(Debug, Clone, Serialize)]
pub struct DiagnosticsExportPayload {
    pub path: String,
    pub preview: String,
}

/// Strictly validate that a release URL points to this repository on `https://github.com`.
pub fn validate_release_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("Invalid release URL".to_owned());
    }
    let parsed = Url::parse(trimmed).map_err(|_| "Invalid release URL".to_owned())?;
    if parsed.scheme() != "https" {
        return Err("Only HTTPS GitHub release URLs are allowed".to_owned());
    }
    if !parsed
        .host_str()
        .is_some_and(|h| h.eq_ignore_ascii_case("github.com"))
    {
        return Err("Release URL must point to github.com".to_owned());
    }
    if !parsed.username().is_empty() || parsed.password().is_some() || parsed.port().is_some() {
        return Err("Release URL must not contain credentials or custom ports".to_owned());
    }
    let path_lower = parsed.path().to_ascii_lowercase();
    let repo_prefix = "/kliebhan/pulsescribe";
    let valid_repo = path_lower == repo_prefix
        || path_lower
            .strip_prefix(repo_prefix)
            .is_some_and(|rest| rest.starts_with('/'));
    if !valid_repo {
        return Err("Release URL must belong to KLIEBHAN/pulsescribe".to_owned());
    }
    Ok(parsed.into())
}

fn open_url_in_os(url: &str) -> Result<(), String> {
    let validated = validate_release_url(url)?;
    #[cfg(target_os = "macos")]
    {
        let mut child = Command::new("open")
            .arg(&validated)
            .spawn()
            .map_err(|err| format!("Failed to open browser: {err}"))?;
        std::thread::spawn(move || {
            let _ = child.wait();
        });
        Ok(())
    }
    #[cfg(target_os = "windows")]
    {
        let mut child = Command::new("rundll32.exe")
            .args(["url.dll,FileProtocolHandler", &validated])
            .spawn()
            .map_err(|err| format!("Failed to open browser: {err}"))?;
        std::thread::spawn(move || {
            let _ = child.wait();
        });
        Ok(())
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = validated;
        Err("Opening release URLs is unsupported on this OS".to_owned())
    }
}

#[tauri::command]
pub async fn open_config_dir(state: State<'_, DesktopState>) -> Result<(), String> {
    let dir = state.config_dir.clone();
    tokio::task::spawn_blocking(move || open_directory_in_os(&dir))
        .await
        .map_err(|err| format!("Failed to open config folder: {err}"))?
}

#[tauri::command]
pub async fn open_release_url(url: String) -> Result<(), String> {
    tokio::task::spawn_blocking(move || open_url_in_os(&url))
        .await
        .map_err(|err| format!("Failed to open release URL: {err}"))?
}

#[tauri::command]
pub fn get_changelog() -> Vec<crate::changelog::ChangelogEntry> {
    crate::changelog::bundled_changelog()
}

#[tauri::command]
pub async fn get_autostart() -> Result<AutostartStatus, String> {
    tokio::task::spawn_blocking(get_autostart_status)
        .await
        .map_err(|err| format!("Failed to query autostart status: {err}"))
}

#[tauri::command]
pub async fn set_autostart(enabled: bool) -> Result<AutostartStatus, String> {
    tokio::task::spawn_blocking(move || set_autostart_enabled(enabled).map_err(|e| e.to_string()))
        .await
        .map_err(|err| format!("Failed to update autostart setting: {err}"))?
}

#[tauri::command]
pub async fn export_diagnostics(
    state: State<'_, DesktopState>,
) -> Result<DiagnosticsExportPayload, String> {
    let cfg = state.daemon.config();
    let mut settings = build_settings_payload(&state.preferences, &cfg);
    settings.openai_compatible_base_url =
        redact_url_for_diagnostics(&settings.openai_compatible_base_url);
    settings.refine_base_url = redact_url_for_diagnostics(&settings.refine_base_url);
    let perms = state.permissions.snapshot();
    let cache = state.local_asr.cache().clone();
    let log_path = state.paths.log_file();
    let config_dir = state.config_dir.clone();

    tokio::task::spawn_blocking(move || {
        let models = cache.list_statuses();
        let devices = list_input_devices().unwrap_or_default();
        let log_tail = fs::read(&log_path)
            .ok()
            .map(|bytes| {
                let raw = String::from_utf8_lossy(&bytes);
                let lines: Vec<&str> = raw.lines().collect();
                let start = lines.len().saturating_sub(120);
                redact_log_text(&lines[start..].join("\n"))
            })
            .unwrap_or_default();

        let stamp = Local::now().format("%Y%m%d-%H%M%S").to_string();
        let report = serde_json::json!({
            "generated_at": Local::now().to_rfc3339(),
            "version": env!("CARGO_PKG_VERSION"),
            "os": std::env::consts::OS,
            "arch": std::env::consts::ARCH,
            "local_capabilities": LocalRuntimeCapabilities::current(),
            "permissions": perms,
            "settings_redacted": settings,
            "audio_devices": devices.into_iter().map(AudioDevicePayload::from).collect::<Vec<_>>(),
            "local_models": models,
            "recent_log_tail": log_tail,
        });
        let pretty = serde_json::to_string_pretty(&report)
            .map_err(|err| format!("Failed to serialize diagnostics: {err}"))?;
        let out_path = config_dir.join(format!("diagnostics-{stamp}.json"));
        AppPaths::new(&config_dir)
            .ensure_config_dir()
            .map_err(|err| format!("Failed to secure config directory: {err}"))?;
        write_text_atomic_restricted(&out_path, &pretty)
            .map_err(|err| format!("Failed to write diagnostics bundle: {err}"))?;

        let preview = if pretty.chars().count() > 2500 {
            let prefix: String = pretty.chars().take(2500).collect();
            format!("{prefix}\n… (truncated; see full file)")
        } else {
            pretty
        };
        Ok(DiagnosticsExportPayload {
            path: out_path.display().to_string(),
            preview,
        })
    })
    .await
    .map_err(|err| format!("Diagnostics export failed: {err}"))?
}

#[tauri::command]
pub fn get_update_state(state: State<'_, DesktopState>) -> UpdateStateSnapshot {
    state.updater.snapshot()
}

#[tauri::command]
pub async fn check_for_updates(
    app: AppHandle,
    state: State<'_, DesktopState>,
) -> Result<UpdateStateSnapshot, String> {
    let updater = Arc::clone(&state.updater);
    let listener = make_update_listener(app);
    Ok(updater.run_check(true, listener).await)
}

#[tauri::command]
pub async fn download_update(
    app: AppHandle,
    state: State<'_, DesktopState>,
) -> Result<UpdateStateSnapshot, String> {
    let updater = Arc::clone(&state.updater);
    let listener = make_update_listener(app);
    Ok(updater.run_download(listener).await)
}

#[tauri::command]
pub fn install_update(
    app: AppHandle,
    state: State<'_, DesktopState>,
) -> Result<UpdateStateSnapshot, String> {
    let is_busy = matches!(
        state.daemon.state(),
        AppState::Loading
            | AppState::Listening
            | AppState::Recording
            | AppState::Transcribing
            | AppState::Refining
    );
    match state.updater.begin_install(is_busy) {
        Ok(should_exit) => {
            let snapshot = state.updater.snapshot();
            publish_update_state(&app, snapshot.clone());
            if should_exit {
                state.set_quitting();
                state.cancel_all_downloads();
                state.cancel_file_transcription();
                let exit_app = app.clone();
                tauri::async_runtime::spawn(async move {
                    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                    exit_app.exit(0);
                });
            }
            Ok(snapshot)
        }
        Err(err) => {
            publish_update_state(&app, state.updater.snapshot());
            Err(err)
        }
    }
}
