//! User-facing daemon status labels, recovery hints, and tray/menu-bar titles.
//!
//! Shared error classification and recovery copy across menu bar, tray tooltip,
//! and overlay on macOS and Windows.

use crate::overlay_feedback::SAVING_AUDIO;
use crate::overlay_text::collapse_whitespace;
use crate::state::{AppState, DaemonErrorCode, DaemonStatusError};
use crate::transcript_delivery::{
    delivery_hint, RefineFailure, AUDIO_COPIED, AUDIO_PASTED, COPIED, TEST_COMPLETE,
};

/// Borrowed detail payload passed to daemon status helpers (plain text or structured error).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum StatusDetail<'a> {
    #[default]
    None,
    Text(&'a str),
    Error(&'a DaemonStatusError),
}

impl<'a> From<&'a str> for StatusDetail<'a> {
    fn from(value: &'a str) -> Self {
        Self::Text(value)
    }
}

impl<'a> From<Option<&'a str>> for StatusDetail<'a> {
    fn from(value: Option<&'a str>) -> Self {
        match value {
            Some(text) => Self::Text(text),
            None => Self::None,
        }
    }
}

impl<'a> From<&'a DaemonStatusError> for StatusDetail<'a> {
    fn from(error: &'a DaemonStatusError) -> Self {
        Self::Error(error)
    }
}

impl<'a> StatusDetail<'a> {
    fn raw_text(self) -> &'a str {
        match self {
            Self::None => "",
            Self::Text(text) => text,
            Self::Error(err) => err.detail.as_deref().unwrap_or(err.code.as_str()),
        }
    }
}

/// Error detail for a PulseScribe Pro HTTP 401 (license key missing, invalid, or no longer active).
///
/// Sent with [`DaemonErrorCode::Unknown`], whose label is the detail itself; German surfaces and
/// the overlay match this exact text.
pub const PRO_LICENSE_INVALID: &str = "PulseScribe Pro license key invalid or subscription ended";

/// Error detail for a PulseScribe Pro HTTP 429 (monthly fair-use quota used up); see
/// [`PRO_LICENSE_INVALID`].
pub const PRO_QUOTA_EXHAUSTED: &str = "PulseScribe Pro monthly quota used up";

fn pro_error_hint(detail: &str) -> Option<&'static str> {
    match detail {
        PRO_LICENSE_INVALID => {
            Some("Check the license key in Setup & Settings or renew PulseScribe Pro.")
        }
        PRO_QUOTA_EXHAUSTED => {
            Some("Quota resets next month. Until then, switch providers in Setup & Settings.")
        }
        _ => None,
    }
}

/// Default status label per lifecycle state.
pub const fn default_daemon_status_label(state: AppState) -> &'static str {
    match state {
        AppState::Idle => "Ready to dictate",
        AppState::Loading => "Preparing transcription",
        AppState::Listening => "Listening",
        AppState::Recording => "Recording — speak now",
        AppState::Transcribing => "Transcribing",
        AppState::Refining => "Refining",
        AppState::Done => "Transcript pasted",
        AppState::NoSpeech => "No speech detected",
        AppState::Error => "Something went wrong",
    }
}

/// Default contextual guidance hint per lifecycle state.
pub const fn default_daemon_hint(state: AppState) -> &'static str {
    match state {
        AppState::Idle => "Use your hotkey to start dictation.",
        AppState::Loading => "First launch or provider changes can take a moment.",
        AppState::Listening => "Start speaking, or release the hold hotkey to cancel.",
        AppState::Recording => "Release the hold hotkey or stop the toggle hotkey to finish.",
        AppState::Transcribing => "PulseScribe is turning your speech into text.",
        AppState::Refining => {
            "PulseScribe is polishing punctuation and formatting before paste."
        }
        AppState::Done => "Ready for another dictation.",
        AppState::NoSpeech => {
            "Try again and speak a short sentence after the listening prompt."
        }
        AppState::Error => {
            "Try again. PulseScribe will return to ready automatically. Export diagnostics or open Setup if it keeps happening."
        }
    }
}

/// Friendly label for a recognized `DaemonErrorCode`.
pub const fn error_code_label(code: DaemonErrorCode) -> Option<&'static str> {
    match code {
        DaemonErrorCode::MissingApiKey => Some("Missing API key"),
        DaemonErrorCode::Busy => Some("PulseScribe is busy"),
        DaemonErrorCode::Timeout => Some("Transcription timed out"),
        DaemonErrorCode::InvalidProvider => Some("Invalid provider setting"),
        DaemonErrorCode::InputMonitoring => Some("Input monitoring needed"),
        DaemonErrorCode::AccessibilityPermission => Some("Accessibility permission needed"),
        DaemonErrorCode::MicrophonePermission => Some("Microphone permission needed"),
        DaemonErrorCode::MicrophoneUnavailable => Some("Microphone unavailable"),
        DaemonErrorCode::Connection => Some("Could not reach the transcription service"),
        DaemonErrorCode::MissingDependency => Some("Missing dependency"),
        DaemonErrorCode::Unknown => None,
    }
}

/// Recovery hint for a recognized `DaemonErrorCode`.
pub const fn error_code_hint(code: DaemonErrorCode) -> Option<&'static str> {
    match code {
        DaemonErrorCode::MissingApiKey => {
            Some("Add the required key in Setup & Settings, then try again.")
        }
        DaemonErrorCode::Busy => {
            Some("Wait a moment for the current task to finish, then try again.")
        }
        DaemonErrorCode::Timeout => Some(
            "PulseScribe will return to ready automatically. Export diagnostics or open Setup if it repeats.",
        ),
        DaemonErrorCode::InvalidProvider => {
            Some("Open Setup & Settings, choose a supported provider, then try again.")
        }
        DaemonErrorCode::InputMonitoring => {
            Some("Open Setup & Settings, grant the missing permission, then try again.")
        }
        DaemonErrorCode::AccessibilityPermission => {
            Some("Open Setup & Settings, grant the missing permission, then try again.")
        }
        DaemonErrorCode::MicrophonePermission => {
            Some("Open Setup & Settings, allow microphone access, then try again.")
        }
        DaemonErrorCode::MicrophoneUnavailable => {
            Some("Check microphone access and the selected input device, then try again.")
        }
        DaemonErrorCode::Connection => {
            Some("Check your internet connection or provider status, then try again.")
        }
        DaemonErrorCode::MissingDependency => {
            Some("Install the missing dependency or switch providers in Setup & Settings.")
        }
        DaemonErrorCode::Unknown => None,
    }
}

/// Collapse whitespace so titles and hints stay compact and readable.
pub fn normalize_daemon_status_text(text: Option<&str>) -> String {
    collapse_whitespace(text.unwrap_or(""))
}

fn truncate_status_text(text: &str, max_chars: usize) -> String {
    if max_chars == 0 || text.chars().count() <= max_chars {
        return text.to_string();
    }
    if max_chars == 1 {
        return text.chars().take(1).collect();
    }
    let prefix: String = text.chars().take(max_chars - 1).collect();
    format!("{}…", prefix.trim_end())
}

fn contains_any(text: &str, keywords: &[&str]) -> bool {
    keywords.iter().any(|kw| text.contains(kw))
}

fn infer_daemon_error_code(detail_lower: &str) -> DaemonErrorCode {
    if contains_any(
        detail_lower,
        &[
            "api key",
            "_api_key",
            "deepgram_api_key",
            "openai_api_key",
            "groq_api_key",
            "openrouter_api_key",
            "gemini_api_key",
        ],
    ) {
        return DaemonErrorCode::MissingApiKey;
    }
    if contains_any(
        detail_lower,
        &["busy", "already recording", "still running"],
    ) {
        return DaemonErrorCode::Busy;
    }
    if contains_any(
        detail_lower,
        &["timeout", "timed out", "watchdog", "no final response"],
    ) {
        return DaemonErrorCode::Timeout;
    }
    if contains_any(
        detail_lower,
        &[
            "unknown provider",
            "unbekannter provider",
            "invalid provider",
            "unsupported provider",
            "unknown refine-provider",
            "unknown refine provider",
            "unbekannter refine-provider",
            "unbekannter refine provider",
            "invalid refine provider",
            "unsupported refine provider",
            "unsupported refine-provider",
        ],
    ) {
        return DaemonErrorCode::InvalidProvider;
    }
    if detail_lower.contains("input monitoring") {
        return DaemonErrorCode::InputMonitoring;
    }
    if contains_any(
        detail_lower,
        &["accessibility", "assistive access", "access permission"],
    ) {
        return DaemonErrorCode::AccessibilityPermission;
    }
    if contains_any(detail_lower, &["microphone", "mic"])
        && contains_any(
            detail_lower,
            &[
                "permission",
                "denied",
                "not permitted",
                "not allowed",
                "access",
            ],
        )
    {
        return DaemonErrorCode::MicrophonePermission;
    }
    if contains_any(
        detail_lower,
        &["microphone", "mic", "input device", "audio", "wasapi"],
    ) {
        return DaemonErrorCode::MicrophoneUnavailable;
    }
    if contains_any(
        detail_lower,
        &[
            "connection",
            "connect",
            "network",
            "socket",
            "websocket",
            "streaming",
            "could not reach",
            "failed to reach",
            "service unavailable",
            "provider status",
            "provider unavailable",
            "transcription service",
        ],
    ) {
        return DaemonErrorCode::Connection;
    }
    if contains_any(detail_lower, &["missing dependency", "dependency"]) {
        return DaemonErrorCode::MissingDependency;
    }
    DaemonErrorCode::Unknown
}

/// Infer a structured `DaemonStatusError` from plain text or pass an existing one through.
pub fn infer_daemon_status_error<'a>(
    input: impl Into<StatusDetail<'a>>,
) -> Option<DaemonStatusError> {
    match input.into() {
        StatusDetail::None => None,
        StatusDetail::Error(err) => Some(err.clone()),
        StatusDetail::Text(text) => {
            let detail = collapse_whitespace(text);
            if detail.is_empty() {
                return None;
            }
            // Known delivery-failure payloads (e.g. `AUDIO_COPY_FAILED`, `AUDIO_PASTE_FAILED_*`)
            // stay verbatim instead of matching substring heuristics like `"audio"`.
            let code = if delivery_hint(&detail).is_some() {
                DaemonErrorCode::Unknown
            } else {
                infer_daemon_error_code(&detail.to_lowercase())
            };
            Some(DaemonStatusError::new(code, Some(detail)))
        }
    }
}

fn build_loading_label(detail: &str, prefer_detail: bool) -> String {
    if detail.is_empty() {
        return default_daemon_status_label(AppState::Loading).to_string();
    }
    let lower = detail.to_lowercase();
    if contains_any(
        &lower,
        &["starting up", "startup", "initializing", "prewarm"],
    ) {
        return "Starting up PulseScribe".to_string();
    }
    if lower.contains("warming up") {
        return "Warming up local model".to_string();
    }
    if contains_any(&lower, &["input device", "microphone", "audio"]) {
        return "Preparing microphone".to_string();
    }
    if contains_any(
        &lower,
        &[
            "connection",
            "connect",
            "network",
            "socket",
            "websocket",
            "service",
        ],
    ) {
        return "Connecting to transcription service".to_string();
    }
    if prefer_detail || lower.starts_with("loading ") || lower.starts_with("downloading ") {
        return detail.trim_end_matches('.').to_string();
    }
    default_daemon_status_label(AppState::Loading).to_string()
}

fn build_no_speech_label(detail: &str) -> String {
    if detail.is_empty() {
        return default_daemon_status_label(AppState::NoSpeech).to_string();
    }
    let lower = detail.to_lowercase();
    if contains_any(
        &lower,
        &[
            "no speech",
            "empty transcript",
            "no transcript",
            "no audio",
            "silent",
            "silence",
            "kein audio",
            "keine sprache",
        ],
    ) {
        return default_daemon_status_label(AppState::NoSpeech).to_string();
    }
    detail.trim_end_matches('.').to_string()
}

fn build_error_label(input: StatusDetail<'_>) -> String {
    let Some(error_info) = infer_daemon_status_error(input) else {
        return default_daemon_status_label(AppState::Error).to_string();
    };
    let normalized_detail = collapse_whitespace(error_info.detail.as_deref().unwrap_or(""));
    if error_info.code == DaemonErrorCode::Unknown {
        return if normalized_detail.is_empty() {
            default_daemon_status_label(AppState::Error).to_string()
        } else {
            normalized_detail
        };
    }
    error_code_label(error_info.code)
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| {
            if normalized_detail.is_empty() {
                default_daemon_status_label(AppState::Error).to_string()
            } else {
                normalized_detail
            }
        })
}

/// Build a concise user-facing status label for non-overlay UI surfaces.
///
/// Passing `max_chars == 0` preserves the full normalized label without truncation.
pub fn build_daemon_status_label<'a>(
    state: AppState,
    text: impl Into<StatusDetail<'a>>,
    prefer_detail: bool,
    max_chars: usize,
) -> String {
    let detail_input = text.into();

    match state {
        AppState::Loading => {
            let detail = collapse_whitespace(detail_input.raw_text());
            truncate_status_text(&build_loading_label(&detail, prefer_detail), max_chars)
        }
        AppState::Transcribing => {
            let raw = detail_input.raw_text().trim();
            let label = if raw == SAVING_AUDIO {
                "Saving audio"
            } else {
                default_daemon_status_label(AppState::Transcribing)
            };
            truncate_status_text(label, max_chars)
        }
        AppState::Done => {
            let raw = detail_input.raw_text();
            let label = if raw.starts_with(AUDIO_PASTED) {
                AUDIO_PASTED
            } else if raw.starts_with(AUDIO_COPIED) {
                AUDIO_COPIED
            } else if raw.starts_with(COPIED) {
                COPIED
            } else if raw.starts_with(TEST_COMPLETE) {
                TEST_COMPLETE
            } else if RefineFailure::from_transcribed_status(raw).is_some() {
                raw
            } else {
                default_daemon_status_label(AppState::Done)
            };
            truncate_status_text(label, max_chars)
        }
        AppState::NoSpeech => {
            let detail = collapse_whitespace(detail_input.raw_text());
            truncate_status_text(&build_no_speech_label(&detail), max_chars)
        }
        AppState::Error => {
            // Preserve structured DaemonStatusError codes directly while normalizing raw text.
            let label = match detail_input {
                StatusDetail::Error(err) => build_error_label(StatusDetail::Error(err)),
                other => {
                    let normalized = collapse_whitespace(other.raw_text());
                    build_error_label(StatusDetail::Text(&normalized))
                }
            };
            truncate_status_text(&label, max_chars)
        }
        other => truncate_status_text(default_daemon_status_label(other), max_chars),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LoadingHintKind {
    StartingUp,
    WarmingUp,
    LoadingModel,
    Connecting,
    PreparingDetail,
    Default,
}

pub(crate) fn classify_loading_hint(detail: &str) -> LoadingHintKind {
    let normalized = collapse_whitespace(detail);
    if normalized.is_empty() {
        return LoadingHintKind::Default;
    }
    let lower = normalized.to_lowercase();
    if contains_any(
        &lower,
        &["starting up", "startup", "initializing", "prewarm"],
    ) {
        LoadingHintKind::StartingUp
    } else if lower.contains("warming up") {
        LoadingHintKind::WarmingUp
    } else if lower.starts_with("loading ") {
        LoadingHintKind::LoadingModel
    } else if contains_any(
        &lower,
        &[
            "connection",
            "connect",
            "network",
            "socket",
            "websocket",
            "service",
        ],
    ) {
        LoadingHintKind::Connecting
    } else {
        LoadingHintKind::PreparingDetail
    }
}

pub(crate) fn is_quiet_or_short_no_speech(detail: &str) -> bool {
    let lower = collapse_whitespace(detail).to_lowercase();
    contains_any(
        &lower,
        &[
            "no audio",
            "empty transcript",
            "silent",
            "silence",
            "too short",
        ],
    )
}

fn build_loading_hint(detail: &str) -> &'static str {
    match classify_loading_hint(detail) {
        LoadingHintKind::StartingUp => {
            "PulseScribe is starting in the background. Hotkeys and audio are still getting ready."
        }
        LoadingHintKind::WarmingUp => {
            "Offline dictation is warming up after a model or settings change."
        }
        LoadingHintKind::LoadingModel => {
            "Offline dictation is loading your selected local model. The first run can take a moment."
        }
        LoadingHintKind::Connecting => {
            "PulseScribe is reconnecting to the transcription service. Try again once it returns to ready."
        }
        LoadingHintKind::PreparingDetail => {
            "PulseScribe is preparing the current provider or model."
        }
        LoadingHintKind::Default => default_daemon_hint(AppState::Loading),
    }
}

fn build_no_speech_hint(detail: &str) -> &'static str {
    if is_quiet_or_short_no_speech(detail) {
        return "Try again and speak a little earlier, louder, or closer to the microphone.";
    }
    default_daemon_hint(AppState::NoSpeech)
}

fn build_error_hint(input: StatusDetail<'_>) -> &'static str {
    if let Some(hint) = delivery_hint(input.raw_text().trim()) {
        return hint;
    }
    if let Some(hint) = pro_error_hint(input.raw_text().trim()) {
        return hint;
    }
    if let Some(error_info) = infer_daemon_status_error(input) {
        if let Some(hint) = error_code_hint(error_info.code) {
            return hint;
        }
    }
    default_daemon_hint(AppState::Error)
}

/// Build contextual guidance or recovery help for a daemon state.
pub fn build_daemon_status_hint<'a>(
    state: AppState,
    text: impl Into<StatusDetail<'a>>,
    max_chars: usize,
) -> String {
    let detail_input = text.into();
    let hint = match state {
        AppState::Loading => build_loading_hint(detail_input.raw_text()),
        AppState::NoSpeech => build_no_speech_hint(detail_input.raw_text()),
        AppState::Done => RefineFailure::from_transcribed_status(detail_input.raw_text())
            .map_or(default_daemon_hint(AppState::Done), RefineFailure::hint),
        AppState::Error => build_error_hint(detail_input),
        other => default_daemon_hint(other),
    };
    truncate_status_text(hint, max_chars)
}

/// Build one accessible tray/tooltip title combining status and recovery guidance.
pub fn build_daemon_tray_title<'a>(
    state: AppState,
    text: impl Into<StatusDetail<'a>>,
    app_name: &str,
    max_chars: usize,
) -> String {
    let detail_input = text.into();
    let label = build_daemon_status_label(state, detail_input, false, max_chars);

    let summary = if matches!(
        state,
        AppState::Loading | AppState::NoSpeech | AppState::Error
    ) {
        let hint = build_daemon_status_hint(state, detail_input, max_chars);
        format!("{label} — {hint}")
    } else {
        label
    };

    let prefix = format!("{app_name} — ");
    let budget = max_chars.saturating_sub(prefix.chars().count()).max(8);
    format!("{prefix}{}", truncate_status_text(&summary, budget))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn infer_daemon_status_error_maps_all_error_codes() {
        let cases = [
            (None, None),
            (Some("   "), None),
            (
                Some("DEEPGRAM_API_KEY not configured"),
                Some((
                    DaemonErrorCode::MissingApiKey,
                    "DEEPGRAM_API_KEY not configured",
                )),
            ),
            (
                Some("Already recording"),
                Some((DaemonErrorCode::Busy, "Already recording")),
            ),
            (
                Some("Transcription timed out after 30s"),
                Some((
                    DaemonErrorCode::Timeout,
                    "Transcription timed out after 30s",
                )),
            ),
            (
                Some("Unbekannter Refine-Provider 'bar'"),
                Some((
                    DaemonErrorCode::InvalidProvider,
                    "Unbekannter Refine-Provider 'bar'",
                )),
            ),
            (
                Some("Input Monitoring permission missing"),
                Some((
                    DaemonErrorCode::InputMonitoring,
                    "Input Monitoring permission missing",
                )),
            ),
            (
                Some("Accessibility access permission required"),
                Some((
                    DaemonErrorCode::AccessibilityPermission,
                    "Accessibility access permission required",
                )),
            ),
            (
                Some("Microphone permission denied"),
                Some((
                    DaemonErrorCode::MicrophonePermission,
                    "Microphone permission denied",
                )),
            ),
            (
                Some("WASAPI audio input device disconnected"),
                Some((
                    DaemonErrorCode::MicrophoneUnavailable,
                    "WASAPI audio input device disconnected",
                )),
            ),
            (
                Some("WebSocket connection failed"),
                Some((DaemonErrorCode::Connection, "WebSocket connection failed")),
            ),
            (
                Some("  WebSocket\n  connection   failed  "),
                Some((DaemonErrorCode::Connection, "WebSocket connection failed")),
            ),
            (
                Some("Missing dependency: ffmpeg"),
                Some((
                    DaemonErrorCode::MissingDependency,
                    "Missing dependency: ffmpeg",
                )),
            ),
            (
                Some("Unexpected backend failure"),
                Some((DaemonErrorCode::Unknown, "Unexpected backend failure")),
            ),
        ];

        for (input, expected) in cases {
            let inferred = infer_daemon_status_error(input);
            let actual = inferred.map(|e| (e.code, e.detail));
            let expected = expected.map(|(code, detail)| (code, Some(detail.to_string())));
            assert_eq!(actual, expected, "input={input:?}");
        }
    }

    #[test]
    fn error_classification_and_structured_errors_match_contract() {
        let err = DaemonStatusError::new(
            DaemonErrorCode::InvalidProvider,
            Some("Unbekannter Provider: foo".to_string()),
        );
        assert_eq!(
            build_daemon_status_label(AppState::Error, &err, true, 80),
            "Invalid provider setting"
        );

        // Unclassified error stays verbatim.
        let verbatim = "Unexpected backend failure";
        assert_eq!(
            build_daemon_status_label(AppState::Error, verbatim, true, 80),
            verbatim
        );

        // Structured error with empty detail still maps by code.
        let code_only = DaemonStatusError::new(DaemonErrorCode::MissingApiKey, None);
        assert_eq!(
            build_daemon_status_label(AppState::Error, &code_only, true, 80),
            "Missing API key"
        );
        assert_eq!(
            build_daemon_status_label(AppState::Transcribing, SAVING_AUDIO, false, 80),
            "Saving audio"
        );
        assert_eq!(
            build_daemon_status_label(AppState::Done, AUDIO_COPIED, false, 80),
            AUDIO_COPIED
        );
        assert_eq!(
            build_daemon_status_label(AppState::Done, "Audio pasted into Chrome", false, 80),
            AUDIO_PASTED
        );
    }

    #[test]
    fn model_download_progress_is_shown_without_prefer_detail() {
        let detail = "Downloading canary-1b-v2 (1/3, 42%)";
        assert_eq!(
            build_daemon_status_label(AppState::Loading, detail, false, 64),
            detail
        );
    }

    #[test]
    fn audio_delivery_failures_keep_verbatim_labels_and_audio_hints() {
        use crate::transcript_delivery::{
            AUDIO_COPY_FAILED, AUDIO_COPY_FAILED_HINT, AUDIO_INTERRUPTED, AUDIO_PASTE_FAILED_HINT,
            AUDIO_PASTE_FAILED_MACOS, AUDIO_PASTE_FAILED_OTHER, INTERRUPTED_HINT,
            TRANSCRIPT_INTERRUPTED,
        };

        for (detail, expected_hint) in [
            (AUDIO_PASTE_FAILED_MACOS, AUDIO_PASTE_FAILED_HINT),
            (AUDIO_PASTE_FAILED_OTHER, AUDIO_PASTE_FAILED_HINT),
            (AUDIO_COPY_FAILED, AUDIO_COPY_FAILED_HINT),
            (AUDIO_INTERRUPTED, INTERRUPTED_HINT),
            (TRANSCRIPT_INTERRUPTED, INTERRUPTED_HINT),
        ] {
            assert_eq!(
                build_daemon_status_label(AppState::Error, detail, false, 80),
                detail
            );
            assert_eq!(
                build_daemon_status_hint(AppState::Error, detail, 140),
                expected_hint
            );
            assert_eq!(
                infer_daemon_status_error(detail).map(|e| e.code),
                Some(DaemonErrorCode::Unknown)
            );
        }
    }

    #[test]
    fn refine_failures_keep_their_reason_and_hint_untruncated() {
        for failure in RefineFailure::ALL {
            let copied = failure.audio_copied_status();
            let transcribed = failure.transcribed_status();
            // Tray limits: 64 characters for labels, 76 for hints.
            for (state, detail) in [(AppState::Error, &copied), (AppState::Done, &transcribed)] {
                assert_eq!(
                    build_daemon_status_label(state, detail.as_str(), false, 64),
                    *detail
                );
                assert_eq!(
                    build_daemon_status_hint(state, detail.as_str(), 76),
                    failure.hint()
                );
            }
            // "API key rejected" must not turn into the generic "Missing API key" error.
            assert_eq!(
                infer_daemon_status_error(copied.as_str()).map(|e| e.code),
                Some(DaemonErrorCode::Unknown)
            );
        }
    }

    #[test]
    fn pulsescribe_pro_errors_show_their_own_label_and_hint() {
        for (detail, hint) in [
            (PRO_LICENSE_INVALID, "Check the license key"),
            (PRO_QUOTA_EXHAUSTED, "Quota resets next month"),
        ] {
            let err = DaemonStatusError::new(DaemonErrorCode::Unknown, Some(detail.to_owned()));
            // Tray (64/76 chars) and settings (80/140 chars) show both untruncated.
            assert_eq!(
                build_daemon_status_label(AppState::Error, &err, false, 64),
                detail
            );
            let tray_hint = build_daemon_status_hint(AppState::Error, &err, 76);
            assert!(tray_hint.starts_with(hint) && !tray_hint.ends_with('…'));
            assert_eq!(
                infer_daemon_error_code(&detail.to_lowercase()),
                DaemonErrorCode::Unknown
            );
        }
    }
}
