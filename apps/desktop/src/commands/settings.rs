use std::collections::BTreeMap;
use std::sync::Arc;

use pulsescribe_core::env::{keys as env_keys, parse_bool};
use pulsescribe_core::onboarding::{OnboardingChoice, OnboardingStep};
use pulsescribe_core::{
    normalize_ui_language_pref, resolve_ui_language, AppState, PreferencesStore, UiLanguage,
};
use pulsescribe_daemon::{DaemonConfig, LocalPreviewMode, RecordingMode};
use pulsescribe_local_asr::{resolve_model_spec, DEFAULT_LOCAL_MODEL_ID};
use pulsescribe_overlay::OverlayCommand;
use pulsescribe_providers::{list_server_models, DEFAULT_LIST_MODELS_TIMEOUT};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tauri::{AppHandle, Manager, State};

use crate::state::DesktopState;
use crate::tray::TrayController;
use crate::window::{
    emit_to_transcribe_if_open, MAIN_WINDOW_LABEL, TRANSCRIBE_CONTEXT_CHANGED_EVENT,
    TRANSCRIBE_WINDOW_LABEL,
};

use super::mask_secret;

/// Top-level app status payload returned on window load.
#[derive(Debug, Clone, Serialize)]
pub struct AppStatePayload {
    pub version: String,
    pub platform: String,
    pub paste_shortcut: String,
    pub config_dir: String,
    pub daemon_state: AppState,
    pub status_label: String,
    pub status_hint: String,
    pub last_test_transcript: Option<String>,
    pub last_test_error: Option<String>,
    pub onboarding_step: OnboardingStep,
    pub onboarding_choice: Option<OnboardingChoice>,
    pub initial_route: String,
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
#[derive(Debug, Clone, Serialize)]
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
    pub openai_compatible_base_url: String,
    pub openai_compatible_model: String,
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
    pub openai_compatible_base_url: Option<String>,
    pub openai_compatible_model: Option<String>,
    /// Map of API key env name -> `Some("new-key")` to save, `Some("")` or `None` to remove.
    #[serde(default)]
    pub api_keys: BTreeMap<String, Option<String>>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ThemePreferencePayload {
    pub theme: String,
    pub accent: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct UiLanguagePayload {
    pub language: String,
    pub resolved: String,
}

/// Build [`SettingsPayload`] from the resolved [`DaemonConfig`] (which already applies dotenv
/// `${VAR}` expansion and `process_env` fallbacks) plus non-secret `.env` model preferences.
pub fn build_settings_payload(store: &PreferencesStore, cfg: &DaemonConfig) -> SettingsPayload {
    let env = store.read_env_file();
    let mut api_keys_configured = BTreeMap::new();
    let mut api_keys_masked = BTreeMap::new();
    for &key in env_keys::API_KEY_NAMES {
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
        parse_bool(cfg.provider_env.get(env_keys::PULSESCRIBE_VOICE_COMMANDS)).unwrap_or(true);

    SettingsPayload {
        recording_mode: cfg.recording_mode.as_str().to_owned(),
        mode: cfg.mode.as_str().to_owned(),
        model: env
            .get(env_keys::PULSESCRIBE_MODEL)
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
            .get(env_keys::PULSESCRIBE_LOCAL_MODEL)
            .map(|v| v.trim())
            .filter(|v| !v.is_empty())
            .or_else(|| {
                (cfg.mode == pulsescribe_daemon::DaemonMode::Local)
                    .then_some(cfg.model.as_deref())
                    .flatten()
            })
            // The UI knows catalog IDs, `.env` also accepts aliases and paths of model files.
            .map(|v| resolve_model_spec(Some(v)).map_or(v, |spec| spec.id))
            .unwrap_or(DEFAULT_LOCAL_MODEL_ID)
            .to_owned(),
        language: cfg.language.clone().unwrap_or_else(|| "auto".to_owned()),
        refine: cfg.refine,
        refine_provider: cfg.refine_provider.clone().unwrap_or_default(),
        refine_model: cfg.refine_model.clone().unwrap_or_default(),
        refine_base_url: cfg
            .provider_env
            .get(env_keys::PULSESCRIBE_REFINE_BASE_URL)
            .unwrap_or_default()
            .to_owned(),
        refine_reasoning_effort: cfg
            .provider_env
            .get(env_keys::PULSESCRIBE_REFINE_REASONING_EFFORT)
            .unwrap_or_default()
            .to_owned(),
        audio_refine: cfg.audio_refine,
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
        openai_compatible_base_url: cfg
            .provider_env
            .get(env_keys::OPENAI_COMPATIBLE_BASE_URL)
            .unwrap_or_default()
            .to_owned(),
        openai_compatible_model: cfg
            .provider_env
            .get(env_keys::OPENAI_COMPATIBLE_MODEL)
            .unwrap_or_default()
            .to_owned(),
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
            env_keys::PULSESCRIBE_RECORDING_MODE.to_owned(),
            Some(normalized.as_str().to_owned()),
        ));
    }
    if let Some(ref mode) = patch.mode {
        push_opt(&mut updates, env_keys::PULSESCRIBE_MODE, mode);
    }
    if let Some(ref model) = patch.model {
        push_opt(&mut updates, env_keys::PULSESCRIBE_MODEL, model);
    }
    if let Some(ref local_model) = patch.local_model {
        push_opt(&mut updates, env_keys::PULSESCRIBE_LOCAL_MODEL, local_model);
    }
    if let Some(ref language) = patch.language {
        let trimmed = language.trim();
        if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("auto") {
            updates.push((env_keys::PULSESCRIBE_LANGUAGE.to_owned(), None));
        } else {
            updates.push((
                env_keys::PULSESCRIBE_LANGUAGE.to_owned(),
                Some(trimmed.to_owned()),
            ));
        }
    }
    if let Some(val) = patch.refine {
        push_bool(&mut updates, env_keys::PULSESCRIBE_REFINE, val);
    }
    if let Some(ref val) = patch.refine_provider {
        push_opt(&mut updates, env_keys::PULSESCRIBE_REFINE_PROVIDER, val);
    }
    if let Some(ref val) = patch.refine_model {
        push_opt(&mut updates, env_keys::PULSESCRIBE_REFINE_MODEL, val);
    }
    if let Some(ref val) = patch.refine_base_url {
        push_opt(&mut updates, env_keys::PULSESCRIBE_REFINE_BASE_URL, val);
    }
    if let Some(ref val) = patch.refine_reasoning_effort {
        push_opt(
            &mut updates,
            env_keys::PULSESCRIBE_REFINE_REASONING_EFFORT,
            val,
        );
    }
    if let Some(val) = patch.audio_refine {
        push_bool(&mut updates, env_keys::PULSESCRIBE_AUDIO_REFINE, val);
    }
    if let Some(val) = patch.voice_commands {
        push_bool(&mut updates, env_keys::PULSESCRIBE_VOICE_COMMANDS, val);
    }
    if let Some(val) = patch.streaming {
        push_bool(&mut updates, env_keys::PULSESCRIBE_STREAMING, val);
    }
    if let Some(ref val) = patch.local_preview {
        let normalized = LocalPreviewMode::parse(val)
            .ok_or_else(|| format!("Unsupported local_preview setting: {val}"))?;
        updates.push((
            env_keys::PULSESCRIBE_LOCAL_PREVIEW.to_owned(),
            Some(normalized.as_env_str().to_owned()),
        ));
    }
    if let Some(val) = patch.deepgram_warm_websocket {
        push_bool(
            &mut updates,
            env_keys::PULSESCRIBE_DEEPGRAM_WARM_WEBSOCKET,
            val,
        );
    }
    if let Some(val) = patch.overlay_enabled {
        push_bool(&mut updates, env_keys::PULSESCRIBE_OVERLAY, val);
    }
    if let Some(val) = patch.sound_enabled {
        push_bool(&mut updates, env_keys::PULSESCRIBE_SOUND, val);
    }
    if let Some(val) = patch.auto_paste {
        push_bool(&mut updates, env_keys::PULSESCRIBE_AUTO_PASTE, val);
    }
    if let Some(val) = patch.audio_auto_paste {
        push_bool(&mut updates, env_keys::PULSESCRIBE_AUDIO_AUTO_PASTE, val);
    }
    if let Some(val) = patch.show_rtf {
        push_bool(&mut updates, env_keys::PULSESCRIBE_SHOW_RTF, val);
    }
    if let Some(ref val) = patch.input_device {
        push_opt(&mut updates, env_keys::PULSESCRIBE_INPUT_DEVICE, val);
    }
    if let Some(ref val) = patch.toggle_hotkey {
        let trimmed = val.trim().to_ascii_lowercase();
        updates.push((
            env_keys::PULSESCRIBE_TOGGLE_HOTKEY.to_owned(),
            Some(trimmed),
        ));
        updates.push((env_keys::PULSESCRIBE_HOTKEY.to_owned(), None));
        updates.push((env_keys::PULSESCRIBE_HOTKEY_MODE.to_owned(), None));
    }
    if let Some(ref val) = patch.hold_hotkey {
        let trimmed = val.trim().to_ascii_lowercase();
        updates.push((env_keys::PULSESCRIBE_HOLD_HOTKEY.to_owned(), Some(trimmed)));
        updates.push((env_keys::PULSESCRIBE_HOTKEY.to_owned(), None));
        updates.push((env_keys::PULSESCRIBE_HOTKEY_MODE.to_owned(), None));
    }
    if let Some(ref val) = patch.secondary_toggle_hotkey {
        let trimmed = val.trim().to_ascii_lowercase();
        updates.push((
            env_keys::PULSESCRIBE_SECONDARY_TOGGLE_HOTKEY.to_owned(),
            (!trimmed.is_empty()).then_some(trimmed),
        ));
    }
    if let Some(ref val) = patch.secondary_hold_hotkey {
        let trimmed = val.trim().to_ascii_lowercase();
        updates.push((
            env_keys::PULSESCRIBE_SECONDARY_HOLD_HOTKEY.to_owned(),
            (!trimmed.is_empty()).then_some(trimmed),
        ));
    }
    if let Some(ref val) = patch.openai_compatible_base_url {
        push_opt(&mut updates, env_keys::OPENAI_COMPATIBLE_BASE_URL, val);
    }
    if let Some(ref val) = patch.openai_compatible_model {
        push_opt(&mut updates, env_keys::OPENAI_COMPATIBLE_MODEL, val);
    }

    for (key, maybe_val) in &patch.api_keys {
        if !env_keys::API_KEY_NAMES.contains(&key.as_str()) {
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
    tokio::task::spawn_blocking(move || {
        prefs
            .update_env_settings(&updates)
            .map_err(|err| format!("Failed to save settings: {err}"))
    })
    .await
    .map_err(|err| format!("Settings save task failed: {err}"))??;

    let daemon = state.daemon.clone();
    let reloaded = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        daemon.reload_config_and_wait(),
    )
    .await
    .ok()
    .flatten();

    let prefs = Arc::clone(&state.preferences);
    tokio::task::spawn_blocking(move || {
        let fresh_cfg = reloaded.unwrap_or_else(|| DaemonConfig::from_store_reload(&prefs));
        build_settings_payload(&prefs, &fresh_cfg)
    })
    .await
    .map_err(|err| format!("Settings payload task failed: {err}"))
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
        env_keys::PULSESCRIBE_REFINE_API_KEY
    } else {
        env_keys::OPENAI_COMPATIBLE_API_KEY
    };
    let api_key = resolve_openai_compatible_api_key(
        &cfg,
        saved_key_env_var,
        api_key_override.as_deref(),
        clear_saved_api_key.unwrap_or(false),
    );
    list_server_models(
        &state.models_http_client,
        trimmed_url,
        api_key.as_deref(),
        DEFAULT_LIST_MODELS_TIMEOUT,
    )
    .await
    .map_err(|err| err.to_string())
}

#[tauri::command]
pub async fn set_onboarding_state(
    state: State<'_, DesktopState>,
    step: Option<String>,
    choice: Option<String>,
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
        if parsed_step.is_none() && parsed_choice.is_none() {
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
