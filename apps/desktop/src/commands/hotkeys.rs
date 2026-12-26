use pulsescribe_audio::{list_input_devices, InputDeviceInfo};
use pulsescribe_core::hotkey::{
    macos_hotkeys_conflict, normalize_windows_hotkey, validate_macos_hotkey_change,
    windows_hotkeys_conflict,
};
use pulsescribe_core::{
    HotkeyKind, HotkeyValidationContext, HotkeyValidationLevel, HotkeyValidationResult,
};
use pulsescribe_daemon::HotkeyCaptureStart;
use pulsescribe_platform::{PermissionKind, PermissionSnapshot, PlatformKind};
use serde::Serialize;
use tauri::{AppHandle, Manager, State};

use crate::state::DesktopState;
use crate::window::MAIN_WINDOW_LABEL;

#[derive(Debug, Clone, Serialize)]
pub struct AudioDevicePayload {
    pub id: Option<String>,
    pub name: String,
    pub default_sample_rate: u32,
    pub default_channels: u16,
    pub is_default: bool,
}

impl From<InputDeviceInfo> for AudioDevicePayload {
    fn from(info: InputDeviceInfo) -> Self {
        Self {
            id: info.id,
            name: info.name,
            default_sample_rate: info.default_sample_rate,
            default_channels: info.default_channels,
            is_default: info.is_default,
        }
    }
}

/// Validate a proposed hotkey change for `platform` against optional peer shortcuts.
#[allow(clippy::too_many_arguments)]
pub fn validate_hotkey_for_platform_with_peers<F>(
    platform: PlatformKind,
    kind: HotkeyKind,
    raw_value: &str,
    toggle_current: &str,
    hold_current: &str,
    replace_other: bool,
    other_hotkeys: Option<&[String]>,
    input_monitoring_allowed: bool,
    carbon_probe: F,
) -> HotkeyValidationResult
where
    F: FnOnce(pulsescribe_core::CarbonHotkey) -> bool,
{
    let effective_replace_other = replace_other || other_hotkeys.is_some();
    let base = validate_hotkey_for_platform(
        platform,
        kind,
        raw_value,
        toggle_current,
        hold_current,
        effective_replace_other,
        input_monitoring_allowed,
        carbon_probe,
    );
    if base.level == HotkeyValidationLevel::Error || base.normalized.is_empty() {
        return base;
    }

    if let Some(peers) = other_hotkeys {
        for peer in peers {
            let peer_norm = peer.trim().to_ascii_lowercase();
            if peer_norm.is_empty() {
                continue;
            }
            if platform.is_macos() {
                if base.normalized == peer_norm {
                    return HotkeyValidationResult {
                        normalized: base.normalized,
                        level: HotkeyValidationLevel::Error,
                        message: Some("Hotkeys can't use the same shortcut.".to_owned()),
                    };
                }
                if macos_hotkeys_conflict(Some(&base.normalized), Some(&peer_norm)) {
                    return HotkeyValidationResult {
                        normalized: base.normalized,
                        level: HotkeyValidationLevel::Error,
                        message: Some("Hotkeys can't overlap.".to_owned()),
                    };
                }
            } else if windows_hotkeys_conflict(Some(&base.normalized), Some(&peer_norm)) {
                return HotkeyValidationResult {
                    normalized: base.normalized,
                    level: HotkeyValidationLevel::Error,
                    message: Some(format!("Conflicts with another hotkey ({peer_norm}).")),
                };
            }
        }
    }

    base
}

/// Validate a proposed hotkey change for `platform` using the supplied macOS Carbon probe.
#[allow(clippy::too_many_arguments)]
pub fn validate_hotkey_for_platform<F>(
    platform: PlatformKind,
    kind: HotkeyKind,
    raw_value: &str,
    toggle_current: &str,
    hold_current: &str,
    replace_other: bool,
    input_monitoring_allowed: bool,
    carbon_probe: F,
) -> HotkeyValidationResult
where
    F: FnOnce(pulsescribe_core::CarbonHotkey) -> bool,
{
    if platform.is_macos() {
        let ctx = HotkeyValidationContext {
            toggle_current: toggle_current.to_owned(),
            hold_current: hold_current.to_owned(),
            replace_other,
            input_monitoring_allowed,
        };
        return validate_macos_hotkey_change(kind, Some(raw_value), &ctx, carbon_probe);
    }

    match normalize_windows_hotkey(Some(raw_value)) {
        Err(msg) => HotkeyValidationResult {
            normalized: raw_value.trim().to_ascii_lowercase(),
            level: HotkeyValidationLevel::Error,
            message: Some(msg),
        },
        Ok(normalized) => {
            if normalized.is_empty() {
                return HotkeyValidationResult {
                    normalized,
                    level: HotkeyValidationLevel::Ok,
                    message: None,
                };
            }
            let other = match kind {
                HotkeyKind::Toggle => hold_current,
                HotkeyKind::Hold => toggle_current,
            };
            if !replace_other && windows_hotkeys_conflict(Some(&normalized), Some(other)) {
                return HotkeyValidationResult {
                    normalized,
                    level: HotkeyValidationLevel::Error,
                    message: Some(format!("Conflicts with the other hotkey ({other}).")),
                };
            }
            HotkeyValidationResult {
                normalized,
                level: HotkeyValidationLevel::Ok,
                message: None,
            }
        }
    }
}

fn parse_permission_kind(raw: &str) -> Result<PermissionKind, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "microphone" | "mic" => Ok(PermissionKind::Microphone),
        "accessibility" => Ok(PermissionKind::Accessibility),
        "input_monitoring" | "inputmonitoring" => Ok(PermissionKind::InputMonitoring),
        other => Err(format!("Unknown permission kind: {other}")),
    }
}

#[tauri::command]
pub fn validate_hotkey(
    state: State<'_, DesktopState>,
    kind: String,
    value: String,
    toggle_current: String,
    hold_current: String,
    replace_other: bool,
    other_hotkeys: Option<Vec<String>>,
) -> HotkeyValidationResult {
    let kind = HotkeyKind::from_str_or_toggle(&kind);
    let input_monitoring = state.permissions.has_input_monitoring();
    #[cfg(target_os = "macos")]
    let probe = pulsescribe_platform::macos::probe_carbon_hotkey;
    #[cfg(not(target_os = "macos"))]
    let probe = |_: pulsescribe_core::CarbonHotkey| true;
    validate_hotkey_for_platform_with_peers(
        PlatformKind::current(),
        kind,
        &value,
        &toggle_current,
        &hold_current,
        replace_other,
        other_hotkeys.as_deref(),
        input_monitoring,
        probe,
    )
}

#[tauri::command]
pub fn check_permissions(state: State<'_, DesktopState>) -> PermissionSnapshot {
    let snapshot = state.permissions.snapshot();
    if snapshot.input_monitoring {
        state.daemon.ensure_hotkeys_registered();
    }
    snapshot
}

#[tauri::command]
pub fn request_permission(state: State<'_, DesktopState>, kind: String) -> Result<(), String> {
    let parsed = parse_permission_kind(&kind)?;
    state
        .permissions
        .request_permission(parsed)
        .map_err(|err| err.to_string())?;
    if parsed == PermissionKind::InputMonitoring && state.permissions.has_input_monitoring() {
        state.daemon.ensure_hotkeys_registered();
    }
    Ok(())
}

#[tauri::command]
pub fn open_privacy_settings(state: State<'_, DesktopState>, kind: String) -> Result<(), String> {
    let parsed = parse_permission_kind(&kind)?;
    state
        .permissions
        .open_privacy_settings(parsed)
        .map_err(|err| err.to_string())
}

#[tauri::command]
pub async fn list_audio_devices() -> Result<Vec<AudioDevicePayload>, String> {
    tokio::task::spawn_blocking(|| {
        list_input_devices()
            .map(|devices| devices.into_iter().map(AudioDevicePayload::from).collect())
            .map_err(|err| err.to_string())
    })
    .await
    .map_err(|err| format!("Audio device query failed: {err}"))?
}

#[tauri::command]
pub fn toggle_dictation(state: State<'_, DesktopState>) {
    state.daemon.toggle_recording();
}

#[tauri::command]
pub fn start_test_dictation(state: State<'_, DesktopState>) {
    state.update_status(|s| {
        s.last_test_transcript = None;
        s.last_test_error = None;
    });
    state.daemon.start_test();
}

#[tauri::command]
pub fn cancel_dictation(state: State<'_, DesktopState>) {
    state.daemon.cancel();
}

#[tauri::command]
pub fn set_test_hotkey_mode(state: State<'_, DesktopState>, enabled: bool) {
    state.daemon.set_test_hotkey_mode(enabled);
}

/// Turns the global hotkeys off while the settings record keys.
#[tauri::command]
pub async fn start_hotkey_capture(
    app: AppHandle,
    state: State<'_, DesktopState>,
) -> Result<HotkeyCaptureStart, String> {
    let start = state.daemon.start_hotkey_capture().await;
    // A window closed in the meantime has already sent its stop, possibly before this start.
    if app.get_webview_window(MAIN_WINDOW_LABEL).is_none() {
        state.daemon.stop_hotkey_capture();
    }
    Ok(start)
}

#[tauri::command]
pub fn stop_hotkey_capture(state: State<'_, DesktopState>) {
    state.daemon.stop_hotkey_capture();
}
