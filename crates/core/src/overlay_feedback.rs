//! Toolkit-independent overlay content view-model per daemon state.
//!
//! Maps daemon states and status payloads into a single `OverlayContent` frame specifying
//! bar mode, outcome badge, text, recovery hint, right-aligned meta, clickable action, and
//! dismissibility.

use serde::{Deserialize, Serialize};

use crate::daemon_status_feedback::{
    build_daemon_status_hint, build_daemon_status_label, error_code_label,
    infer_daemon_status_error, normalize_daemon_status_text, PRO_LICENSE_INVALID,
    PRO_QUOTA_EXHAUSTED,
};
use crate::overlay_style::{
    OverlayAction, OverlayBarMode, OverlayIcon, OverlayTone, MUTED_TEXT_COLOR, TEXT_COLOR,
};
use crate::state::{AppState, DaemonErrorCode};
use crate::status_de;
use crate::transcript_delivery::{
    RefineFailure, AUDIO_COPIED, AUDIO_INTERRUPTED, AUDIO_PASTED, AUDIO_PASTE_FAILED_MACOS,
    AUDIO_PASTE_FAILED_OTHER, COPIED, COPY_FAILED, PASTED, PASTE_FAILED_MACOS, PASTE_FAILED_OTHER,
    TEST_COMPLETE,
};
use crate::ui_language::UiLanguage;

/// How long daemons keep `AppState::Error` before returning to `Idle`.
pub const ERROR_FEEDBACK_SECONDS: f64 = 4.0;
/// Suffix appended to a `TRANSCRIBING` payload when a `REFINING` phase follows.
pub const THEN_REFINING: &str = ", then refining";
/// Detail payload while encoding and copying a recorded audio file (no transcription).
pub const SAVING_AUDIO: &str = "Saving audio…";

const FRIENDLY_ERROR_LABELS: [&str; 7] = [
    "missing api key",
    "pulsescribe is busy",
    "transcription timed out",
    "microphone unavailable",
    "could not reach the transcription service",
    "missing dependency",
    "something went wrong",
];

/// Fixed overlay texts of one language.
struct OverlayCopy {
    listening: &'static str,
    recording: &'static str,
    preparing: &'static str,
    transcribing: &'static str,
    refining: &'static str,
    saving_audio: &'static str,
    step_one: &'static str,
    step_two: &'static str,
    pasted: &'static str,
    copied: &'static str,
    into_app: &'static str,
    audio_file: &'static str,
    done: &'static str,
    test_complete: &'static str,
    without_ai: &'static str,
    no_speech: &'static str,
    nothing_pasted: &'static str,
    not_pasted: &'static str,
    interrupted: &'static str,
    not_refined: &'static str,
    error: &'static str,
    something_wrong: &'static str,
    settings: &'static str,
}

const COPY_EN: OverlayCopy = OverlayCopy {
    listening: "Listening…",
    recording: "Recording",
    preparing: "Preparing…",
    transcribing: "Transcribing…",
    refining: "Refining…",
    saving_audio: SAVING_AUDIO,
    step_one: "1 of 2",
    step_two: "2 of 2",
    pasted: "Pasted",
    copied: "Copied",
    into_app: "into",
    audio_file: "Audio file",
    done: "Done",
    test_complete: TEST_COMPLETE,
    without_ai: "Without AI",
    no_speech: "No speech",
    nothing_pasted: "Nothing was pasted",
    not_pasted: "Not pasted",
    interrupted: "Interrupted",
    not_refined: "Not refined",
    error: "Error",
    something_wrong: "Something went wrong",
    settings: "Settings",
};

const COPY_DE: OverlayCopy = OverlayCopy {
    listening: "Höre zu…",
    recording: "Aufnahme läuft",
    preparing: "Wird vorbereitet…",
    transcribing: "Transkribiere…",
    refining: "Bearbeite Text…",
    saving_audio: "Speichere Audiodatei…",
    step_one: "1 von 2",
    step_two: "2 von 2",
    pasted: "Eingefügt",
    copied: "Kopiert",
    into_app: "in",
    audio_file: "Audiodatei",
    done: "Fertig",
    test_complete: "Test abgeschlossen",
    without_ai: "Ohne KI",
    no_speech: "Keine Sprache",
    nothing_pasted: "Nichts eingefügt",
    not_pasted: "Nicht eingefügt",
    interrupted: "Unterbrochen",
    not_refined: "Nicht bearbeitet",
    error: "Fehler",
    something_wrong: "Etwas ist schiefgelaufen",
    settings: "Einstellungen",
};

const fn overlay_copy(lang: UiLanguage) -> &'static OverlayCopy {
    match lang {
        UiLanguage::En => &COPY_EN,
        UiLanguage::De => &COPY_DE,
    }
}

/// Whether the overlay meta zone shows the local 1 Hz recording clock (`m:ss`).
pub const fn is_recording_clock_state(state: AppState) -> bool {
    matches!(state, AppState::Listening | AppState::Recording)
}

/// One overlay frame: bar mode, optional outcome badge, text, hint, meta, and action.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OverlayContent {
    pub bars: OverlayBarMode,
    pub text: String,
    /// What the user can do about an error; empty for all other outcomes.
    pub hint: String,
    /// Name of the outcome; empty while a recording is in progress.
    pub badge: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tone: Option<OverlayTone>,
    pub dismissible: bool,
    pub meta: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<OverlayAction>,
}

impl OverlayContent {
    /// Icon at the start of the status row and its color.
    pub const fn icon(&self) -> (OverlayIcon, &'static str) {
        match (self.tone, self.bars) {
            (Some(tone), _) => {
                let icon = match tone {
                    OverlayTone::Success => OverlayIcon::Success,
                    OverlayTone::Warn => OverlayIcon::Warning,
                    OverlayTone::Error => OverlayIcon::Error,
                };
                (icon, tone.color())
            }
            (None, OverlayBarMode::Level) => (OverlayIcon::Microphone, TEXT_COLOR),
            (None, OverlayBarMode::Low) => (OverlayIcon::Microphone, MUTED_TEXT_COLOR),
            (None, _) => (OverlayIcon::Waveform, MUTED_TEXT_COLOR),
        }
    }
}

/// Build a `TRANSCRIBING` payload signaling whether a `REFINING` phase follows.
pub fn transcribing_status(detail: Option<&str>, refine: bool) -> Option<String> {
    if !refine {
        return detail.map(ToOwned::to_owned);
    }
    let base = detail.filter(|s| !s.is_empty()).unwrap_or("Transcribing");
    Some(format!(
        "{}{THEN_REFINING}",
        base.trim_end_matches([' ', '.', '…'])
    ))
}

fn truncate_overlay_text(text: &str, max_chars: usize) -> String {
    if max_chars == 0 || text.chars().count() <= max_chars {
        return text.to_string();
    }
    if max_chars <= 3 {
        return text.chars().take(max_chars).collect();
    }
    let prefix: String = text.chars().take(max_chars - 3).collect();
    format!("{}...", prefix.trim_end())
}

fn ensure_progress_ellipsis(text: &str) -> String {
    let cleaned = text.trim();
    if cleaned.is_empty() {
        return String::new();
    }
    if cleaned.ends_with('…') {
        return cleaned.to_string();
    }
    if let Some(prefix) = cleaned.strip_suffix("...") {
        return format!("{}…", prefix.trim_end());
    }
    format!("{}…", cleaned.trim_end_matches(['.', '!', '?', ' ']))
}

fn loading_text(detail: &str, max_chars: usize, lang: UiLanguage) -> String {
    if detail.is_empty() {
        return overlay_copy(lang).preparing.to_string();
    }
    let mut label = build_daemon_status_label(AppState::Loading, detail, true, max_chars);
    if lang == UiLanguage::De {
        label = status_de::loading_label(&label);
    }
    truncate_overlay_text(&ensure_progress_ellipsis(&label), max_chars)
}

fn strip_error_prefix(label: &str) -> &str {
    let bytes = label.as_bytes();
    if bytes.len() < 5 || !bytes[..5].eq_ignore_ascii_case(b"error") {
        return label;
    }
    let mut rest = label[5..].trim_start();
    if let Some(after_sep) = rest.strip_prefix([':', '-', '–', '—']) {
        rest = after_sep.trim_start();
    }
    if rest.is_empty() {
        label
    } else {
        rest
    }
}

fn error_text(detail: &str, max_chars: usize) -> String {
    if detail.is_empty() {
        return COPY_EN.something_wrong.to_string();
    }
    let raw_label = build_daemon_status_label(AppState::Error, detail, true, max_chars);
    let normalized = normalize_daemon_status_text(Some(&raw_label));
    let label = if !normalized.is_empty()
        && (normalized != detail
            || FRIENDLY_ERROR_LABELS.contains(&normalized.to_lowercase().as_str()))
    {
        normalized
    } else {
        detail.to_string()
    };
    truncate_overlay_text(strip_error_prefix(&label), max_chars)
}

/// German text for an error `message` built by [`error_text`]. Details without a known
/// translation stay as they are, because they are more useful than a generic message.
fn german_error_text(detail: &str, message: String) -> String {
    let known = status_de::delivery_label(AppState::Error, Some(detail))
        .or_else(|| status_de::pro_error(Some(detail)).map(|(label, _)| label))
        .or_else(|| {
            let code = infer_daemon_status_error(detail)?.code;
            // The message shows the detail instead when it does not stand for the code.
            (error_code_label(code)? == message).then(|| status_de::error_code_label(code))?
        })
        .or_else(|| (message == COPY_EN.something_wrong).then_some(COPY_DE.something_wrong));
    known.map_or(message, ToOwned::to_owned)
}

/// The badge names the outcome, so the text only gives the reason.
fn refine_failure_reason(failure: RefineFailure, lang: UiLanguage) -> String {
    let reason = match lang {
        UiLanguage::En => failure.reason(),
        UiLanguage::De => status_de::refine_failure_text(failure).0,
    };
    let mut chars = reason.chars();
    chars
        .next()
        .map(|first| first.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

fn is_one_decimal_seconds(token: &str) -> bool {
    let Some((whole, frac)) = token.split_once('.') else {
        return false;
    };
    !whole.is_empty()
        && whole.bytes().all(|b| b.is_ascii_digit())
        && frac.len() == 1
        && frac.as_bytes()[0].is_ascii_digit()
}

fn parse_done_status(detail: &str) -> Option<(&'static str, Option<&str>, Option<&str>)> {
    let (feedback, mut rest) = if let Some(after) = detail.strip_prefix(PASTED) {
        (PASTED, after)
    } else if let Some(after) = detail.strip_prefix(AUDIO_PASTED) {
        (AUDIO_PASTED, after)
    } else if let Some(after) = detail.strip_prefix(AUDIO_COPIED) {
        (AUDIO_COPIED, after)
    } else {
        let after = detail.strip_prefix(COPIED)?;
        (COPIED, after)
    };

    let mut seconds = None;
    if let Some(without_unit) = rest.strip_suffix(" s") {
        if let Some((before_sep, secs_candidate)) = without_unit.rsplit_once(" · ") {
            if is_one_decimal_seconds(secs_candidate) {
                seconds = Some(secs_candidate);
                rest = before_sep;
            }
        }
    }

    let app = if rest.is_empty() {
        None
    } else {
        let app_name = rest.strip_prefix(" into ")?;
        if app_name.is_empty() {
            return None;
        }
        Some(app_name)
    };

    Some((feedback, app, seconds))
}

fn done_content(detail: &str, lang: UiLanguage) -> OverlayContent {
    let copy = overlay_copy(lang);
    if detail == TEST_COMPLETE {
        return OverlayContent {
            text: copy.test_complete.to_string(),
            badge: copy.done.to_string(),
            tone: Some(OverlayTone::Success),
            ..Default::default()
        };
    }

    if let Some(failure) = RefineFailure::from_transcribed_status(detail) {
        return OverlayContent {
            text: refine_failure_reason(failure, lang),
            badge: copy.without_ai.to_string(),
            tone: Some(OverlayTone::Warn),
            ..Default::default()
        };
    }

    let Some((feedback, app, seconds)) = parse_done_status(detail) else {
        return OverlayContent {
            badge: copy.pasted.to_string(),
            tone: Some(OverlayTone::Success),
            ..Default::default()
        };
    };

    let is_audio = feedback == AUDIO_COPIED || feedback == AUDIO_PASTED;
    OverlayContent {
        text: match app.filter(|_| feedback != AUDIO_COPIED) {
            Some(app) => format!("{} {app}", copy.into_app),
            None if is_audio => copy.audio_file.to_string(),
            None => String::new(),
        },
        badge: if feedback == COPIED || feedback == AUDIO_COPIED {
            copy.copied.to_string()
        } else {
            copy.pasted.to_string()
        },
        tone: Some(OverlayTone::Success),
        meta: seconds
            .map(|s| match lang {
                UiLanguage::En => format!("{s} s"),
                UiLanguage::De => format!("{} s", s.replace('.', ",")),
            })
            .unwrap_or_default(),
        ..Default::default()
    }
}

fn error_hint(detail: &str, lang: UiLanguage) -> String {
    match lang {
        UiLanguage::En => build_daemon_status_hint(AppState::Error, detail, 0),
        UiLanguage::De => status_de::hint(
            AppState::Error,
            Some(detail),
            infer_daemon_status_error(detail).as_ref(),
        ),
    }
}

/// Button for an error whose hint sends the user to settings; `message` comes from [`error_text`].
fn error_action(detail: &str, message: &str) -> Option<OverlayAction> {
    if [PRO_LICENSE_INVALID, PRO_QUOTA_EXHAUSTED].contains(&message) {
        return Some(OverlayAction::Settings);
    }
    let code = infer_daemon_status_error(detail)?.code;
    // The message shows the detail instead when it does not stand for the code.
    if error_code_label(code)? != message {
        return None;
    }
    match code {
        DaemonErrorCode::MissingApiKey
        | DaemonErrorCode::InvalidProvider
        | DaemonErrorCode::MicrophoneUnavailable
        | DaemonErrorCode::MissingDependency => Some(OverlayAction::Settings),
        DaemonErrorCode::MicrophonePermission => Some(OverlayAction::MicrophoneSettings),
        _ => None,
    }
}

fn error_content(detail: &str, max_chars: usize, lang: UiLanguage) -> OverlayContent {
    let copy = overlay_copy(lang);
    let warning = |badge: &str, text: String| OverlayContent {
        text,
        hint: error_hint(detail, lang),
        badge: badge.to_string(),
        tone: Some(OverlayTone::Warn),
        dismissible: true,
        ..Default::default()
    };
    let delivery_text = || {
        match lang {
            UiLanguage::En => None,
            UiLanguage::De => status_de::delivery_label(AppState::Error, Some(detail)),
        }
        .unwrap_or(detail)
        .to_string()
    };
    if [
        PASTE_FAILED_MACOS,
        PASTE_FAILED_OTHER,
        AUDIO_PASTE_FAILED_MACOS,
        AUDIO_PASTE_FAILED_OTHER,
        COPY_FAILED,
    ]
    .contains(&detail)
    {
        return warning(copy.not_pasted, delivery_text());
    }
    if detail == AUDIO_INTERRUPTED {
        return warning(copy.interrupted, delivery_text());
    }
    let button_title = |action: Option<OverlayAction>| match action {
        Some(_) => copy.settings.to_string(),
        None => String::new(),
    };
    if let Some(failure) = RefineFailure::from_audio_copied_status(detail) {
        let text = match lang {
            UiLanguage::En => detail.to_string(),
            UiLanguage::De => status_de::label(AppState::Error, Some(detail), None),
        };
        let action = matches!(
            failure,
            RefineFailure::KeyRejected
                | RefineFailure::RecordingRejected
                | RefineFailure::NotConfigured
        )
        .then_some(OverlayAction::Settings);
        return OverlayContent {
            meta: button_title(action),
            action,
            ..warning(copy.not_refined, text)
        };
    }

    let message = error_text(detail, max_chars);
    let action = error_action(detail, &message);
    OverlayContent {
        text: match lang {
            UiLanguage::En => message,
            UiLanguage::De => german_error_text(detail, message),
        },
        hint: error_hint(detail, lang),
        badge: copy.error.to_string(),
        tone: Some(OverlayTone::Error),
        dismissible: true,
        meta: button_title(action),
        action,
        ..Default::default()
    }
}

/// Map a daemon state and optional text payload to what the overlay draws in `lang`.
///
/// Payloads are always English; see `transcript_delivery` and `daemon_status_feedback`.
pub fn describe_overlay_content(
    state: AppState,
    text: Option<&str>,
    max_chars: usize,
    lang: UiLanguage,
) -> OverlayContent {
    let detail = normalize_daemon_status_text(text);
    let copy = overlay_copy(lang);
    let progress = |bars, text: &str, meta: &str| OverlayContent {
        bars,
        text: text.to_string(),
        meta: meta.to_string(),
        ..Default::default()
    };

    match state {
        AppState::Listening => progress(OverlayBarMode::Low, copy.listening, ""),
        AppState::Recording => progress(OverlayBarMode::Level, copy.recording, ""),
        AppState::Loading => progress(
            OverlayBarMode::Line,
            &loading_text(&detail, max_chars, lang),
            "",
        ),
        AppState::Transcribing if detail == SAVING_AUDIO => {
            progress(OverlayBarMode::Line, copy.saving_audio, "")
        }
        AppState::Transcribing if detail.starts_with("Downloading ") => {
            let label = match lang {
                UiLanguage::En => None,
                UiLanguage::De => status_de::download_label(&detail),
            }
            .unwrap_or(detail);
            let text = truncate_overlay_text(&ensure_progress_ellipsis(&label), max_chars);
            progress(OverlayBarMode::Line, &text, "")
        }
        AppState::Transcribing if detail.ends_with(THEN_REFINING) => {
            progress(OverlayBarMode::Phase1, copy.transcribing, copy.step_one)
        }
        AppState::Transcribing => progress(OverlayBarMode::Line, copy.transcribing, ""),
        AppState::Refining => progress(OverlayBarMode::Phase2, copy.refining, copy.step_two),
        AppState::Done => done_content(&detail, lang),
        AppState::NoSpeech => OverlayContent {
            text: copy.nothing_pasted.to_string(),
            badge: copy.no_speech.to_string(),
            tone: Some(OverlayTone::Warn),
            ..Default::default()
        },
        AppState::Error => error_content(&detail, max_chars, lang),
        AppState::Idle => OverlayContent::default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn describe_overlay_content(state: AppState, text: Option<&str>, max: usize) -> OverlayContent {
        super::describe_overlay_content(state, text, max, UiLanguage::En)
    }

    #[test]
    fn transcribing_and_refining_phases_and_done_outcomes_match_contract() {
        assert_eq!(
            transcribing_status(Some("Deepgram"), false),
            Some("Deepgram".to_string())
        );
        let marked = transcribing_status(Some("Deepgram…"), true).unwrap();
        assert_eq!(marked, "Deepgram, then refining");

        let phase1 = describe_overlay_content(AppState::Transcribing, Some(&marked), 72);
        assert_eq!(phase1.bars, OverlayBarMode::Phase1);
        assert_eq!(phase1.meta, "1 of 2");

        let phase2 = describe_overlay_content(AppState::Refining, None, 72);
        assert_eq!(phase2.bars, OverlayBarMode::Phase2);
        assert_eq!(phase2.meta, "2 of 2");

        let pasted = describe_overlay_content(
            AppState::Done,
            Some("Transcript pasted into Mail · 1.2 s"),
            72,
        );
        assert_eq!(pasted.badge, "Pasted");
        assert_eq!(pasted.text, "into Mail");
        assert_eq!(pasted.meta, "1.2 s");
        assert_eq!(pasted.tone, Some(OverlayTone::Success));
        assert!(!pasted.dismissible);

        let saving = describe_overlay_content(AppState::Transcribing, Some(SAVING_AUDIO), 72);
        assert_eq!(saving.bars, OverlayBarMode::Line);
        assert_eq!(saving.text, SAVING_AUDIO);

        let audio_copied = describe_overlay_content(AppState::Done, Some(AUDIO_COPIED), 72);
        assert_eq!(audio_copied.badge, "Copied");
        assert_eq!(audio_copied.text, "Audio file");
        assert_eq!(audio_copied.tone, Some(OverlayTone::Success));
        assert!(!audio_copied.dismissible);

        let audio_pasted =
            describe_overlay_content(AppState::Done, Some("Audio pasted into Safari"), 72);
        assert_eq!(audio_pasted.badge, "Pasted");
        assert_eq!(audio_pasted.text, "into Safari");
        assert_eq!(audio_pasted.tone, Some(OverlayTone::Success));
        assert!(!audio_pasted.dismissible);

        let audio_pasted_no_app = describe_overlay_content(AppState::Done, Some(AUDIO_PASTED), 72);
        assert_eq!(audio_pasted_no_app.badge, "Pasted");
        assert_eq!(audio_pasted_no_app.text, "Audio file");
    }

    #[test]
    fn german_overlay_translates_every_text_and_keeps_layout_and_actions() {
        let both = |state, detail: Option<&str>| {
            let en = super::describe_overlay_content(state, detail, 72, UiLanguage::En);
            let de = super::describe_overlay_content(state, detail, 72, UiLanguage::De);
            assert_eq!(
                (de.bars, de.tone, de.dismissible, de.action),
                (en.bars, en.tone, en.dismissible, en.action)
            );
            for content in [&de, &en] {
                assert_eq!(content.hint.is_empty(), !content.dismissible);
            }
            assert_eq!(de.meta.is_empty(), en.meta.is_empty());
            (de.badge, de.text, de.meta)
        };
        let cases = [
            (AppState::Listening, None, "", "Höre zu…", ""),
            (AppState::Recording, None, "", "Aufnahme läuft", ""),
            (AppState::Loading, None, "", "Wird vorbereitet…", ""),
            (
                AppState::Loading,
                Some("Loading parakeet"),
                "",
                "Lade parakeet…",
                "",
            ),
            (
                AppState::Loading,
                Some("Starting up..."),
                "",
                "PulseScribe startet…",
                "",
            ),
            (AppState::Transcribing, None, "", "Transkribiere…", ""),
            (
                AppState::Transcribing,
                Some(SAVING_AUDIO),
                "",
                "Speichere Audiodatei…",
                "",
            ),
            (
                AppState::Transcribing,
                Some("Downloading parakeet (1/3, 45%)"),
                "",
                "Lade parakeet (1/3, 45%)…",
                "",
            ),
            (
                AppState::Transcribing,
                Some("Transcribing, then refining"),
                "",
                "Transkribiere…",
                "1 von 2",
            ),
            (AppState::Refining, None, "", "Bearbeite Text…", "2 von 2"),
            (
                AppState::Done,
                Some("Transcript pasted into Mail · 1.2 s"),
                "Eingefügt",
                "in Mail",
                "1,2 s",
            ),
            (AppState::Done, Some(COPIED), "Kopiert", "", ""),
            (
                AppState::Done,
                Some(AUDIO_COPIED),
                "Kopiert",
                "Audiodatei",
                "",
            ),
            (
                AppState::Done,
                Some(TEST_COMPLETE),
                "Fertig",
                "Test abgeschlossen",
                "",
            ),
            (
                AppState::NoSpeech,
                None,
                "Keine Sprache",
                "Nichts eingefügt",
                "",
            ),
            (
                AppState::Error,
                Some(PASTE_FAILED_MACOS),
                "Nicht eingefügt",
                "Kopiert, ⌘V drücken",
                "",
            ),
            (
                AppState::Error,
                Some(AUDIO_INTERRUPTED),
                "Unterbrochen",
                "Aufnahme unterbrochen — Audio kopiert",
                "",
            ),
            (
                AppState::Error,
                Some("DEEPGRAM_API_KEY missing"),
                "Fehler",
                "API-Schlüssel fehlt",
                "Einstellungen",
            ),
            (
                AppState::Error,
                Some("Could not reach the transcription service"),
                "Fehler",
                "Transkriptionsdienst nicht erreichbar",
                "",
            ),
            (
                AppState::Error,
                None,
                "Fehler",
                "Etwas ist schiefgelaufen",
                "",
            ),
            // Unknown details are more useful than a generic German message.
            (
                AppState::Error,
                Some("custom failure"),
                "Fehler",
                "custom failure",
                "",
            ),
        ];
        for (state, detail, badge, text, meta) in cases {
            assert_eq!(
                both(state, detail),
                (badge.to_owned(), text.to_owned(), meta.to_owned()),
                "{state:?} {detail:?}"
            );
        }

        let failure = RefineFailure::Unreachable;
        assert_eq!(
            both(AppState::Done, Some(&failure.transcribed_status())),
            (
                "Ohne KI".to_owned(),
                "Server nicht erreichbar".to_owned(),
                String::new()
            )
        );
        assert_eq!(
            both(AppState::Error, Some(&failure.audio_copied_status())).1,
            "Audio kopiert: Server nicht erreichbar"
        );
    }

    #[test]
    fn german_errors_translate_every_known_code_label() {
        for code in [
            DaemonErrorCode::MissingApiKey,
            DaemonErrorCode::Busy,
            DaemonErrorCode::Timeout,
            DaemonErrorCode::InvalidProvider,
            DaemonErrorCode::InputMonitoring,
            DaemonErrorCode::AccessibilityPermission,
            DaemonErrorCode::MicrophonePermission,
            DaemonErrorCode::MicrophoneUnavailable,
            DaemonErrorCode::Connection,
            DaemonErrorCode::MissingDependency,
        ] {
            // The daemon sends the English label as detail.
            let label = error_code_label(code);
            let content =
                super::describe_overlay_content(AppState::Error, label, 72, UiLanguage::De);
            assert_eq!(
                Some(content.text.as_str()),
                status_de::error_code_label(code)
            );
        }
    }

    #[test]
    fn errors_have_a_button_if_settings_can_fix_them() {
        let action = |detail: &str| {
            let content = describe_overlay_content(AppState::Error, Some(detail), 72);
            assert_eq!(content.action.is_some(), content.meta == "Settings");
            content.action
        };
        for (code, expected) in [
            (
                DaemonErrorCode::InvalidProvider,
                Some(OverlayAction::Settings),
            ),
            (
                DaemonErrorCode::MissingDependency,
                Some(OverlayAction::Settings),
            ),
            (
                DaemonErrorCode::MicrophonePermission,
                Some(OverlayAction::MicrophoneSettings),
            ),
            (DaemonErrorCode::Connection, None),
            (DaemonErrorCode::Timeout, None),
            (DaemonErrorCode::Busy, None),
        ] {
            assert_eq!(
                action(error_code_label(code).unwrap()),
                expected,
                "{code:?}"
            );
        }
        for failure in RefineFailure::ALL {
            let expected = matches!(
                failure,
                RefineFailure::KeyRejected
                    | RefineFailure::RecordingRejected
                    | RefineFailure::NotConfigured
            )
            .then_some(OverlayAction::Settings);
            assert_eq!(
                action(&failure.audio_copied_status()),
                expected,
                "{failure:?}"
            );
        }
        assert_eq!(action("custom failure"), None);
        assert_eq!(action(PASTE_FAILED_MACOS), None);
    }

    #[test]
    fn errors_offer_settings_link_and_handle_delivery_failures() {
        let missing_key =
            describe_overlay_content(AppState::Error, Some("DEEPGRAM_API_KEY missing"), 72);
        assert_eq!(missing_key.badge, "Error");
        assert_eq!(missing_key.text, "Missing API key");
        assert_eq!(missing_key.meta, "Settings");
        assert_eq!(missing_key.action, Some(OverlayAction::Settings));
        assert!(missing_key.dismissible);
        assert_eq!(
            missing_key.hint,
            "Add the required key in Setup & Settings, then try again."
        );
        let german = super::describe_overlay_content(
            AppState::Error,
            Some("DEEPGRAM_API_KEY missing"),
            72,
            UiLanguage::De,
        );
        assert_eq!(
            german.hint,
            "API-Schlüssel in den Einstellungen hinterlegen und erneut versuchen."
        );

        let paste_fail = describe_overlay_content(AppState::Error, Some(PASTE_FAILED_MACOS), 72);
        assert_eq!(paste_fail.badge, "Not pasted");
        assert_eq!(paste_fail.tone, Some(OverlayTone::Warn));
        assert!(paste_fail.dismissible);
        assert_eq!(paste_fail.action, None);

        let audio_paste_fail =
            describe_overlay_content(AppState::Error, Some(AUDIO_PASTE_FAILED_MACOS), 72);
        assert_eq!(audio_paste_fail.badge, "Not pasted");
        assert_eq!(audio_paste_fail.text, AUDIO_PASTE_FAILED_MACOS);
        assert_eq!(audio_paste_fail.tone, Some(OverlayTone::Warn));
        assert!(audio_paste_fail.dismissible);
        assert_eq!(audio_paste_fail.action, None);

        let interrupted = describe_overlay_content(AppState::Error, Some(AUDIO_INTERRUPTED), 72);
        assert_eq!(interrupted.badge, "Interrupted");
        assert_eq!(interrupted.text, AUDIO_INTERRUPTED);
        assert_eq!(interrupted.tone, Some(OverlayTone::Warn));

        for failure in RefineFailure::ALL {
            let copied = failure.audio_copied_status();
            let content = describe_overlay_content(AppState::Error, Some(&copied), 72);
            assert_eq!(content.badge, "Not refined");
            assert_eq!(content.text, copied);
            assert_eq!(content.hint, failure.hint());

            let transcribed = failure.transcribed_status();
            let content = describe_overlay_content(AppState::Done, Some(&transcribed), 72);
            assert_eq!(content.badge, "Without AI");
            assert!(content.text.eq_ignore_ascii_case(failure.reason()));
            assert_eq!(content.tone, Some(OverlayTone::Warn));
        }

        let audio_copy_fail = describe_overlay_content(
            AppState::Error,
            Some(crate::transcript_delivery::AUDIO_COPY_FAILED),
            72,
        );
        assert_eq!(audio_copy_fail.badge, "Error");
        assert_eq!(
            audio_copy_fail.text,
            crate::transcript_delivery::AUDIO_COPY_FAILED
        );
        assert_eq!(audio_copy_fail.action, None);

        let prefixed = describe_overlay_content(AppState::Error, Some("Error: custom failure"), 72);
        assert_eq!(prefixed.text, "custom failure");

        let pro_license = describe_overlay_content(AppState::Error, Some(PRO_LICENSE_INVALID), 72);
        assert_eq!(pro_license.text, PRO_LICENSE_INVALID);
        assert_eq!(pro_license.action, Some(OverlayAction::Settings));
        let pro_quota = describe_overlay_content(AppState::Error, Some(PRO_QUOTA_EXHAUSTED), 72);
        assert_eq!(pro_quota.text, PRO_QUOTA_EXHAUSTED);
        assert_eq!(pro_quota.action, Some(OverlayAction::Settings));
    }
}
