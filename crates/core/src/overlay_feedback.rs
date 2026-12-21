//! Toolkit-independent overlay content view-model per daemon state.
//!
//! Mirrors `ui/overlay_feedback.py`: maps daemon states and status payloads into
//! a single `OverlayContent` frame specifying bar mode, outcome badge, text,
//! right-aligned meta, clickable action, and dismissibility.

use serde::{Deserialize, Serialize};

use crate::daemon_status_feedback::{
    build_daemon_status_label, normalize_daemon_status_text, PRO_LICENSE_INVALID,
};
use crate::overlay_style::{OverlayAction, OverlayBarMode, OverlayTone};
use crate::state::AppState;
use crate::transcript_delivery::{
    RefineFailure, AUDIO_COPIED, AUDIO_INTERRUPTED, AUDIO_PASTED, AUDIO_PASTE_FAILED_MACOS,
    AUDIO_PASTE_FAILED_OTHER, COPIED, COPY_FAILED, PASTED, PASTE_FAILED_MACOS, PASTE_FAILED_OTHER,
    TEST_COMPLETE,
};

/// How long daemons keep `AppState::Error` before returning to `Idle`.
pub const ERROR_FEEDBACK_SECONDS: f64 = 4.0;
pub const NO_SPEECH_TEXT: &str = "Nothing was pasted";
pub const PASTED_BADGE: &str = "Pasted";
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

const SETTINGS_ERROR_LABELS: [&str; 2] = ["missing api key", "microphone unavailable"];

/// Default overlay copy per active progress state.
pub const fn overlay_state_text(state: AppState) -> Option<&'static str> {
    match state {
        AppState::Listening => Some("Listening…"),
        AppState::Recording => Some("Recording"),
        AppState::Transcribing => Some("Transcribing…"),
        AppState::Refining => Some("Refining…"),
        AppState::Loading => Some("Preparing…"),
        _ => None,
    }
}

/// Whether the overlay meta zone shows the local 1 Hz recording clock (`m:ss`).
pub const fn is_recording_clock_state(state: AppState) -> bool {
    matches!(state, AppState::Listening | AppState::Recording)
}

/// One overlay frame: bar mode, optional outcome badge, text, meta, and action.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OverlayContent {
    pub bars: OverlayBarMode,
    pub text: String,
    pub emphasized: bool,
    pub badge: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tone: Option<OverlayTone>,
    pub dismissible: bool,
    pub meta: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<OverlayAction>,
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

fn loading_text(detail: &str, max_chars: usize) -> String {
    let default_loading = overlay_state_text(AppState::Loading).unwrap_or("Preparing…");
    if detail.is_empty() {
        return default_loading.to_string();
    }
    let mut label = build_daemon_status_label(AppState::Loading, detail, true, max_chars);
    if label.is_empty() {
        label = default_loading.to_string();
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
        return "Something went wrong".to_string();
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

fn done_content(detail: &str) -> OverlayContent {
    if detail == TEST_COMPLETE {
        return OverlayContent {
            text: TEST_COMPLETE.to_string(),
            badge: "Done".to_string(),
            tone: Some(OverlayTone::Success),
            ..Default::default()
        };
    }

    if RefineFailure::from_transcribed_status(detail).is_some() {
        return OverlayContent {
            text: detail.to_string(),
            badge: "Without AI".to_string(),
            tone: Some(OverlayTone::Warn),
            ..Default::default()
        };
    }

    let Some((feedback, app, seconds)) = parse_done_status(detail) else {
        return OverlayContent {
            badge: PASTED_BADGE.to_string(),
            tone: Some(OverlayTone::Success),
            ..Default::default()
        };
    };

    OverlayContent {
        text: if feedback == AUDIO_COPIED {
            "Audio file".to_string()
        } else if feedback == AUDIO_PASTED {
            app.map(|a| format!("into {a}"))
                .unwrap_or_else(|| "Audio file".to_string())
        } else {
            app.map(|a| format!("into {a}")).unwrap_or_default()
        },
        badge: if feedback == COPIED || feedback == AUDIO_COPIED {
            "Copied".to_string()
        } else {
            PASTED_BADGE.to_string()
        },
        tone: Some(OverlayTone::Success),
        meta: seconds.map(|s| format!("{s} s")).unwrap_or_default(),
        ..Default::default()
    }
}

/// Map a daemon state and optional text payload to what the overlay draws.
pub fn describe_overlay_content(
    state: AppState,
    text: Option<&str>,
    max_chars: usize,
) -> OverlayContent {
    let detail = normalize_daemon_status_text(text);

    match state {
        AppState::Recording => OverlayContent {
            bars: OverlayBarMode::Level,
            text: overlay_state_text(AppState::Recording)
                .unwrap_or("Recording")
                .to_string(),
            emphasized: true,
            ..Default::default()
        },
        AppState::Loading => OverlayContent {
            bars: OverlayBarMode::Line,
            text: loading_text(&detail, max_chars),
            ..Default::default()
        },
        AppState::Transcribing if detail == SAVING_AUDIO => OverlayContent {
            bars: OverlayBarMode::Line,
            text: SAVING_AUDIO.to_string(),
            ..Default::default()
        },
        AppState::Transcribing if detail.starts_with("Downloading ") => OverlayContent {
            bars: OverlayBarMode::Line,
            text: truncate_overlay_text(&ensure_progress_ellipsis(&detail), max_chars),
            ..Default::default()
        },
        AppState::Transcribing if detail.ends_with(THEN_REFINING) => OverlayContent {
            bars: OverlayBarMode::Phase1,
            text: overlay_state_text(AppState::Transcribing)
                .unwrap_or("Transcribing…")
                .to_string(),
            meta: "1 of 2".to_string(),
            ..Default::default()
        },
        AppState::Refining => OverlayContent {
            bars: OverlayBarMode::Phase2,
            text: overlay_state_text(AppState::Refining)
                .unwrap_or("Refining…")
                .to_string(),
            meta: "2 of 2".to_string(),
            ..Default::default()
        },
        AppState::Listening => OverlayContent {
            bars: OverlayBarMode::Low,
            text: overlay_state_text(AppState::Listening)
                .unwrap_or("Listening…")
                .to_string(),
            ..Default::default()
        },
        AppState::Transcribing => OverlayContent {
            bars: OverlayBarMode::Line,
            text: overlay_state_text(AppState::Transcribing)
                .unwrap_or("Transcribing…")
                .to_string(),
            ..Default::default()
        },
        AppState::Done => done_content(&detail),
        AppState::NoSpeech => OverlayContent {
            text: NO_SPEECH_TEXT.to_string(),
            badge: "No speech".to_string(),
            tone: Some(OverlayTone::Warn),
            ..Default::default()
        },
        AppState::Error => {
            if detail == PASTE_FAILED_MACOS
                || detail == PASTE_FAILED_OTHER
                || detail == AUDIO_PASTE_FAILED_MACOS
                || detail == AUDIO_PASTE_FAILED_OTHER
                || detail == COPY_FAILED
            {
                return OverlayContent {
                    text: detail,
                    badge: "Not pasted".to_string(),
                    tone: Some(OverlayTone::Warn),
                    dismissible: true,
                    ..Default::default()
                };
            }
            if detail == AUDIO_INTERRUPTED {
                return OverlayContent {
                    text: detail,
                    badge: "Interrupted".to_string(),
                    tone: Some(OverlayTone::Warn),
                    dismissible: true,
                    ..Default::default()
                };
            }
            if RefineFailure::from_audio_copied_status(&detail).is_some() {
                return OverlayContent {
                    text: detail,
                    badge: "Not refined".to_string(),
                    tone: Some(OverlayTone::Warn),
                    dismissible: true,
                    ..Default::default()
                };
            }
            let message = error_text(&detail, max_chars);
            let offers_settings = SETTINGS_ERROR_LABELS.contains(&message.to_lowercase().as_str())
                || message == PRO_LICENSE_INVALID;
            OverlayContent {
                text: message,
                badge: "Error".to_string(),
                tone: Some(OverlayTone::Error),
                dismissible: true,
                meta: if offers_settings {
                    "Settings".to_string()
                } else {
                    String::new()
                },
                action: offers_settings.then_some(OverlayAction::Settings),
                ..Default::default()
            }
        }
        AppState::Idle => OverlayContent::default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::daemon_status_feedback::PRO_QUOTA_EXHAUSTED;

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
    fn errors_offer_settings_link_and_handle_delivery_failures() {
        let missing_key =
            describe_overlay_content(AppState::Error, Some("DEEPGRAM_API_KEY missing"), 72);
        assert_eq!(missing_key.badge, "Error");
        assert_eq!(missing_key.text, "Missing API key");
        assert_eq!(missing_key.meta, "Settings");
        assert_eq!(missing_key.action, Some(OverlayAction::Settings));
        assert!(missing_key.dismissible);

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

            let transcribed = failure.transcribed_status();
            let content = describe_overlay_content(AppState::Done, Some(&transcribed), 72);
            assert_eq!(content.badge, "Without AI");
            assert_eq!(content.text, transcribed);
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
        assert_eq!(pro_quota.action, None);
    }
}
