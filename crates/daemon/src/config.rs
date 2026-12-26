//! Daemon configuration snapshot, `.env` parsing, and hot-reload tracking.
//!
//! Keeps all configuration pure and reloadable without global mutable state.

use std::collections::BTreeMap;
use std::fmt;
use std::path::PathBuf;
use std::time::Duration;

use pulsescribe_core::env::{current_process_env, keys, parse_bool, resolve_environment};
use pulsescribe_core::hotkey::{macos_hotkeys_conflict, windows_hotkeys_conflict};
use pulsescribe_core::overlay_feedback::ERROR_FEEDBACK_SECONDS;
use pulsescribe_core::paths::{build_file_signature, AppPaths, FileSignature};
use pulsescribe_core::preferences::PreferencesStore;
use pulsescribe_core::{DaemonErrorCode, DaemonStatusError};
use pulsescribe_platform::{HotkeyBinding, PlatformKind};

/// Default macOS hold-to-record hotkey when no hotkey env vars are configured.
pub const DEFAULT_MACOS_HOLD_HOTKEY: &str = "fn";

/// Default Windows toggle hotkey when no hotkey env vars are configured.
pub const DEFAULT_WINDOWS_TOGGLE_HOTKEY: &str = "ctrl+alt+r";

/// Default Windows hold-to-record hotkey when no hotkey env vars are configured.
pub const DEFAULT_WINDOWS_HOLD_HOTKEY: &str = "ctrl+win";

/// Default hold duration before `Done` resets back to `Idle` (`_DONE_DISPLAY_HOLD_SEC`).
pub const DEFAULT_DONE_DISPLAY_HOLD: Duration = Duration::from_millis(600);

/// Default hold duration before `NoSpeech` resets back to `Idle`.
pub const DEFAULT_NO_SPEECH_RESET_DELAY: Duration = Duration::from_millis(1_200);

/// Default watchdog timeout for stuck `Transcribing` / `Refining` states.
pub const DEFAULT_TRANSCRIBING_TIMEOUT: Duration = Duration::from_secs(45);

const MIN_TRANSCRIBING_TIMEOUT_SECS: f64 = 5.0;
const MAX_TRANSCRIBING_TIMEOUT_SECS: f64 = 300.0;

/// Environment keys retained inside [`DaemonConfig::provider_env`] for hot-reloadable provider
/// credentials, endpoint overrides, refinement routing, and Deepgram stream timeouts without
/// mutating process-global environment variables.
const PROVIDER_ENV_KEYS: &[&str] = &[
    keys::OPENAI_API_KEY,
    keys::GROQ_API_KEY,
    keys::DEEPGRAM_API_KEY,
    keys::OPENAI_COMPATIBLE_BASE_URL,
    keys::OPENAI_COMPATIBLE_API_KEY,
    keys::OPENAI_COMPATIBLE_MODEL,
    keys::OPENROUTER_API_KEY,
    keys::OPENROUTER_PROVIDER_ORDER,
    keys::OPENROUTER_ALLOW_FALLBACKS,
    keys::GEMINI_API_KEY,
    keys::PULSESCRIBE_REFINE_BASE_URL,
    keys::PULSESCRIBE_REFINE_API_KEY,
    keys::PULSESCRIBE_REFINE_REASONING_EFFORT,
    keys::PULSESCRIBE_APP_CONTEXTS,
    keys::PULSESCRIBE_VOICE_COMMANDS,
    keys::PULSESCRIBE_DEEPGRAM_CLOSE_TIMEOUT,
    keys::PULSESCRIBE_DEEPGRAM_TAIL_PADDING_SECONDS,
    keys::PULSESCRIBE_DEEPGRAM_EMPTY_FINALIZE_GRACE_SECONDS,
    keys::PULSESCRIBE_DEEPGRAM_KEEPALIVE_INTERVAL_SECONDS,
    keys::PULSESCRIBE_DEEPGRAM_FINALIZE_SEND_TIMEOUT,
    keys::PULSESCRIBE_DEEPGRAM_CLOSE_STREAM_SEND_TIMEOUT,
    keys::PULSESCRIBE_DEEPGRAM_KEEPALIVE_SEND_TIMEOUT,
];

/// Secret-safe environment subset carried inside [`DaemonConfig`].
///
/// Always prints `[REDACTED]` in [`fmt::Debug`] so logging or panicking with a `DaemonConfig`
/// never exposes API keys.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct RedactedEnv {
    values: BTreeMap<String, String>,
}

impl RedactedEnv {
    pub fn from_env_map(env: &BTreeMap<String, String>) -> Self {
        let mut values = BTreeMap::new();
        for &key in PROVIDER_ENV_KEYS {
            if let Some(val) = get_trimmed(env, key) {
                values.insert(key.to_owned(), val);
            }
        }
        Self { values }
    }

    pub fn get(&self, key: &str) -> Option<&str> {
        self.values.get(key).map(String::as_str)
    }

    pub fn insert(&mut self, key: impl Into<String>, value: impl Into<String>) {
        let trimmed = value.into().trim().to_owned();
        if trimmed.is_empty() {
            self.values.remove(&key.into());
        } else {
            self.values.insert(key.into(), trimmed);
        }
    }
}

impl fmt::Debug for RedactedEnv {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "RedactedEnv([REDACTED; {} keys])", self.values.len())
    }
}

/// Supported transcription execution modes for the dictation daemon.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum DaemonMode {
    #[default]
    Deepgram,
    OpenAi,
    Groq,
    OpenAiCompatible,
    Local,
}

impl DaemonMode {
    /// Parse a `PULSESCRIBE_MODE` value (`deepgram`, `openai`/`api`, `groq`,
    /// `openai_compatible`, `local`). Returns `None` for unrecognized names.
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "deepgram" => Some(Self::Deepgram),
            "openai" | "api" => Some(Self::OpenAi),
            "groq" => Some(Self::Groq),
            "openai_compatible" => Some(Self::OpenAiCompatible),
            "local" => Some(Self::Local),
            _ => None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Deepgram => "deepgram",
            Self::OpenAi => "openai",
            Self::Groq => "groq",
            Self::OpenAiCompatible => "openai_compatible",
            Self::Local => "local",
        }
    }

    /// Returns `true` when this mode supports live WebSocket streaming (currently Deepgram).
    pub const fn supports_live_streaming(self) -> bool {
        matches!(self, Self::Deepgram)
    }
}

/// Output behavior after a microphone recording stops (`PULSESCRIBE_RECORDING_MODE`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum RecordingMode {
    /// Transcribe speech (with optional LLM refinement) and paste/copy the text (default).
    #[default]
    Transcribe,
    /// Skip transcription completely and copy the recorded WAV file to the system clipboard.
    AudioClipboard,
}

impl RecordingMode {
    /// Parse a `PULSESCRIBE_RECORDING_MODE` value (`transcribe`, `audio_clipboard`).
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "transcribe" | "transcription" | "text" => Some(Self::Transcribe),
            "audio_clipboard" | "audio-clipboard" | "audio" | "clipboard_audio" => {
                Some(Self::AudioClipboard)
            }
            _ => None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Transcribe => "transcribe",
            Self::AudioClipboard => "audio_clipboard",
        }
    }

    pub const fn is_audio_clipboard(self) -> bool {
        matches!(self, Self::AudioClipboard)
    }

    /// Return the other recording mode triggered by secondary hotkeys.
    pub const fn alternate(self) -> Self {
        match self {
            Self::Transcribe => Self::AudioClipboard,
            Self::AudioClipboard => Self::Transcribe,
        }
    }
}

/// Live-preview strategy during local offline dictation (`PULSESCRIBE_LOCAL_PREVIEW`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LocalPreviewMode {
    /// Periodically transcribe the running recording with the active local model (no second
    /// model loaded in RAM).
    #[default]
    ActiveModel,
    /// Use the dedicated Nemotron streaming preview model (`nemotron-streaming`).
    Streaming,
    /// Disable live preview text while recording locally.
    Off,
}

impl LocalPreviewMode {
    /// Parse `PULSESCRIBE_LOCAL_PREVIEW` (`true`/`on`, `streaming`/`nemotron`, `false`/`off`).
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "true" | "on" | "1" | "yes" | "active" | "model" => Some(Self::ActiveModel),
            "streaming" | "nemotron" => Some(Self::Streaming),
            "false" | "off" | "0" | "no" => Some(Self::Off),
            _ => None,
        }
    }

    /// Canonical `.env` representation (`true`, `streaming`, `false`).
    pub const fn as_env_str(self) -> &'static str {
        match self {
            Self::ActiveModel => "true",
            Self::Streaming => "streaming",
            Self::Off => "false",
        }
    }
}

/// Configurable lifecycle durations used by the daemon state machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DaemonTimings {
    pub done_display_hold: Duration,
    pub no_speech_reset_delay: Duration,
    pub error_reset_delay: Duration,
    pub transcribing_timeout: Duration,
}

impl Default for DaemonTimings {
    fn default() -> Self {
        Self {
            done_display_hold: DEFAULT_DONE_DISPLAY_HOLD,
            no_speech_reset_delay: DEFAULT_NO_SPEECH_RESET_DELAY,
            error_reset_delay: Duration::from_secs_f64(ERROR_FEEDBACK_SECONDS),
            transcribing_timeout: DEFAULT_TRANSCRIBING_TIMEOUT,
        }
    }
}

/// Immutable configuration snapshot consumed by the daemon state machine and runtime.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DaemonConfig {
    pub recording_mode: RecordingMode,
    pub mode: DaemonMode,
    /// Preserves an unrecognized `PULSESCRIBE_MODE` value so the daemon can still start and
    /// surface `DaemonErrorCode::InvalidProvider` cleanly instead of silently rewriting it.
    pub invalid_mode: Option<String>,
    pub model: Option<String>,
    pub language: Option<String>,
    pub refine: bool,
    pub refine_provider: Option<String>,
    pub refine_model: Option<String>,
    pub context: Option<String>,
    pub streaming: bool,
    pub local_preview: LocalPreviewMode,
    pub deepgram_warm_websocket: bool,
    pub overlay_enabled: bool,
    pub sound_enabled: bool,
    pub auto_paste: bool,
    pub audio_auto_paste: bool,
    /// In `AudioClipboard` mode, send the recording to the refine model and paste its text answer
    /// instead of copying the WAV file.
    pub audio_refine: bool,
    pub show_rtf: bool,
    pub input_device: Option<String>,
    pub hotkeys: HotkeyBinding,
    pub timings: DaemonTimings,
    pub provider_env: RedactedEnv,
}

impl Default for DaemonConfig {
    fn default() -> Self {
        Self {
            recording_mode: RecordingMode::Transcribe,
            mode: DaemonMode::Deepgram,
            invalid_mode: None,
            model: None,
            language: None,
            refine: false,
            refine_provider: None,
            refine_model: None,
            context: None,
            streaming: true,
            local_preview: LocalPreviewMode::default(),
            deepgram_warm_websocket: true,
            overlay_enabled: true,
            sound_enabled: true,
            auto_paste: true,
            audio_auto_paste: false,
            audio_refine: false,
            show_rtf: false,
            input_device: None,
            hotkeys: HotkeyBinding::default(),
            timings: DaemonTimings::default(),
            provider_env: RedactedEnv::default(),
        }
    }
}

impl DaemonConfig {
    /// Parse a daemon configuration snapshot from an environment key/value map using the
    /// compile-time host platform's default hotkeys when no hotkey slots are configured.
    pub fn from_env_map(env: &BTreeMap<String, String>) -> Self {
        Self::from_env_map_for_platform(env, PlatformKind::current())
    }

    /// Parse a daemon configuration snapshot using `platform`'s default hotkeys when unset.
    pub fn from_env_map_for_platform(
        env: &BTreeMap<String, String>,
        platform: PlatformKind,
    ) -> Self {
        let recording_mode = get_trimmed(env, keys::PULSESCRIBE_RECORDING_MODE)
            .and_then(|raw| RecordingMode::parse(&raw))
            .unwrap_or_default();

        let (mode, invalid_mode) = match get_trimmed(env, keys::PULSESCRIBE_MODE) {
            None => (DaemonMode::default(), None),
            Some(raw) => match DaemonMode::parse(&raw) {
                Some(parsed) => (parsed, None),
                None => (DaemonMode::default(), Some(raw)),
            },
        };

        let model = match mode {
            DaemonMode::Local => get_trimmed(env, keys::PULSESCRIBE_LOCAL_MODEL),
            DaemonMode::OpenAiCompatible => get_trimmed(env, keys::OPENAI_COMPATIBLE_MODEL),
            DaemonMode::Deepgram | DaemonMode::OpenAi | DaemonMode::Groq => {
                get_trimmed(env, keys::PULSESCRIBE_MODEL)
            }
        };

        let language = get_trimmed(env, keys::PULSESCRIBE_LANGUAGE)
            .filter(|lang| !lang.eq_ignore_ascii_case("auto"));

        let refine = get_bool(env, keys::PULSESCRIBE_REFINE, false);
        let refine_provider = get_trimmed(env, keys::PULSESCRIBE_REFINE_PROVIDER);
        let refine_model = get_trimmed(env, keys::PULSESCRIBE_REFINE_MODEL);
        let context = get_trimmed(env, keys::PULSESCRIBE_CONTEXT);

        let streaming = get_bool(env, keys::PULSESCRIBE_STREAMING, true);
        let local_preview = get_trimmed(env, keys::PULSESCRIBE_LOCAL_PREVIEW)
            .and_then(|raw| LocalPreviewMode::parse(&raw))
            .unwrap_or_default();
        let deepgram_warm_websocket =
            get_bool(env, keys::PULSESCRIBE_DEEPGRAM_WARM_WEBSOCKET, true);
        let overlay_enabled = get_bool(env, keys::PULSESCRIBE_OVERLAY, true);
        let sound_enabled = get_bool(env, keys::PULSESCRIBE_SOUND, true);
        let auto_paste = get_bool(env, keys::PULSESCRIBE_AUTO_PASTE, true);
        let audio_auto_paste = get_bool(env, keys::PULSESCRIBE_AUDIO_AUTO_PASTE, false);
        let audio_refine = get_bool(env, keys::PULSESCRIBE_AUDIO_REFINE, false);
        let show_rtf = get_bool(env, keys::PULSESCRIBE_SHOW_RTF, false);
        let input_device = get_trimmed(env, keys::PULSESCRIBE_INPUT_DEVICE);

        let hotkeys = resolve_hotkeys_for_platform(env, platform);

        let mut timings = DaemonTimings::default();
        if let Some(secs) = get_trimmed(env, keys::PULSESCRIBE_TRANSCRIBING_TIMEOUT)
            .and_then(|s| s.parse::<f64>().ok())
            .filter(|v| v.is_finite())
        {
            let clamped = secs.clamp(MIN_TRANSCRIBING_TIMEOUT_SECS, MAX_TRANSCRIBING_TIMEOUT_SECS);
            timings.transcribing_timeout = Duration::from_secs_f64(clamped);
        }

        let provider_env = RedactedEnv::from_env_map(env);

        Self {
            recording_mode,
            mode,
            invalid_mode,
            model,
            language,
            refine,
            refine_provider,
            refine_model,
            context,
            streaming,
            local_preview,
            deepgram_warm_websocket,
            overlay_enabled,
            sound_enabled,
            auto_paste,
            audio_auto_paste,
            audio_refine,
            show_rtf,
            input_device,
            hotkeys,
            timings,
            provider_env,
        }
    }

    /// Return a cloned configuration with an added/updated provider environment value.
    pub fn with_provider_env(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.provider_env.insert(key, value);
        self
    }

    /// Validate that the active provider mode is recognized before starting a dictation run.
    pub fn validate(&self) -> Result<(), DaemonStatusError> {
        if let Some(ref raw) = self.invalid_mode {
            return Err(DaemonStatusError::new(
                DaemonErrorCode::InvalidProvider,
                Some(format!("Unsupported provider: {raw}")),
            ));
        }
        Ok(())
    }

    /// Resolve configuration from `~/.pulsescribe/.env` and an explicit process-environment map
    /// using `pulsescribe_core::env::resolve_environment` (including `${VAR}` dotenv expansion).
    ///
    /// - `override_existing == false` (startup): `process_env > user .env`
    /// - `override_existing == true` (hot-reload): `user .env > process_env` while preserving
    ///   process-only `PULSESCRIBE_*` settings not defined in `.env`.
    pub fn from_store_with_env(
        store: &PreferencesStore,
        process_env: &BTreeMap<String, String>,
        override_existing: bool,
    ) -> Self {
        let merged = resolve_environment(
            process_env,
            store.paths().config_dir(),
            None,
            override_existing,
        );
        Self::from_env_map(&merged)
    }

    /// Load startup configuration (`process_env > ~/.pulsescribe/.env`), skipping non-UTF-8 OS
    /// environment entries safely instead of panicking.
    pub fn from_store_startup(store: &PreferencesStore) -> Self {
        Self::from_store_with_env(store, &current_process_env(), false)
    }

    /// Load hot-reload configuration (`~/.pulsescribe/.env > process_env`), preserving process-only
    /// overrides that are absent from `.env`.
    pub fn from_store_reload(store: &PreferencesStore) -> Self {
        Self::from_store_with_env(store, &current_process_env(), true)
    }

    /// Returns `true` when live WebSocket streaming should be used for the configured mode,
    /// including when only a secondary hotkey triggers transcription.
    pub fn uses_live_streaming(&self) -> bool {
        self.uses_transcription() && self.streaming && self.mode.supports_live_streaming()
    }

    /// Returns `true` when speech-to-text transcription can be triggered via either the
    /// primary recording mode or a configured secondary hotkey.
    pub fn uses_transcription(&self) -> bool {
        !self.recording_mode.is_audio_clipboard() || self.hotkeys.has_secondary()
    }

    /// Returns `true` when local offline ASR should stay preloaded: normal/secondary local
    /// transcription, or `AudioClipboard` with `audio_refine` where local ASR serves as fallback.
    pub fn uses_local_asr(&self) -> bool {
        self.mode == DaemonMode::Local && (self.uses_transcription() || self.audio_refine)
    }
}

/// Lightweight `.env` file-signature detector for settings hot-reload.
///
/// Requires no OS filesystem-watcher dependency and works identically on macOS, Windows, and Linux.
#[derive(Debug, Clone)]
pub struct ReloadTracker {
    env_file: PathBuf,
    last_env_signature: Option<FileSignature>,
}

impl ReloadTracker {
    /// Construct a tracker for the given `AppPaths`, capturing the current `.env` signature as
    /// baseline so the initial state is not reported as a spurious change.
    pub fn new(paths: &AppPaths) -> Self {
        let env_file = paths.env_file();
        let last_env_signature = build_file_signature(&env_file).ok();
        Self {
            env_file,
            last_env_signature,
        }
    }

    /// Check whether `.env` changed since the previous poll.
    pub fn poll_changed(&mut self) -> bool {
        let current_sig = build_file_signature(&self.env_file).ok();
        if current_sig != self.last_env_signature {
            self.last_env_signature = current_sig;
            true
        } else {
            false
        }
    }
}

fn get_trimmed(env: &BTreeMap<String, String>, key: &str) -> Option<String> {
    env.get(key).and_then(|raw| {
        let trimmed = raw.trim();
        (!trimmed.is_empty()).then(|| trimmed.to_owned())
    })
}

fn get_bool(env: &BTreeMap<String, String>, key: &str, default: bool) -> bool {
    env.get(key)
        .and_then(|raw| parse_bool(Some(raw.as_str())))
        .unwrap_or(default)
}

fn resolve_hotkeys_for_platform(
    env: &BTreeMap<String, String>,
    platform: PlatformKind,
) -> HotkeyBinding {
    let mut toggle = get_trimmed(env, keys::PULSESCRIBE_TOGGLE_HOTKEY);
    let mut hold = get_trimmed(env, keys::PULSESCRIBE_HOLD_HOTKEY);
    let secondary_toggle = get_trimmed(env, keys::PULSESCRIBE_SECONDARY_TOGGLE_HOTKEY);
    let secondary_hold = get_trimmed(env, keys::PULSESCRIBE_SECONDARY_HOLD_HOTKEY);

    let has_explicit_primary_key = env.contains_key(keys::PULSESCRIBE_TOGGLE_HOTKEY)
        || env.contains_key(keys::PULSESCRIBE_HOLD_HOTKEY);

    // Preserve legacy `PULSESCRIBE_HOTKEY` + `PULSESCRIBE_HOTKEY_MODE` fallback when neither
    // modern slot is explicitly configured.
    if !has_explicit_primary_key && toggle.is_none() && hold.is_none() {
        if let Some(legacy_key) = get_trimmed(env, keys::PULSESCRIBE_HOTKEY) {
            let mode = get_trimmed(env, keys::PULSESCRIBE_HOTKEY_MODE)
                .map(|m| m.to_ascii_lowercase())
                .unwrap_or_default();
            if mode == "hold" {
                hold = Some(legacy_key);
            } else {
                toggle = Some(legacy_key);
            }
        }
    }

    // Apply platform defaults only on a fresh install where neither primary hotkey key exists in
    // `env` (and no legacy hotkey is set), skipping any default colliding with a secondary hotkey.
    if !has_explicit_primary_key && toggle.is_none() && hold.is_none() {
        let conflicts_with_secondary = |candidate: &str| {
            [secondary_toggle.as_deref(), secondary_hold.as_deref()]
                .into_iter()
                .flatten()
                .any(|sec| match platform {
                    PlatformKind::MacOs => macos_hotkeys_conflict(Some(candidate), Some(sec)),
                    PlatformKind::Windows | PlatformKind::Linux | PlatformKind::Other => {
                        windows_hotkeys_conflict(Some(candidate), Some(sec))
                    }
                })
        };
        match platform {
            PlatformKind::MacOs => {
                if !conflicts_with_secondary(DEFAULT_MACOS_HOLD_HOTKEY) {
                    hold = Some(DEFAULT_MACOS_HOLD_HOTKEY.to_owned());
                }
            }
            PlatformKind::Windows | PlatformKind::Linux | PlatformKind::Other => {
                if !conflicts_with_secondary(DEFAULT_WINDOWS_TOGGLE_HOTKEY) {
                    toggle = Some(DEFAULT_WINDOWS_TOGGLE_HOTKEY.to_owned());
                }
                if !conflicts_with_secondary(DEFAULT_WINDOWS_HOLD_HOTKEY) {
                    hold = Some(DEFAULT_WINDOWS_HOLD_HOTKEY.to_owned());
                }
            }
        }
    }

    HotkeyBinding::with_secondary(toggle, hold, secondary_toggle, secondary_hold)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn from_env_map_resolves_modes_models_hotkeys_and_bounds() {
        let mut env = BTreeMap::new();
        env.insert("PULSESCRIBE_MODE".into(), "api".into());
        env.insert("PULSESCRIBE_MODEL".into(), "gpt-4o-transcribe".into());
        env.insert("PULSESCRIBE_LANGUAGE".into(), "auto".into());
        env.insert("PULSESCRIBE_REFINE".into(), "true".into());
        env.insert("PULSESCRIBE_SHOW_RTF".into(), " 1 ".into());
        env.insert("PULSESCRIBE_TOGGLE_HOTKEY".into(), " f19 ".into());
        env.insert("PULSESCRIBE_HOLD_HOTKEY".into(), " fn ".into());
        env.insert("PULSESCRIBE_TRANSCRIBING_TIMEOUT".into(), "999".into());

        let cfg = DaemonConfig::from_env_map(&env);
        assert_eq!(cfg.mode, DaemonMode::OpenAi);
        assert_eq!(cfg.model.as_deref(), Some("gpt-4o-transcribe"));
        assert_eq!(cfg.language, None);
        assert!(cfg.refine);
        assert!(cfg.show_rtf);
        assert!(!cfg.uses_live_streaming());
        assert_eq!(cfg.hotkeys.toggle.as_deref(), Some("f19"));
        assert_eq!(cfg.hotkeys.hold.as_deref(), Some("fn"));
        assert_eq!(cfg.timings.transcribing_timeout, Duration::from_secs(300));
    }

    #[test]
    fn legacy_hotkey_fallback_and_local_model_precedence() {
        let mut env = BTreeMap::new();
        env.insert("PULSESCRIBE_MODE".into(), "local".into());
        env.insert("PULSESCRIBE_LOCAL_MODEL".into(), "large-v3-turbo".into());
        env.insert("PULSESCRIBE_MODEL".into(), "ignored-cloud-model".into());
        env.insert("PULSESCRIBE_HOTKEY".into(), "ctrl+win".into());
        env.insert("PULSESCRIBE_HOTKEY_MODE".into(), "hold".into());

        let cfg = DaemonConfig::from_env_map(&env);
        assert!(cfg.validate().is_ok());
        assert_eq!(cfg.mode, DaemonMode::Local);
        assert_eq!(cfg.model.as_deref(), Some("large-v3-turbo"));
        assert_eq!(cfg.hotkeys.toggle, None);
        assert_eq!(cfg.hotkeys.hold.as_deref(), Some("ctrl+win"));

        let mut bad = BTreeMap::new();
        bad.insert("PULSESCRIBE_MODE".into(), "bogus_provider".into());
        let bad_cfg = DaemonConfig::from_env_map(&bad);
        let err = bad_cfg.validate().unwrap_err();
        assert_eq!(err.code, DaemonErrorCode::InvalidProvider);
    }

    #[test]
    fn reload_tracker_detects_env_edits() {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::new(dir.path());
        fs::write(paths.env_file(), "PULSESCRIBE_MODE=deepgram\n").unwrap();

        let mut tracker = ReloadTracker::new(&paths);
        assert!(!tracker.poll_changed());

        fs::write(
            paths.env_file(),
            "PULSESCRIBE_MODE=openai\nPULSESCRIBE_REFINE=true\n",
        )
        .unwrap();
        assert!(tracker.poll_changed());
        assert!(!tracker.poll_changed());
    }

    #[test]
    fn platform_hotkey_defaults_apply_only_when_no_slot_is_configured() {
        let empty = BTreeMap::new();
        let mac_default = DaemonConfig::from_env_map_for_platform(&empty, PlatformKind::MacOs);
        assert_eq!(mac_default.hotkeys.toggle, None);
        assert_eq!(
            mac_default.hotkeys.hold.as_deref(),
            Some(DEFAULT_MACOS_HOLD_HOTKEY)
        );

        let win_default = DaemonConfig::from_env_map_for_platform(&empty, PlatformKind::Windows);
        assert_eq!(
            win_default.hotkeys.toggle.as_deref(),
            Some(DEFAULT_WINDOWS_TOGGLE_HOTKEY)
        );
        assert_eq!(
            win_default.hotkeys.hold.as_deref(),
            Some(DEFAULT_WINDOWS_HOLD_HOTKEY)
        );

        // Explicitly setting only one slot must preserve the other slot as unset (`None`).
        let mut toggle_only = BTreeMap::new();
        toggle_only.insert("PULSESCRIBE_TOGGLE_HOTKEY".into(), "f19".into());
        let mac_toggle = DaemonConfig::from_env_map_for_platform(&toggle_only, PlatformKind::MacOs);
        assert_eq!(mac_toggle.hotkeys.toggle.as_deref(), Some("f19"));
        assert_eq!(mac_toggle.hotkeys.hold, None);

        let win_toggle =
            DaemonConfig::from_env_map_for_platform(&toggle_only, PlatformKind::Windows);
        assert_eq!(win_toggle.hotkeys.toggle.as_deref(), Some("f19"));
        assert_eq!(win_toggle.hotkeys.hold, None);

        let mut hold_only = BTreeMap::new();
        hold_only.insert("PULSESCRIBE_HOLD_HOTKEY".into(), "ctrl+shift+space".into());
        let win_hold = DaemonConfig::from_env_map_for_platform(&hold_only, PlatformKind::Windows);
        assert_eq!(win_hold.hotkeys.toggle, None);
        assert_eq!(win_hold.hotkeys.hold.as_deref(), Some("ctrl+shift+space"));
    }

    #[test]
    fn provider_env_captures_credentials_and_redacts_debug_output() {
        let mut env = BTreeMap::new();
        env.insert("OPENAI_API_KEY".into(), " sk-top-secret-123 ".into());
        env.insert("UNRELATED_SHELL_VAR".into(), "ignored".into());

        let cfg = DaemonConfig::from_env_map(&env);
        assert_eq!(
            cfg.provider_env.get("OPENAI_API_KEY"),
            Some("sk-top-secret-123")
        );
        assert_eq!(cfg.provider_env.get("UNRELATED_SHELL_VAR"), None);

        let debug = format!("{cfg:?}");
        assert!(debug.contains("[REDACTED"));
        assert!(!debug.contains("sk-top-secret-123"));

        // `OPENAI_COMPATIBLE_MODEL` takes precedence over stale `PULSESCRIBE_MODEL`.
        let mut compat = BTreeMap::new();
        compat.insert("PULSESCRIBE_MODE".into(), "openai_compatible".into());
        compat.insert("PULSESCRIBE_MODEL".into(), "nova-3".into());
        compat.insert("OPENAI_COMPATIBLE_MODEL".into(), "faster-whisper".into());
        let compat_cfg = DaemonConfig::from_env_map(&compat);
        assert_eq!(compat_cfg.mode, DaemonMode::OpenAiCompatible);
        assert_eq!(compat_cfg.model.as_deref(), Some("faster-whisper"));

        // Audio-clipboard recording mode defaults to Transcribe and disables live streaming.
        assert_eq!(compat_cfg.recording_mode, RecordingMode::Transcribe);
        assert!(!compat_cfg.audio_auto_paste);
        let mut clip_env = BTreeMap::new();
        clip_env.insert("PULSESCRIBE_MODE".into(), "deepgram".into());
        clip_env.insert("PULSESCRIBE_STREAMING".into(), "true".into());
        clip_env.insert(
            "PULSESCRIBE_RECORDING_MODE".into(),
            "audio_clipboard".into(),
        );
        clip_env.insert("PULSESCRIBE_AUDIO_AUTO_PASTE".into(), "true".into());
        let clip_cfg = DaemonConfig::from_env_map(&clip_env);
        assert_eq!(clip_cfg.recording_mode, RecordingMode::AudioClipboard);
        assert!(clip_cfg.audio_auto_paste);
        assert!(!clip_cfg.uses_live_streaming());
        assert!(!clip_cfg.uses_transcription());

        // Secondary hotkeys enable transcription even when primary mode is audio_clipboard.
        clip_env.insert("PULSESCRIBE_SECONDARY_TOGGLE_HOTKEY".into(), "f18".into());
        let hybrid_cfg = DaemonConfig::from_env_map(&clip_env);
        assert_eq!(hybrid_cfg.hotkeys.secondary_toggle.as_deref(), Some("f18"));
        assert_eq!(hybrid_cfg.hotkeys.secondary_hold, None);
        assert!(hybrid_cfg.uses_transcription());
        assert!(hybrid_cfg.uses_live_streaming());
        assert_eq!(
            RecordingMode::Transcribe.alternate(),
            RecordingMode::AudioClipboard
        );
        assert_eq!(
            RecordingMode::AudioClipboard.alternate(),
            RecordingMode::Transcribe
        );

        // If a secondary hotkey uses the platform default (`fn` on macOS), do not synthesize a
        // conflicting primary default on top of it.
        let mut sec_fn = BTreeMap::new();
        sec_fn.insert("PULSESCRIBE_SECONDARY_HOLD_HOTKEY".into(), "fn".into());
        let mac_sec_fn = resolve_hotkeys_for_platform(&sec_fn, PlatformKind::MacOs);
        assert_eq!(mac_sec_fn.hold, None);
        assert_eq!(mac_sec_fn.secondary_hold.as_deref(), Some("fn"));
    }

    #[test]
    fn stale_cloud_model_does_not_leak_into_local_or_openai_compatible() {
        let mut local_env = BTreeMap::new();
        local_env.insert("PULSESCRIBE_MODE".into(), "local".into());
        local_env.insert("PULSESCRIBE_MODEL".into(), "nova-3".into());
        let local_cfg = DaemonConfig::from_env_map(&local_env);
        assert_eq!(local_cfg.mode, DaemonMode::Local);
        assert_eq!(local_cfg.model, None);

        let mut compat_env = BTreeMap::new();
        compat_env.insert("PULSESCRIBE_MODE".into(), "openai_compatible".into());
        compat_env.insert("PULSESCRIBE_MODEL".into(), "nova-3".into());
        let compat_cfg = DaemonConfig::from_env_map(&compat_env);
        assert_eq!(compat_cfg.mode, DaemonMode::OpenAiCompatible);
        assert_eq!(compat_cfg.model, None);

        // Cloud modes still read `PULSESCRIBE_MODEL`.
        for mode in ["deepgram", "openai", "groq"] {
            let mut cloud_env = BTreeMap::new();
            cloud_env.insert("PULSESCRIBE_MODE".into(), mode.into());
            cloud_env.insert("PULSESCRIBE_MODEL".into(), "nova-3".into());
            let cloud_cfg = DaemonConfig::from_env_map(&cloud_env);
            assert_eq!(cloud_cfg.model.as_deref(), Some("nova-3"), "mode={mode}");
        }
    }

    #[test]
    fn uses_local_asr_includes_audio_refine_fallback_without_enabling_live_streaming() {
        let local_audio_refine = DaemonConfig {
            recording_mode: RecordingMode::AudioClipboard,
            mode: DaemonMode::Local,
            audio_refine: true,
            ..DaemonConfig::default()
        };
        assert!(!local_audio_refine.uses_transcription());
        assert!(local_audio_refine.uses_local_asr());
        assert!(!local_audio_refine.uses_live_streaming());

        let local_audio_plain = DaemonConfig {
            recording_mode: RecordingMode::AudioClipboard,
            mode: DaemonMode::Local,
            audio_refine: false,
            ..DaemonConfig::default()
        };
        assert!(!local_audio_plain.uses_local_asr());

        let deepgram_audio_refine = DaemonConfig {
            recording_mode: RecordingMode::AudioClipboard,
            mode: DaemonMode::Deepgram,
            streaming: true,
            audio_refine: true,
            ..DaemonConfig::default()
        };
        assert!(!deepgram_audio_refine.uses_local_asr());
        assert!(!deepgram_audio_refine.uses_live_streaming());
    }

    #[test]
    fn explicitly_empty_primary_hotkeys_do_not_restore_platform_defaults() {
        let mut cleared = BTreeMap::new();
        cleared.insert(keys::PULSESCRIBE_TOGGLE_HOTKEY.into(), String::new());
        cleared.insert(keys::PULSESCRIBE_HOLD_HOTKEY.into(), String::new());

        for platform in [PlatformKind::MacOs, PlatformKind::Windows] {
            let cfg = DaemonConfig::from_env_map_for_platform(&cleared, platform);
            assert_eq!(cfg.hotkeys.toggle, None, "platform={platform:?}");
            assert_eq!(cfg.hotkeys.hold, None, "platform={platform:?}");
        }

        // Clearing even one explicit primary slot with the other unset must not re-apply defaults.
        let mut hold_cleared = BTreeMap::new();
        hold_cleared.insert(keys::PULSESCRIBE_HOLD_HOTKEY.into(), "   ".into());
        let mac_cleared =
            DaemonConfig::from_env_map_for_platform(&hold_cleared, PlatformKind::MacOs);
        assert_eq!(mac_cleared.hotkeys.toggle, None);
        assert_eq!(mac_cleared.hotkeys.hold, None);
    }
}
