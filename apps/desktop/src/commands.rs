//! Typed Tauri v2 IPC commands bridging the lazy WebView UI to `pulsescribe-*` crates.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use chrono::Local;
use pulsescribe_audio::{list_input_devices, InputDeviceInfo, SUPPORTED_AUDIO_EXTENSIONS};
use pulsescribe_core::atomic_io::write_text_atomic_restricted;
use pulsescribe_core::daemon_status_feedback::{
    build_daemon_status_hint, build_daemon_status_label, StatusDetail,
};
use pulsescribe_core::env::parse_bool;
use pulsescribe_core::hotkey::{
    macos_hotkeys_conflict, normalize_windows_hotkey, validate_macos_hotkey_change,
    windows_hotkeys_conflict,
};
use pulsescribe_core::onboarding::{OnboardingChoice, OnboardingStep};
use pulsescribe_core::paths::{ensure_private_dir, AppPaths};
use pulsescribe_core::prompts::{
    build_prompt_overrides_from_editor_state, PromptEditorContext, PromptsConfig,
};
use pulsescribe_core::vocabulary::{
    analyze_vocabulary_text, DEEPGRAM_KEYWORD_LIMIT, LOCAL_KEYWORD_LIMIT,
};
use pulsescribe_core::{
    status_de, AppState, DaemonErrorCode, DaemonStatusError, HotkeyKind, HotkeyValidationContext,
    HotkeyValidationLevel, HotkeyValidationResult, PreferencesStore, TranscriptEntry, UiLanguage,
};
use pulsescribe_daemon::{
    effective_model_name, DaemonConfig, FileTranscriptionError, FileTranscriptionProgress,
    HotkeyCaptureStart, LocalPreviewMode, RecordingMode,
};
use pulsescribe_local_asr::{
    resolve_model_spec, LocalRuntimeCapabilities, ModelSpec, ModelStatus, DEFAULT_LOCAL_MODEL_ID,
};
use pulsescribe_overlay::OverlayCommand;
use pulsescribe_platform::{
    get_autostart_status, set_autostart_enabled, ArboardClipboard, AutostartStatus,
    ClipboardBackend, PermissionKind, PermissionSnapshot, PlatformKind,
};
use pulsescribe_providers::openai_compatible::API_KEY_ENV_VAR as OPENAI_COMPATIBLE_API_KEY_ENV_VAR;
use pulsescribe_providers::{
    list_server_models, DEFAULT_LIST_MODELS_TIMEOUT, REFINE_API_KEY_ENV_VAR,
    REFINE_BASE_URL_ENV_VAR, REFINE_REASONING_EFFORT_ENV_VAR,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tauri::{AppHandle, Manager, State};
use tauri_plugin_dialog::DialogExt;
use url::Url;

use crate::state::DesktopState;
use crate::tray::{
    load_ui_language_pref, normalize_ui_language_pref, resolve_ui_language, TrayController,
};
use crate::updates::UpdateStateSnapshot;
use crate::window::{
    emit_to_main_if_open, emit_to_transcribe_if_open, FILE_TRANSCRIPTION_PROGRESS_EVENT,
    MAIN_WINDOW_LABEL, MODEL_DOWNLOAD_FINISHED_EVENT, MODEL_DOWNLOAD_PROGRESS_EVENT,
    TRANSCRIBE_CONTEXT_CHANGED_EVENT, TRANSCRIBE_WINDOW_LABEL,
};
use crate::{make_update_listener, publish_update_state};

const API_KEY_NAMES: &[&str] = &[
    "DEEPGRAM_API_KEY",
    "OPENAI_API_KEY",
    "GROQ_API_KEY",
    "OPENROUTER_API_KEY",
    "GEMINI_API_KEY",
    "OPENAI_COMPATIBLE_API_KEY",
    "PULSESCRIBE_REFINE_API_KEY",
];

/// Top-level app status payload returned on window load.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppStatePayload {
    pub version: String,
    pub platform: String,
    pub paste_shortcut: String,
    pub config_dir: String,
    pub daemon_state: AppState,
    pub status_label: String,
    pub status_hint: String,
    pub status_detail: Option<String>,
    pub status_error: Option<DaemonStatusError>,
    pub last_transcript: Option<String>,
    pub last_test_transcript: Option<String>,
    pub last_test_error: Option<String>,
    pub onboarding_complete: bool,
    pub onboarding_step: OnboardingStep,
    pub onboarding_choice: Option<OnboardingChoice>,
    pub show_welcome_on_startup: bool,
    pub initial_route: String,
    pub local_capabilities: LocalRuntimeCapabilities,
    pub toggle_hotkey: Option<String>,
    pub hold_hotkey: Option<String>,
    pub secondary_toggle_hotkey: Option<String>,
    pub secondary_hold_hotkey: Option<String>,
    pub recording_mode: String,
    pub mode: String,
    pub ui_language: String,
    pub resolved_ui_language: String,
}

/// Settings view payload. Never exposes raw API key secrets to the WebView.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SettingsPayload {
    pub recording_mode: String,
    pub mode: String,
    pub model: String,
    pub local_model: String,
    pub language: String,
    pub refine: bool,
    pub refine_provider: String,
    pub refine_model: String,
    pub refine_base_url: String,
    pub refine_reasoning_effort: String,
    pub audio_refine: bool,
    pub context: String,
    pub voice_commands: bool,
    pub streaming: bool,
    pub local_preview: String,
    pub deepgram_warm_websocket: bool,
    pub overlay_enabled: bool,
    pub sound_enabled: bool,
    pub auto_paste: bool,
    pub audio_auto_paste: bool,
    pub show_rtf: bool,
    pub input_device: String,
    pub toggle_hotkey: String,
    pub hold_hotkey: String,
    pub secondary_toggle_hotkey: String,
    pub secondary_hold_hotkey: String,
    pub transcribing_timeout_secs: f64,
    pub openai_compatible_base_url: String,
    pub openai_compatible_model: String,
    pub openrouter_provider_order: String,
    pub openrouter_allow_fallbacks: bool,
    pub api_keys_configured: BTreeMap<String, bool>,
    pub api_keys_masked: BTreeMap<String, String>,
}

/// Partial settings save payload accepted from the WebView.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct SaveSettingsInput {
    pub recording_mode: Option<String>,
    pub mode: Option<String>,
    pub model: Option<String>,
    pub local_model: Option<String>,
    pub language: Option<String>,
    pub refine: Option<bool>,
    pub refine_provider: Option<String>,
    pub refine_model: Option<String>,
    pub refine_base_url: Option<String>,
    pub refine_reasoning_effort: Option<String>,
    pub audio_refine: Option<bool>,
    pub context: Option<String>,
    pub voice_commands: Option<bool>,
    pub streaming: Option<bool>,
    pub local_preview: Option<String>,
    pub deepgram_warm_websocket: Option<bool>,
    pub overlay_enabled: Option<bool>,
    pub sound_enabled: Option<bool>,
    pub auto_paste: Option<bool>,
    pub audio_auto_paste: Option<bool>,
    pub show_rtf: Option<bool>,
    pub input_device: Option<String>,
    pub toggle_hotkey: Option<String>,
    pub hold_hotkey: Option<String>,
    pub secondary_toggle_hotkey: Option<String>,
    pub secondary_hold_hotkey: Option<String>,
    pub transcribing_timeout_secs: Option<f64>,
    pub openai_compatible_base_url: Option<String>,
    pub openai_compatible_model: Option<String>,
    pub openrouter_provider_order: Option<String>,
    pub openrouter_allow_fallbacks: Option<bool>,
    /// Map of API key env name -> `Some("new-key")` to save, `Some("")` or `None` to remove.
    #[serde(default)]
    pub api_keys: BTreeMap<String, Option<String>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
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

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HistoryEntryPayload {
    pub timestamp: String,
    pub text: String,
    pub mode: Option<String>,
    pub language: Option<String>,
    pub app: Option<String>,
    pub refined: bool,
}

impl From<TranscriptEntry> for HistoryEntryPayload {
    fn from(entry: TranscriptEntry) -> Self {
        Self {
            timestamp: entry.timestamp,
            text: entry.text,
            mode: entry.mode,
            language: entry.language,
            app: entry.app,
            refined: entry.refined,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VocabularyPayload {
    pub keywords: Vec<String>,
    pub issues: Vec<String>,
    pub local_limit: usize,
    pub deepgram_limit: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PromptsPayload {
    pub contexts: Vec<PromptContextInfo>,
    pub drafts: BTreeMap<String, String>,
    pub defaults: BTreeMap<String, String>,
    pub has_custom_overrides: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PromptContextInfo {
    pub key: String,
    pub label: String,
    pub description: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LocalModelsPayload {
    pub models: Vec<ModelStatus>,
    pub active_downloads: Vec<String>,
    pub loaded_model_id: Option<String>,
    pub capabilities: LocalRuntimeCapabilities,
    pub default_model_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ThemePreferencePayload {
    pub theme: String,
    pub accent: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UiLanguagePayload {
    pub language: String,
    pub resolved: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiagnosticsExportPayload {
    pub path: String,
    pub preview: String,
}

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

/// Resolve a non-empty explicit model identifier against the local ASR catalog.
pub fn resolve_explicit_model_spec(model_id: &str) -> Result<&'static ModelSpec, String> {
    let trimmed = model_id.trim();
    if trimmed.is_empty() {
        return Err("Model ID must not be empty".to_owned());
    }
    resolve_model_spec(Some(trimmed)).ok_or_else(|| format!("Unknown local model '{trimmed}'"))
}

/// Build [`SettingsPayload`] from the resolved [`DaemonConfig`] (which already applies dotenv
/// `${VAR}` expansion and `process_env` fallbacks) plus non-secret `.env` model preferences.
pub fn build_settings_payload(store: &PreferencesStore, cfg: &DaemonConfig) -> SettingsPayload {
    let env = store.read_env_file();
    let mut api_keys_configured = BTreeMap::new();
    let mut api_keys_masked = BTreeMap::new();
    for &key in API_KEY_NAMES {
        let val = cfg
            .provider_env
            .get(key)
            .map(str::trim)
            .filter(|v| !v.is_empty());
        api_keys_configured.insert(key.to_owned(), val.is_some());
        if let Some(secret) = val {
            api_keys_masked.insert(key.to_owned(), mask_secret(secret));
        }
    }

    let voice_commands =
        parse_bool(cfg.provider_env.get("PULSESCRIBE_VOICE_COMMANDS")).unwrap_or(true);
    let openrouter_allow_fallbacks =
        parse_bool(cfg.provider_env.get("OPENROUTER_ALLOW_FALLBACKS")).unwrap_or(true);

    SettingsPayload {
        recording_mode: cfg.recording_mode.as_str().to_owned(),
        mode: cfg.mode.as_str().to_owned(),
        model: env
            .get("PULSESCRIBE_MODEL")
            .cloned()
            .or_else(|| {
                (!matches!(
                    cfg.mode,
                    pulsescribe_daemon::DaemonMode::Local
                        | pulsescribe_daemon::DaemonMode::OpenAiCompatible
                ))
                .then(|| cfg.model.clone())
                .flatten()
            })
            .unwrap_or_default(),
        local_model: env
            .get("PULSESCRIBE_LOCAL_MODEL")
            .cloned()
            .or_else(|| {
                (cfg.mode == pulsescribe_daemon::DaemonMode::Local)
                    .then(|| cfg.model.clone())
                    .flatten()
            })
            .unwrap_or_else(|| DEFAULT_LOCAL_MODEL_ID.to_owned()),
        language: cfg.language.clone().unwrap_or_else(|| "auto".to_owned()),
        refine: cfg.refine,
        refine_provider: cfg.refine_provider.clone().unwrap_or_default(),
        refine_model: cfg.refine_model.clone().unwrap_or_default(),
        refine_base_url: cfg
            .provider_env
            .get(REFINE_BASE_URL_ENV_VAR)
            .unwrap_or_default()
            .to_owned(),
        refine_reasoning_effort: cfg
            .provider_env
            .get(REFINE_REASONING_EFFORT_ENV_VAR)
            .unwrap_or_default()
            .to_owned(),
        audio_refine: cfg.audio_refine,
        context: cfg.context.clone().unwrap_or_default(),
        voice_commands,
        streaming: cfg.streaming,
        local_preview: cfg.local_preview.as_env_str().to_owned(),
        deepgram_warm_websocket: cfg.deepgram_warm_websocket,
        overlay_enabled: cfg.overlay_enabled,
        sound_enabled: cfg.sound_enabled,
        auto_paste: cfg.auto_paste,
        audio_auto_paste: cfg.audio_auto_paste,
        show_rtf: cfg.show_rtf,
        input_device: cfg.input_device.clone().unwrap_or_default(),
        toggle_hotkey: cfg.hotkeys.toggle.clone().unwrap_or_default(),
        hold_hotkey: cfg.hotkeys.hold.clone().unwrap_or_default(),
        secondary_toggle_hotkey: cfg.hotkeys.secondary_toggle.clone().unwrap_or_default(),
        secondary_hold_hotkey: cfg.hotkeys.secondary_hold.clone().unwrap_or_default(),
        transcribing_timeout_secs: cfg.timings.transcribing_timeout.as_secs_f64(),
        openai_compatible_base_url: cfg
            .provider_env
            .get("OPENAI_COMPATIBLE_BASE_URL")
            .unwrap_or_default()
            .to_owned(),
        openai_compatible_model: cfg
            .provider_env
            .get("OPENAI_COMPATIBLE_MODEL")
            .unwrap_or_default()
            .to_owned(),
        openrouter_provider_order: cfg
            .provider_env
            .get("OPENROUTER_PROVIDER_ORDER")
            .unwrap_or_default()
            .to_owned(),
        openrouter_allow_fallbacks,
        api_keys_configured,
        api_keys_masked,
    }
}

/// Convert [`SaveSettingsInput`] into atomic `.env` key/value updates (rejecting unknown API keys).
pub fn build_env_updates(
    patch: &SaveSettingsInput,
) -> Result<Vec<(String, Option<String>)>, String> {
    let mut updates: Vec<(String, Option<String>)> = Vec::new();
    let push_opt = |updates: &mut Vec<(String, Option<String>)>, key: &str, raw: &str| {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            updates.push((key.to_owned(), None));
        } else {
            updates.push((key.to_owned(), Some(trimmed.to_owned())));
        }
    };
    let push_bool = |updates: &mut Vec<(String, Option<String>)>, key: &str, val: bool| {
        updates.push((
            key.to_owned(),
            Some(if val { "true" } else { "false" }.to_owned()),
        ));
    };

    if let Some(ref recording_mode) = patch.recording_mode {
        let normalized = RecordingMode::parse(recording_mode)
            .ok_or_else(|| format!("Unsupported recording_mode setting: {recording_mode}"))?;
        updates.push((
            "PULSESCRIBE_RECORDING_MODE".to_owned(),
            Some(normalized.as_str().to_owned()),
        ));
    }
    if let Some(ref mode) = patch.mode {
        push_opt(&mut updates, "PULSESCRIBE_MODE", mode);
    }
    if let Some(ref model) = patch.model {
        push_opt(&mut updates, "PULSESCRIBE_MODEL", model);
    }
    if let Some(ref local_model) = patch.local_model {
        push_opt(&mut updates, "PULSESCRIBE_LOCAL_MODEL", local_model);
    }
    if let Some(ref language) = patch.language {
        let trimmed = language.trim();
        if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("auto") {
            updates.push(("PULSESCRIBE_LANGUAGE".to_owned(), None));
        } else {
            updates.push(("PULSESCRIBE_LANGUAGE".to_owned(), Some(trimmed.to_owned())));
        }
    }
    if let Some(val) = patch.refine {
        push_bool(&mut updates, "PULSESCRIBE_REFINE", val);
    }
    if let Some(ref val) = patch.refine_provider {
        push_opt(&mut updates, "PULSESCRIBE_REFINE_PROVIDER", val);
    }
    if let Some(ref val) = patch.refine_model {
        push_opt(&mut updates, "PULSESCRIBE_REFINE_MODEL", val);
    }
    if let Some(ref val) = patch.refine_base_url {
        push_opt(&mut updates, REFINE_BASE_URL_ENV_VAR, val);
    }
    if let Some(ref val) = patch.refine_reasoning_effort {
        push_opt(&mut updates, REFINE_REASONING_EFFORT_ENV_VAR, val);
    }
    if let Some(val) = patch.audio_refine {
        push_bool(&mut updates, "PULSESCRIBE_AUDIO_REFINE", val);
    }
    if let Some(ref val) = patch.context {
        push_opt(&mut updates, "PULSESCRIBE_CONTEXT", val);
    }
    if let Some(val) = patch.voice_commands {
        push_bool(&mut updates, "PULSESCRIBE_VOICE_COMMANDS", val);
    }
    if let Some(val) = patch.streaming {
        push_bool(&mut updates, "PULSESCRIBE_STREAMING", val);
    }
    if let Some(ref val) = patch.local_preview {
        let normalized = LocalPreviewMode::parse(val)
            .ok_or_else(|| format!("Unsupported local_preview setting: {val}"))?;
        updates.push((
            "PULSESCRIBE_LOCAL_PREVIEW".to_owned(),
            Some(normalized.as_env_str().to_owned()),
        ));
    }
    if let Some(val) = patch.deepgram_warm_websocket {
        push_bool(&mut updates, "PULSESCRIBE_DEEPGRAM_WARM_WEBSOCKET", val);
    }
    if let Some(val) = patch.overlay_enabled {
        push_bool(&mut updates, "PULSESCRIBE_OVERLAY", val);
    }
    if let Some(val) = patch.sound_enabled {
        push_bool(&mut updates, "PULSESCRIBE_SOUND", val);
    }
    if let Some(val) = patch.auto_paste {
        push_bool(&mut updates, "PULSESCRIBE_AUTO_PASTE", val);
    }
    if let Some(val) = patch.audio_auto_paste {
        push_bool(&mut updates, "PULSESCRIBE_AUDIO_AUTO_PASTE", val);
    }
    if let Some(val) = patch.show_rtf {
        push_bool(&mut updates, "PULSESCRIBE_SHOW_RTF", val);
    }
    if let Some(ref val) = patch.input_device {
        push_opt(&mut updates, "PULSESCRIBE_INPUT_DEVICE", val);
    }
    if let Some(ref val) = patch.toggle_hotkey {
        let trimmed = val.trim().to_ascii_lowercase();
        updates.push((
            "PULSESCRIBE_TOGGLE_HOTKEY".to_owned(),
            (!trimmed.is_empty()).then_some(trimmed),
        ));
        updates.push(("PULSESCRIBE_HOTKEY".to_owned(), None));
        updates.push(("PULSESCRIBE_HOTKEY_MODE".to_owned(), None));
    }
    if let Some(ref val) = patch.hold_hotkey {
        let trimmed = val.trim().to_ascii_lowercase();
        updates.push((
            "PULSESCRIBE_HOLD_HOTKEY".to_owned(),
            (!trimmed.is_empty()).then_some(trimmed),
        ));
        updates.push(("PULSESCRIBE_HOTKEY".to_owned(), None));
        updates.push(("PULSESCRIBE_HOTKEY_MODE".to_owned(), None));
    }
    if let Some(ref val) = patch.secondary_toggle_hotkey {
        let trimmed = val.trim().to_ascii_lowercase();
        updates.push((
            "PULSESCRIBE_SECONDARY_TOGGLE_HOTKEY".to_owned(),
            (!trimmed.is_empty()).then_some(trimmed),
        ));
    }
    if let Some(ref val) = patch.secondary_hold_hotkey {
        let trimmed = val.trim().to_ascii_lowercase();
        updates.push((
            "PULSESCRIBE_SECONDARY_HOLD_HOTKEY".to_owned(),
            (!trimmed.is_empty()).then_some(trimmed),
        ));
    }
    if let Some(secs) = patch.transcribing_timeout_secs {
        if secs.is_finite() {
            let clamped = secs.clamp(5.0, 300.0);
            updates.push((
                "PULSESCRIBE_TRANSCRIBING_TIMEOUT".to_owned(),
                Some(format!("{clamped:.0}")),
            ));
        }
    }
    if let Some(ref val) = patch.openai_compatible_base_url {
        push_opt(&mut updates, "OPENAI_COMPATIBLE_BASE_URL", val);
    }
    if let Some(ref val) = patch.openai_compatible_model {
        push_opt(&mut updates, "OPENAI_COMPATIBLE_MODEL", val);
    }
    if let Some(ref val) = patch.openrouter_provider_order {
        push_opt(&mut updates, "OPENROUTER_PROVIDER_ORDER", val);
    }
    if let Some(val) = patch.openrouter_allow_fallbacks {
        push_bool(&mut updates, "OPENROUTER_ALLOW_FALLBACKS", val);
    }

    for (key, maybe_val) in &patch.api_keys {
        if !API_KEY_NAMES.contains(&key.as_str()) {
            return Err(format!("Unsupported API key setting: {key}"));
        }
        let cleaned = maybe_val
            .as_deref()
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(ToOwned::to_owned);
        updates.push((key.clone(), cleaned));
    }

    Ok(updates)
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

fn parse_permission_kind(raw: &str) -> Result<PermissionKind, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "microphone" | "mic" => Ok(PermissionKind::Microphone),
        "accessibility" => Ok(PermissionKind::Accessibility),
        "input_monitoring" | "inputmonitoring" => Ok(PermissionKind::InputMonitoring),
        other => Err(format!("Unknown permission kind: {other}")),
    }
}

fn build_prompts_payload(config: &PromptsConfig) -> PromptsPayload {
    let defaults_cfg = PromptsConfig::defaults();
    let mut drafts = BTreeMap::new();
    let mut defaults = BTreeMap::new();
    let mut contexts = Vec::with_capacity(PromptEditorContext::ALL.len());
    for ctx in PromptEditorContext::ALL {
        let key = ctx.as_str().to_owned();
        drafts.insert(key.clone(), config.editor_text(ctx));
        defaults.insert(key.clone(), defaults_cfg.editor_text(ctx));
        contexts.push(PromptContextInfo {
            key,
            label: ctx.label().to_owned(),
            description: ctx.description().to_owned(),
        });
    }
    let has_custom_overrides = !config.filter_overrides(&defaults_cfg).is_empty();
    PromptsPayload {
        contexts,
        drafts,
        defaults,
        has_custom_overrides,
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
        status_detail: cached.detail,
        status_error: cached.error,
        last_transcript: cached.last_transcript,
        last_test_transcript: cached.last_test_transcript,
        last_test_error: cached.last_test_error,
        onboarding_complete: state.preferences.is_onboarding_complete(),
        onboarding_step: state.preferences.get_onboarding_step(),
        onboarding_choice: state.preferences.get_onboarding_choice(),
        show_welcome_on_startup: state.preferences.get_show_welcome_on_startup(),
        initial_route: state.pending_route(),
        local_capabilities: LocalRuntimeCapabilities::current(),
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

#[tauri::command]
pub fn get_settings(state: State<'_, DesktopState>) -> SettingsPayload {
    let cfg = state.daemon.config();
    build_settings_payload(&state.preferences, &cfg)
}

#[tauri::command]
pub async fn save_settings(
    state: State<'_, DesktopState>,
    patch: SaveSettingsInput,
) -> Result<SettingsPayload, String> {
    let updates = build_env_updates(&patch)?;
    let prefs = Arc::clone(&state.preferences);
    let daemon = state.daemon.clone();
    tokio::task::spawn_blocking(move || {
        prefs
            .update_env_settings(&updates)
            .map_err(|err| format!("Failed to save settings: {err}"))?;
        daemon.reload_config();
        let fresh_cfg = DaemonConfig::from_store_reload(&prefs);
        Ok(build_settings_payload(&prefs, &fresh_cfg))
    })
    .await
    .map_err(|err| format!("Settings save task failed: {err}"))?
}

/// Resolve the effective key for `/models` discovery without ever exposing saved credentials to
/// the WebView. `saved_key_env_var` names the key that belongs to the server.
pub fn resolve_openai_compatible_api_key(
    cfg: &DaemonConfig,
    saved_key_env_var: &str,
    api_key_override: Option<&str>,
    clear_saved_api_key: bool,
) -> Option<String> {
    if let Some(key) = api_key_override.map(str::trim).filter(|k| !k.is_empty()) {
        return Some(key.to_owned());
    }
    if clear_saved_api_key {
        return None;
    }
    cfg.provider_env
        .get(saved_key_env_var)
        .map(str::trim)
        .filter(|k| !k.is_empty())
        .map(ToOwned::to_owned)
}

/// List the models of the transcription server, or of the refinement server when
/// `for_refinement` is set. The two have separate keys, so neither server sees the other's.
#[tauri::command]
pub async fn list_openai_compatible_models(
    state: State<'_, DesktopState>,
    base_url: String,
    api_key_override: Option<String>,
    clear_saved_api_key: Option<bool>,
    for_refinement: Option<bool>,
) -> Result<Vec<String>, String> {
    let trimmed_url = base_url.trim();
    if trimmed_url.is_empty() {
        return Ok(Vec::new());
    }
    let cfg = state.daemon.config();
    let saved_key_env_var = if for_refinement.unwrap_or(false) {
        REFINE_API_KEY_ENV_VAR
    } else {
        OPENAI_COMPATIBLE_API_KEY_ENV_VAR
    };
    let api_key = resolve_openai_compatible_api_key(
        &cfg,
        saved_key_env_var,
        api_key_override.as_deref(),
        clear_saved_api_key.unwrap_or(false),
    );
    let client = reqwest::Client::builder()
        .connect_timeout(DEFAULT_LIST_MODELS_TIMEOUT)
        .timeout(DEFAULT_LIST_MODELS_TIMEOUT)
        .build()
        .map_err(|err| format!("Failed to initialize HTTP client: {err}"))?;
    list_server_models(
        &client,
        trimmed_url,
        api_key.as_deref(),
        DEFAULT_LIST_MODELS_TIMEOUT,
    )
    .await
    .map_err(|err| err.to_string())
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
    state.permissions.snapshot()
}

#[tauri::command]
pub fn request_permission(state: State<'_, DesktopState>, kind: String) -> Result<(), String> {
    let parsed = parse_permission_kind(&kind)?;
    state
        .permissions
        .request_permission(parsed)
        .map_err(|err| err.to_string())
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
pub async fn get_history(
    state: State<'_, DesktopState>,
    limit: Option<usize>,
) -> Result<Vec<HistoryEntryPayload>, String> {
    let count = limit.unwrap_or(100).clamp(1, 500);
    let history = Arc::clone(&state.history);
    tokio::task::spawn_blocking(move || {
        history
            .get_recent_transcripts(count)
            .into_iter()
            .map(HistoryEntryPayload::from)
            .collect()
    })
    .await
    .map_err(|err| format!("Failed to read history: {err}"))
}

#[tauri::command]
pub async fn clear_history(state: State<'_, DesktopState>) -> Result<(), String> {
    let history = Arc::clone(&state.history);
    tokio::task::spawn_blocking(move || history.clear().map_err(|err| err.to_string()))
        .await
        .map_err(|err| format!("Failed to clear history: {err}"))?
}

#[tauri::command]
pub async fn delete_history_entry(
    state: State<'_, DesktopState>,
    timestamp: String,
    text: String,
) -> Result<bool, String> {
    let history = Arc::clone(&state.history);
    tokio::task::spawn_blocking(move || {
        history
            .delete_entry(&timestamp, &text)
            .map_err(|err| err.to_string())
    })
    .await
    .map_err(|err| format!("Failed to delete history entry: {err}"))?
}

#[tauri::command]
pub async fn copy_text_to_clipboard(text: String) -> Result<(), String> {
    tokio::task::spawn_blocking(move || {
        ArboardClipboard
            .write_text(&text)
            .map_err(|err| err.to_string())
    })
    .await
    .map_err(|err| format!("Clipboard task failed: {err}"))?
}

#[tauri::command]
pub fn get_vocabulary(state: State<'_, DesktopState>) -> VocabularyPayload {
    let loaded = state.vocabulary.load_state();
    VocabularyPayload {
        keywords: loaded.keywords(),
        issues: loaded.issues,
        local_limit: LOCAL_KEYWORD_LIMIT,
        deepgram_limit: DEEPGRAM_KEYWORD_LIMIT,
    }
}

#[tauri::command]
pub async fn save_vocabulary(
    state: State<'_, DesktopState>,
    raw_text: String,
) -> Result<VocabularyPayload, String> {
    let vocab = Arc::clone(&state.vocabulary);
    tokio::task::spawn_blocking(move || {
        let analysis = analyze_vocabulary_text(Some(&raw_text));
        let saved = vocab
            .save_state(&analysis.keywords)
            .map_err(|err| err.to_string())?;
        Ok(VocabularyPayload {
            keywords: saved.keywords(),
            issues: saved.issues,
            local_limit: LOCAL_KEYWORD_LIMIT,
            deepgram_limit: DEEPGRAM_KEYWORD_LIMIT,
        })
    })
    .await
    .map_err(|err| format!("Vocabulary save task failed: {err}"))?
}

#[tauri::command]
pub fn get_prompts(state: State<'_, DesktopState>) -> PromptsPayload {
    let cfg = state.prompts.load();
    build_prompts_payload(&cfg)
}

#[tauri::command]
pub async fn save_prompts(
    state: State<'_, DesktopState>,
    drafts: BTreeMap<String, String>,
) -> Result<PromptsPayload, String> {
    let prompts = Arc::clone(&state.prompts);
    tokio::task::spawn_blocking(move || {
        let existing = prompts.load();
        let overrides = build_prompt_overrides_from_editor_state(&existing, &drafts, None, None);
        let saved = prompts
            .save_overrides(&overrides)
            .map_err(|err| err.to_string())?;
        Ok(build_prompts_payload(&saved))
    })
    .await
    .map_err(|err| format!("Prompts save task failed: {err}"))?
}

#[tauri::command]
pub async fn reset_prompts(state: State<'_, DesktopState>) -> Result<PromptsPayload, String> {
    let prompts = Arc::clone(&state.prompts);
    tokio::task::spawn_blocking(move || {
        prompts.reset_to_defaults().map_err(|err| err.to_string())?;
        Ok(build_prompts_payload(&PromptsConfig::defaults()))
    })
    .await
    .map_err(|err| format!("Prompts reset task failed: {err}"))?
}

#[tauri::command]
pub async fn list_local_models(
    state: State<'_, DesktopState>,
) -> Result<LocalModelsPayload, String> {
    let cache = state.local_asr.cache().clone();
    let models = tokio::task::spawn_blocking(move || cache.list_statuses())
        .await
        .map_err(|err| format!("Failed to scan model cache: {err}"))?;
    let mut active_downloads = state.active_download_ids();
    if let Some(auto_id) = state.backend.active_local_download_model_id() {
        if !active_downloads.contains(&auto_id) {
            active_downloads.push(auto_id);
        }
    }
    Ok(LocalModelsPayload {
        models,
        active_downloads,
        loaded_model_id: state.local_asr.loaded_model_id(),
        capabilities: LocalRuntimeCapabilities::current(),
        default_model_id: DEFAULT_LOCAL_MODEL_ID.to_owned(),
    })
}

#[tauri::command]
pub async fn download_local_model(
    app: AppHandle,
    state: State<'_, DesktopState>,
    model_id: String,
) -> Result<LocalModelsPayload, String> {
    let spec = resolve_explicit_model_spec(&model_id)?;
    let guard = state.begin_download(spec.id)?;
    let cancel_flag = guard
        .cancel_flag()
        .expect("download guard always carries a cancel flag");

    let cache = state.local_asr.cache().clone();
    let downloader = state.downloader.clone();
    let app_clone = app.clone();
    let download_res = downloader
        .ensure_downloaded(&cache, spec, cancel_flag, |progress| {
            emit_to_main_if_open(&app_clone, MODEL_DOWNLOAD_PROGRESS_EVENT, &progress);
        })
        .await;

    drop(guard);
    match &download_res {
        Ok(_) => emit_to_main_if_open(
            &app,
            MODEL_DOWNLOAD_FINISHED_EVENT,
            &serde_json::json!({ "model_id": spec.id, "ok": true, "error": serde_json::Value::Null }),
        ),
        Err(err) => emit_to_main_if_open(
            &app,
            MODEL_DOWNLOAD_FINISHED_EVENT,
            &serde_json::json!({ "model_id": spec.id, "ok": false, "error": err.to_string() }),
        ),
    }
    download_res.map_err(|err| err.to_string())?;
    let current_cfg = state.daemon.config();
    if current_cfg.mode == pulsescribe_daemon::DaemonMode::Local
        && resolve_model_spec(current_cfg.model.as_deref()).is_some_and(|cur| cur.id == spec.id)
    {
        state.backend.sync_local_preload_state(&current_cfg);
    }
    list_local_models(state).await
}

#[tauri::command]
pub fn cancel_model_download(state: State<'_, DesktopState>, model_id: String) -> bool {
    let Ok(spec) = resolve_explicit_model_spec(&model_id) else {
        return false;
    };
    let manual = state.cancel_download(spec.id);
    let auto = state.backend.cancel_local_preload_if_matching(spec.id);
    manual || auto
}

#[tauri::command]
pub async fn delete_local_model(
    state: State<'_, DesktopState>,
    model_id: String,
) -> Result<LocalModelsPayload, String> {
    let spec = resolve_explicit_model_spec(&model_id)?;
    let _guard = state.begin_delete(spec.id)?;
    if spec.engine.is_streaming_preview() {
        state.backend.unload_local_streaming_preview();
    } else {
        let _ = state.backend.unload_local_model_if_matching(spec.id).await;
        if state.local_asr.loaded_model_id().as_deref() == Some(spec.id) {
            // Unload cached weights directly so an unrelated active auto-download/preload for a
            // newly configured model is not cancelled.
            state.local_asr.unload();
        }
    }
    let cache = state.local_asr.cache().clone();
    tokio::task::spawn_blocking(move || cache.remove_managed(spec))
        .await
        .map_err(|err| format!("Failed to delete model: {err}"))?
        .map_err(|err| err.to_string())?;
    drop(_guard);
    list_local_models(state).await
}

#[tauri::command]
pub fn unload_local_model(state: State<'_, DesktopState>) {
    state.backend.unload_local_model();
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

#[tauri::command]
pub async fn copy_last_transcript(
    state: State<'_, DesktopState>,
) -> Result<Option<String>, String> {
    Ok(state
        .daemon
        .copy_last_transcript()
        .await
        .map(ToOwned::to_owned))
}

#[tauri::command]
pub async fn set_onboarding_state(
    state: State<'_, DesktopState>,
    step: Option<String>,
    choice: Option<String>,
    show_welcome_on_startup: Option<bool>,
) -> Result<(), String> {
    let parsed_step = match step {
        Some(raw) => Some(
            OnboardingStep::parse(&raw).ok_or_else(|| format!("Unknown onboarding step: {raw}"))?,
        ),
        None => None,
    };
    let parsed_choice = match choice {
        Some(raw) if raw.trim().is_empty() => Some(None),
        Some(raw) => {
            Some(Some(OnboardingChoice::parse(&raw).ok_or_else(|| {
                format!("Unknown onboarding choice: {raw}")
            })?))
        }
        None => None,
    };
    let prefs = Arc::clone(&state.preferences);
    tokio::task::spawn_blocking(move || {
        if parsed_step.is_none() && parsed_choice.is_none() && show_welcome_on_startup.is_none() {
            return Ok(());
        }
        prefs
            .mutate_preferences(|map| {
                if let Some(step) = parsed_step {
                    map.insert(
                        "onboarding_step".to_owned(),
                        Value::String(step.as_str().to_owned()),
                    );
                    if step == OnboardingStep::Done {
                        map.insert("has_seen_onboarding".to_owned(), Value::Bool(true));
                    }
                }
                if let Some(choice) = parsed_choice {
                    match choice {
                        Some(choice) => {
                            map.insert(
                                "onboarding_choice".to_owned(),
                                Value::String(choice.as_str().to_owned()),
                            );
                        }
                        None => {
                            map.remove("onboarding_choice");
                        }
                    }
                }
                if let Some(show) = show_welcome_on_startup {
                    map.insert("show_welcome_on_startup".to_owned(), Value::Bool(show));
                }
            })
            .map_err(|err| err.to_string())
    })
    .await
    .map_err(|err| format!("Onboarding state save failed: {err}"))?
}

#[tauri::command]
pub fn get_theme_preference(state: State<'_, DesktopState>) -> ThemePreferencePayload {
    let prefs = state.preferences.load_preferences();
    let theme = prefs
        .get("ui_theme")
        .and_then(Value::as_str)
        .filter(|s| matches!(*s, "system" | "light" | "dark"))
        .unwrap_or("system")
        .to_owned();
    let accent = prefs
        .get("ui_accent")
        .and_then(Value::as_str)
        .filter(|s| matches!(*s, "mono" | "blue"))
        .unwrap_or("blue")
        .to_owned();
    ThemePreferencePayload { theme, accent }
}

#[tauri::command]
pub async fn save_theme_preference(
    app: AppHandle,
    state: State<'_, DesktopState>,
    theme: String,
    accent: String,
) -> Result<ThemePreferencePayload, String> {
    let norm_theme = match theme.trim().to_ascii_lowercase().as_str() {
        "light" => "light",
        "dark" => "dark",
        _ => "system",
    };
    let norm_accent = match accent.trim().to_ascii_lowercase().as_str() {
        "mono" => "mono",
        _ => "blue",
    };
    let prefs_store = Arc::clone(&state.preferences);
    let saved = tokio::task::spawn_blocking(move || {
        prefs_store
            .mutate_preferences(|prefs| {
                prefs.insert("ui_theme".to_owned(), Value::String(norm_theme.to_owned()));
                prefs.insert(
                    "ui_accent".to_owned(),
                    Value::String(norm_accent.to_owned()),
                );
            })
            .map_err(|err| err.to_string())?;
        Ok::<ThemePreferencePayload, String>(ThemePreferencePayload {
            theme: norm_theme.to_owned(),
            accent: norm_accent.to_owned(),
        })
    })
    .await
    .map_err(|err| format!("Theme preference save failed: {err}"))??;
    emit_to_transcribe_if_open(&app, TRANSCRIBE_CONTEXT_CHANGED_EVENT, &());
    Ok(saved)
}

#[tauri::command]
pub async fn save_ui_language(
    app: AppHandle,
    state: State<'_, DesktopState>,
    language: String,
    resolved: Option<String>,
) -> Result<UiLanguagePayload, String> {
    let norm_pref = normalize_ui_language_pref(&language);
    let resolved_lang = resolve_ui_language(norm_pref, resolved.as_deref());
    let resolved_str = resolved_lang.as_str();
    let prefs_store = Arc::clone(&state.preferences);
    let payload = tokio::task::spawn_blocking(move || {
        prefs_store
            .mutate_preferences(|prefs| {
                prefs.insert(
                    "ui_language".to_owned(),
                    Value::String(norm_pref.to_owned()),
                );
                prefs.insert(
                    "ui_language_resolved".to_owned(),
                    Value::String(resolved_str.to_owned()),
                );
            })
            .map_err(|err| err.to_string())?;
        Ok::<UiLanguagePayload, String>(UiLanguagePayload {
            language: norm_pref.to_owned(),
            resolved: resolved_str.to_owned(),
        })
    })
    .await
    .map_err(|err| format!("UI language save failed: {err}"))??;

    state
        .overlay
        .send(OverlayCommand::SetLanguage(resolved_lang));
    if let Some(tray) = app.try_state::<Arc<TrayController>>() {
        let tray = Arc::clone(tray.inner());
        let _ = app.run_on_main_thread(move || {
            tray.set_language(resolved_lang);
        });
    }
    if let Some(window) = app.get_webview_window(TRANSCRIBE_WINDOW_LABEL) {
        let title = match resolved_lang {
            UiLanguage::De => "PulseScribe — Audiodatei transkribieren",
            UiLanguage::En => "PulseScribe — Transcribe Audio File",
        };
        let _ = window.set_title(title);
    }
    emit_to_transcribe_if_open(&app, TRANSCRIBE_CONTEXT_CHANGED_EVENT, &());
    Ok(payload)
}

/// The settings window reports whether closing it would lose edits.
#[tauri::command]
pub fn set_unsaved_changes(state: State<'_, DesktopState>, unsaved: bool) {
    state.set_unsaved_changes(unsaved);
}

/// Close the settings window after the user confirmed it.
#[tauri::command]
pub fn close_main_window(app: AppHandle, state: State<'_, DesktopState>) -> Result<(), String> {
    state.set_unsaved_changes(false);
    match app.get_webview_window(MAIN_WINDOW_LABEL) {
        Some(window) => window.close().map_err(|err| err.to_string()),
        None => Ok(()),
    }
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

/// Active provider/model/theme/language snapshot consumed by the audio-file transcription popup.
#[derive(Debug, Clone, Serialize)]
pub struct FileTranscriptionContextPayload {
    pub mode: String,
    pub model: String,
    pub language: Option<String>,
    pub refine: bool,
    pub refine_model: Option<String>,
    pub ui_language: String,
    pub resolved_ui_language: String,
    pub theme: String,
    pub accent: String,
    pub supported_extensions: Vec<&'static str>,
}

/// Progress event emitted to the audio-file transcription popup while a job runs.
#[derive(Debug, Clone, Serialize)]
pub struct FileTranscriptionProgressPayload {
    pub job_id: u64,
    #[serde(flatten)]
    pub progress: FileTranscriptionProgress,
}

/// Result returned by [`transcribe_audio_file`].
#[derive(Debug, Clone, Serialize)]
pub struct FileTranscriptionResponse {
    pub text: String,
    pub provider: String,
    pub model: String,
    pub language: Option<String>,
    pub refined: bool,
    pub elapsed_secs: f64,
    pub file_name: String,
    pub cancelled: bool,
}

struct FileJobCleanupGuard<'a> {
    state: &'a DesktopState,
    job_id: u64,
}

impl Drop for FileJobCleanupGuard<'_> {
    fn drop(&mut self) {
        self.state.finish_file_transcription(self.job_id);
    }
}

pub fn format_file_transcription_error(err: &DaemonStatusError, lang: UiLanguage) -> String {
    if let Some(detail) = err
        .detail
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return match status_de::pro_error(Some(detail)) {
            Some((label, _)) if lang == UiLanguage::De => label.to_owned(),
            _ => detail.to_owned(),
        };
    }
    match (lang, err.code) {
        (UiLanguage::De, DaemonErrorCode::MissingApiKey) => {
            "API-Schlüssel fehlt — bitte in den Einstellungen hinterlegen.".to_owned()
        }
        (UiLanguage::En, DaemonErrorCode::MissingApiKey) => {
            "API key missing — please configure it in Settings.".to_owned()
        }
        (UiLanguage::De, DaemonErrorCode::Connection) => {
            "Transkriptionsdienst nicht erreichbar.".to_owned()
        }
        (UiLanguage::En, DaemonErrorCode::Connection) => {
            "Transcription service unreachable.".to_owned()
        }
        (UiLanguage::De, DaemonErrorCode::Timeout) => {
            "Zeitüberschreitung bei der Transkription.".to_owned()
        }
        (UiLanguage::En, DaemonErrorCode::Timeout) => "Transcription timed out.".to_owned(),
        (UiLanguage::De, DaemonErrorCode::InvalidProvider) => {
            "Ungültige Anbieter-Einstellung — bitte in den Einstellungen prüfen.".to_owned()
        }
        (UiLanguage::En, DaemonErrorCode::InvalidProvider) => {
            "Invalid provider setting — please check Settings.".to_owned()
        }
        (UiLanguage::De, DaemonErrorCode::MissingDependency) => {
            "Lokale Laufzeit oder Modell fehlt.".to_owned()
        }
        (UiLanguage::En, DaemonErrorCode::MissingDependency) => {
            "Local runtime or model is missing.".to_owned()
        }
        (UiLanguage::De, _) => "Audiodatei konnte nicht transkribiert werden.".to_owned(),
        (UiLanguage::En, _) => "Failed to transcribe audio file.".to_owned(),
    }
}

#[tauri::command]
pub fn get_file_transcription_context(
    state: State<'_, DesktopState>,
) -> FileTranscriptionContextPayload {
    let cfg = state.daemon.config();
    let (ui_language, resolved_lang) = load_ui_language_pref(&state.preferences);
    let theme_pref = get_theme_preference(state);
    FileTranscriptionContextPayload {
        mode: cfg.mode.as_str().to_owned(),
        model: effective_model_name(&cfg),
        language: cfg.language,
        refine: cfg.refine,
        refine_model: cfg.refine_model,
        ui_language: ui_language.to_owned(),
        resolved_ui_language: resolved_lang.as_str().to_owned(),
        theme: theme_pref.theme,
        accent: theme_pref.accent,
        supported_extensions: SUPPORTED_AUDIO_EXTENSIONS.to_vec(),
    }
}

#[tauri::command]
pub async fn pick_audio_file(
    app: AppHandle,
    state: State<'_, DesktopState>,
) -> Result<Option<String>, String> {
    let (_, lang) = load_ui_language_pref(&state.preferences);
    let (title, filter_name) = match lang {
        UiLanguage::De => ("Audiodatei auswählen", "Audiodateien"),
        UiLanguage::En => ("Select Audio File", "Audio Files"),
    };

    let (tx, rx) = tokio::sync::oneshot::channel();
    let mut builder = app
        .dialog()
        .file()
        .set_title(title)
        .add_filter(filter_name, SUPPORTED_AUDIO_EXTENSIONS);
    if let Some(window) = app.get_webview_window(TRANSCRIBE_WINDOW_LABEL) {
        builder = builder.set_parent(&window);
    }
    builder.pick_file(move |picked| {
        let _ = tx.send(picked);
    });

    match rx.await {
        Ok(Some(file_path)) => file_path
            .into_path()
            .map(|p| Some(p.to_string_lossy().into_owned()))
            .map_err(|err| format!("Unsupported file path: {err}")),
        Ok(None) | Err(_) => Ok(None),
    }
}

/// Path of a file opened from Finder that no window has picked up yet.
#[tauri::command]
pub fn take_opened_audio_file(state: State<'_, DesktopState>) -> Option<String> {
    state
        .take_opened_audio_file()
        .map(|path| path.to_string_lossy().into_owned())
}

#[tauri::command]
pub async fn transcribe_audio_file(
    app: AppHandle,
    state: State<'_, DesktopState>,
    path: String,
) -> Result<FileTranscriptionResponse, String> {
    let (_, lang) = load_ui_language_pref(&state.preferences);
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return Err(match lang {
            UiLanguage::De => "Bitte zuerst eine Audiodatei auswählen.".to_owned(),
            UiLanguage::En => "Please select an audio file first.".to_owned(),
        });
    }
    let audio_path = PathBuf::from(trimmed);
    let file_name = audio_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("audio")
        .to_owned();

    let (job_id, cancel_rx) = state.begin_file_transcription();
    let _cleanup = FileJobCleanupGuard {
        state: state.inner(),
        job_id,
    };

    let cfg = state.daemon.config();
    let progress_app = app.clone();
    let outcome = state
        .backend
        .transcribe_audio_file(&audio_path, &cfg, cancel_rx, move |progress| {
            emit_to_transcribe_if_open(
                &progress_app,
                FILE_TRANSCRIPTION_PROGRESS_EVENT,
                &FileTranscriptionProgressPayload { job_id, progress },
            );
        })
        .await;

    match outcome {
        Ok(result) => {
            let trimmed_text = result.text.trim();
            if !trimmed_text.is_empty() {
                state.daemon.record_last_transcript(result.text.clone());
                state.update_status(|s| s.last_transcript = Some(result.text.clone()));
                let history = Arc::clone(&state.history);
                let text = result.text.clone();
                let mode = result.provider.clone();
                let language = result.language.clone();
                let refined = result.refined;
                let source_label = format!("Audio: {file_name}");
                let _ = tokio::task::spawn_blocking(move || {
                    let _ = history.save_transcript(
                        &text,
                        Some(&mode),
                        language.as_deref(),
                        refined,
                        Some(&source_label),
                    );
                })
                .await;
            }

            Ok(FileTranscriptionResponse {
                text: result.text,
                provider: result.provider,
                model: result.model,
                language: result.language,
                refined: result.refined,
                elapsed_secs: result.elapsed_secs,
                file_name,
                cancelled: false,
            })
        }
        Err(FileTranscriptionError::Cancelled) => Ok(FileTranscriptionResponse {
            text: String::new(),
            provider: cfg.mode.as_str().to_owned(),
            model: effective_model_name(&cfg),
            language: cfg.language,
            refined: false,
            elapsed_secs: 0.0,
            file_name,
            cancelled: true,
        }),
        Err(FileTranscriptionError::Failed(err)) => {
            Err(format_file_transcription_error(&err, lang))
        }
    }
}

#[tauri::command]
pub fn cancel_file_transcription(state: State<'_, DesktopState>) -> bool {
    state.cancel_file_transcription()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_dir(tag: &str) -> std::path::PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "pulsescribe-desktop-{tag}-{}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn settings_payload_masks_api_keys_and_ignores_unset_templates() {
        let dir = temp_dir("settings");
        let store = PreferencesStore::new(&dir);
        store
            .update_env_settings(&[
                (
                    "DEEPGRAM_API_KEY".to_owned(),
                    Some("dg_live_secret_12345678".to_owned()),
                ),
                (
                    "OPENAI_API_KEY".to_owned(),
                    Some("${UNSET_VAR_PLACEHOLDER}".to_owned()),
                ),
                ("PULSESCRIBE_MODE".to_owned(), Some("local".to_owned())),
            ])
            .unwrap();

        let cfg = DaemonConfig::from_env_map(&BTreeMap::from([
            ("PULSESCRIBE_MODE".to_owned(), "local".to_owned()),
            (
                "DEEPGRAM_API_KEY".to_owned(),
                "dg_live_secret_12345678".to_owned(),
            ),
        ]));
        let payload = build_settings_payload(&store, &cfg);
        assert_eq!(payload.mode, "local");
        assert_eq!(
            payload.api_keys_configured.get("DEEPGRAM_API_KEY"),
            Some(&true)
        );
        assert_eq!(
            payload.api_keys_configured.get("OPENAI_API_KEY"),
            Some(&false)
        );
        assert_eq!(
            payload
                .api_keys_masked
                .get("DEEPGRAM_API_KEY")
                .map(String::as_str),
            Some("dg_…5678")
        );
        assert!(!payload
            .api_keys_masked
            .values()
            .any(|v| v.contains("secret")));

        let mut bad_patch = SaveSettingsInput::default();
        bad_patch
            .api_keys
            .insert("PATH".to_owned(), Some("/evil".to_owned()));
        assert!(build_env_updates(&bad_patch).is_err());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn diagnostics_redaction_strips_url_credentials_and_log_tokens() {
        assert_eq!(
            redact_url_for_diagnostics(
                "https://user:pass@proxy.example.com/v1?api_key=secret#frag"
            ),
            "https://REDACTED@proxy.example.com/v1?[REDACTED]"
        );
        assert_eq!(redact_url_for_diagnostics(""), "");
        assert_eq!(
            redact_log_text(
                "INFO ok\nWARN Authorization: Bearer sk-123456\nDEBUG key=AIzaSyTestGeminiKey123\nDEBUG X-Goog-Api-Key: secret-val\nINFO done"
            ),
            "INFO ok\n[REDACTED_LOG_LINE]\n[REDACTED_LOG_LINE]\n[REDACTED_LOG_LINE]\nINFO done"
        );
    }

    #[test]
    fn hotkey_validation_detects_windows_conflicts_and_uses_macos_probe() {
        let conflict = validate_hotkey_for_platform(
            PlatformKind::Windows,
            HotkeyKind::Toggle,
            "ctrl+win+r",
            "ctrl+alt+r",
            "ctrl+win",
            false,
            true,
            |_| true,
        );
        assert_eq!(conflict.level, HotkeyValidationLevel::Error);

        let ok = validate_hotkey_for_platform(
            PlatformKind::Windows,
            HotkeyKind::Toggle,
            "ctrl+shift+space",
            "ctrl+alt+r",
            "ctrl+win",
            false,
            true,
            |_| true,
        );
        assert_eq!(ok.level, HotkeyValidationLevel::Ok);
        assert_eq!(ok.normalized, "ctrl+shift+space");

        let mac_reserved = validate_hotkey_for_platform(
            PlatformKind::MacOs,
            HotkeyKind::Toggle,
            "cmd+space",
            "f19",
            "fn",
            false,
            false,
            |_| false,
        );
        assert_eq!(mac_reserved.level, HotkeyValidationLevel::Error);

        // Multi-slot peer validation catches conflicts against primary or secondary shortcuts.
        let peers = vec!["f19".to_owned(), "fn".to_owned(), "f18".to_owned()];
        let sec_dup = validate_hotkey_for_platform_with_peers(
            PlatformKind::MacOs,
            HotkeyKind::Toggle,
            "f19",
            "",
            "",
            true,
            Some(&peers),
            true,
            |_| true,
        );
        assert_eq!(sec_dup.level, HotkeyValidationLevel::Error);

        let sec_ok = validate_hotkey_for_platform_with_peers(
            PlatformKind::MacOs,
            HotkeyKind::Toggle,
            "f17",
            "",
            "",
            true,
            Some(&peers),
            true,
            |_| true,
        );
        assert_eq!(sec_ok.level, HotkeyValidationLevel::Ok);

        let win_sec_overlap = validate_hotkey_for_platform_with_peers(
            PlatformKind::Windows,
            HotkeyKind::Hold,
            "ctrl+win+a",
            "",
            "",
            true,
            Some(&["ctrl+win".to_owned()]),
            true,
            |_| true,
        );
        assert_eq!(win_sec_overlap.level, HotkeyValidationLevel::Error);
    }

    #[test]
    fn release_url_validation_allows_only_official_github_repo_https_urls() {
        assert!(validate_release_url(
            "https://github.com/KLIEBHAN/pulsescribe/releases/tag/v2.0.0"
        )
        .is_ok());
        assert!(validate_release_url("https://github.com/kliebhan/pulsescribe/releases").is_ok());
        assert!(validate_release_url("http://github.com/KLIEBHAN/pulsescribe/releases").is_err());
        assert!(
            validate_release_url("https://github.com/KLIEBHAN/pulsescribe-evil/releases").is_err()
        );
        assert!(validate_release_url("https://evil.example/KLIEBHAN/pulsescribe").is_err());
        assert!(
            validate_release_url("https://user@github.com/KLIEBHAN/pulsescribe/releases").is_err()
        );
        assert!(validate_release_url("file:///Applications/Calculator.app").is_err());
    }

    #[test]
    fn resolve_openai_compatible_api_key_honors_override_clear_and_saved_env() {
        let cfg = DaemonConfig::default()
            .with_provider_env("OPENAI_COMPATIBLE_API_KEY", "saved-secret")
            .with_provider_env("PULSESCRIBE_REFINE_API_KEY", "refine-secret");
        assert_eq!(
            resolve_openai_compatible_api_key(&cfg, REFINE_API_KEY_ENV_VAR, None, false).as_deref(),
            Some("refine-secret")
        );
        let resolve_openai_compatible_api_key = |cfg: &DaemonConfig, key, clear| {
            resolve_openai_compatible_api_key(cfg, OPENAI_COMPATIBLE_API_KEY_ENV_VAR, key, clear)
        };

        assert_eq!(
            resolve_openai_compatible_api_key(&cfg, None, false).as_deref(),
            Some("saved-secret")
        );
        assert_eq!(
            resolve_openai_compatible_api_key(&cfg, Some("  draft-key "), false).as_deref(),
            Some("draft-key")
        );
        assert_eq!(
            resolve_openai_compatible_api_key(&cfg, Some("  draft-key "), true).as_deref(),
            Some("draft-key")
        );
        assert_eq!(resolve_openai_compatible_api_key(&cfg, None, true), None);
        assert_eq!(
            resolve_openai_compatible_api_key(&cfg, Some("   "), false).as_deref(),
            Some("saved-secret")
        );
    }

    #[test]
    fn build_env_updates_validates_and_normalizes_local_preview_mode() {
        let ok_patch = SaveSettingsInput {
            local_preview: Some("streaming".to_owned()),
            ..SaveSettingsInput::default()
        };
        let updates = build_env_updates(&ok_patch).unwrap();
        assert_eq!(
            updates,
            vec![(
                "PULSESCRIBE_LOCAL_PREVIEW".to_owned(),
                Some("streaming".to_owned())
            )]
        );

        let active_patch = SaveSettingsInput {
            local_preview: Some("on".to_owned()),
            ..SaveSettingsInput::default()
        };
        assert_eq!(
            build_env_updates(&active_patch).unwrap(),
            vec![(
                "PULSESCRIBE_LOCAL_PREVIEW".to_owned(),
                Some("true".to_owned())
            )]
        );

        let bad_patch = SaveSettingsInput {
            local_preview: Some("invalid-mode".to_owned()),
            ..SaveSettingsInput::default()
        };
        assert!(build_env_updates(&bad_patch).is_err());

        let audio_clip_patch = SaveSettingsInput {
            recording_mode: Some("audio_clipboard".to_owned()),
            audio_auto_paste: Some(true),
            audio_refine: Some(true),
            refine_base_url: Some(" http://localhost:8317/v1 ".to_owned()),
            refine_reasoning_effort: Some("low".to_owned()),
            secondary_toggle_hotkey: Some(" F18 ".to_owned()),
            secondary_hold_hotkey: Some("".to_owned()),
            ..SaveSettingsInput::default()
        };
        assert_eq!(
            build_env_updates(&audio_clip_patch).unwrap(),
            vec![
                (
                    "PULSESCRIBE_RECORDING_MODE".to_owned(),
                    Some("audio_clipboard".to_owned())
                ),
                (
                    "PULSESCRIBE_REFINE_BASE_URL".to_owned(),
                    Some("http://localhost:8317/v1".to_owned())
                ),
                (
                    "PULSESCRIBE_REFINE_REASONING_EFFORT".to_owned(),
                    Some("low".to_owned())
                ),
                (
                    "PULSESCRIBE_AUDIO_REFINE".to_owned(),
                    Some("true".to_owned())
                ),
                (
                    "PULSESCRIBE_AUDIO_AUTO_PASTE".to_owned(),
                    Some("true".to_owned())
                ),
                (
                    "PULSESCRIBE_SECONDARY_TOGGLE_HOTKEY".to_owned(),
                    Some("f18".to_owned())
                ),
                ("PULSESCRIBE_SECONDARY_HOLD_HOTKEY".to_owned(), None),
            ]
        );

        let bad_recording_mode = SaveSettingsInput {
            recording_mode: Some("bogus".to_owned()),
            ..SaveSettingsInput::default()
        };
        assert!(build_env_updates(&bad_recording_mode).is_err());
    }

    #[test]
    fn format_file_transcription_error_prefers_detail_and_localizes_fallbacks() {
        let with_detail = DaemonStatusError::new(
            DaemonErrorCode::Connection,
            Some("openai API returned HTTP 413".to_owned()),
        );
        assert_eq!(
            format_file_transcription_error(&with_detail, UiLanguage::De),
            "openai API returned HTTP 413"
        );

        let pro_license = DaemonStatusError::new(
            DaemonErrorCode::Unknown,
            Some(pulsescribe_core::daemon_status_feedback::PRO_LICENSE_INVALID.to_owned()),
        );
        assert_eq!(
            format_file_transcription_error(&pro_license, UiLanguage::De),
            "PulseScribe-Pro-Lizenz ungültig oder Abo beendet"
        );
        assert_eq!(
            format_file_transcription_error(&pro_license, UiLanguage::En),
            "PulseScribe Pro license key invalid or subscription ended"
        );
    }

    #[test]
    fn localized_app_status_uses_rust_german_and_english_copy() {
        let (en_label, en_hint) = localized_app_status(
            AppState::Loading,
            Some("Warming up local model"),
            None,
            UiLanguage::En,
        );
        assert_eq!(en_label, "Warming up local model");
        assert!(en_hint.contains("warming up"));

        let (de_label, de_hint) = localized_app_status(
            AppState::Loading,
            Some("Warming up local model"),
            None,
            UiLanguage::De,
        );
        assert_eq!(de_label, "Lokales Modell wird vorbereitet");
        assert_eq!(
            de_hint,
            "Lokales Diktat wird nach Modell- oder Einstellungswechsel vorbereitet."
        );

        let (err_label, err_hint) = localized_app_status(
            AppState::Error,
            Some("DEEPGRAM_API_KEY not configured"),
            None,
            UiLanguage::De,
        );
        assert_eq!(err_label, "API-Schlüssel fehlt");
        assert_eq!(
            err_hint,
            "API-Schlüssel in den Einstellungen hinterlegen und erneut versuchen."
        );
    }
}
