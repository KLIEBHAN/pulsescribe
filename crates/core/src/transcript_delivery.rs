//! Transcript delivery outcomes, status formatting, and last-transcript recovery.
//!
//! Mirrors `utils/transcript_delivery.py` while keeping clipboard/paste OS actions
//! behind the `TranscriptClipboardBackend` trait boundary.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use serde::{Deserialize, Serialize};

use crate::preferences::PreferencesStore;

pub const PASTED: &str = "Transcript pasted";
pub const COPIED: &str = "Copied to clipboard";
/// DONE payload when a recording is copied as an audio file instead of transcribed.
pub const AUDIO_COPIED: &str = "Audio copied to clipboard";
/// DONE payload when a recorded audio file is auto-pasted into the focused app.
pub const AUDIO_PASTED: &str = "Audio pasted";
/// DONE payload of onboarding test runs (nothing pasted).
pub const TEST_COMPLETE: &str = "Test complete";
pub const PASTE_FAILED_MACOS: &str = "Copied — press ⌘V";
pub const PASTE_FAILED_OTHER: &str = "Copied — press Ctrl+V";
pub const AUDIO_PASTE_FAILED_MACOS: &str = "Audio copied — press ⌘V";
pub const AUDIO_PASTE_FAILED_OTHER: &str = "Audio copied — press Ctrl+V";
#[cfg(target_os = "macos")]
pub const PASTE_FAILED: &str = PASTE_FAILED_MACOS;
#[cfg(not(target_os = "macos"))]
pub const PASTE_FAILED: &str = PASTE_FAILED_OTHER;
pub const COPY_FAILED: &str = "Copy failed — use Copy Last Transcript";
pub const AUDIO_COPY_FAILED: &str = "Could not copy audio file";
/// ERROR payload when capture ended unexpectedly but the audio so far was copied.
pub const AUDIO_INTERRUPTED: &str = "Recording interrupted — audio copied";

pub const PASTE_FAILED_HINT: &str =
    "Paste manually, or choose Copy Last Transcript to copy it again.";
pub const AUDIO_PASTE_FAILED_HINT: &str =
    "Paste manually into the target app; the audio stays on the clipboard.";
pub const COPY_FAILED_HINT: &str = "Choose Copy Last Transcript in the menu to try copying again.";
pub const AUDIO_COPY_FAILED_HINT: &str = "Try recording again to copy the audio file.";
pub const AUDIO_INTERRUPTED_HINT: &str =
    "Everything recorded before the interruption is on the clipboard; paste it manually.";

/// DONE payload prefix, followed by a [`RefineFailure::reason`].
const TRANSCRIBED_WITHOUT_AI_PREFIX: &str = "Transcribed without AI: ";
/// ERROR payload prefix, followed by a [`RefineFailure::reason`].
const AUDIO_COPIED_WITHOUT_AI_PREFIX: &str = "Audio copied: ";

/// Why the refine model returned no text for a recording.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefineFailure {
    Unreachable,
    TimedOut,
    KeyRejected,
    LimitReached,
    RecordingRejected,
    NoAnswer,
    NotConfigured,
    Unexpected,
}

impl RefineFailure {
    pub const ALL: [Self; 8] = [
        Self::Unreachable,
        Self::TimedOut,
        Self::KeyRejected,
        Self::LimitReached,
        Self::RecordingRejected,
        Self::NoAnswer,
        Self::NotConfigured,
        Self::Unexpected,
    ];

    /// Short English reason; the UI maps it to other languages (`ui/i18n.js`, `tray.rs`).
    pub const fn reason(self) -> &'static str {
        match self {
            Self::Unreachable => "server unreachable",
            Self::TimedOut => "server too slow",
            Self::KeyRejected => "API key rejected",
            Self::LimitReached => "usage limit reached",
            Self::RecordingRejected => "model rejected the recording",
            Self::NoAnswer => "no usable answer",
            Self::NotConfigured => "setup incomplete",
            Self::Unexpected => "unexpected error",
        }
    }

    /// What the user can do about it.
    pub const fn hint(self) -> &'static str {
        match self {
            Self::Unreachable => "Check the network connection to the refinement server.",
            Self::TimedOut => "The refinement server took too long. Try again later.",
            Self::KeyRejected => "Check the refinement server's API key in Settings.",
            Self::LimitReached => "The AI model's usage limit is reached. Try again later.",
            Self::RecordingRejected => {
                "The model must support audio and the reasoning effort. Check the server URL."
            }
            Self::NoAnswer => "The model declined or stopped early. Try recording again.",
            Self::NotConfigured => "Set refinement provider, server URL, and model in Settings.",
            Self::Unexpected => "Try again. Details are in the log.",
        }
    }

    /// DONE payload when the recording was transcribed by the configured provider instead.
    pub fn transcribed_status(self) -> String {
        format!("{TRANSCRIBED_WITHOUT_AI_PREFIX}{}", self.reason())
    }

    /// ERROR payload when the recording was copied as a file instead.
    pub fn audio_copied_status(self) -> String {
        format!("{AUDIO_COPIED_WITHOUT_AI_PREFIX}{}", self.reason())
    }

    /// Parse a [`Self::transcribed_status`] payload.
    pub fn from_transcribed_status(status: &str) -> Option<Self> {
        Self::from_reason(status.strip_prefix(TRANSCRIBED_WITHOUT_AI_PREFIX)?)
    }

    /// Parse an [`Self::audio_copied_status`] payload.
    pub fn from_audio_copied_status(status: &str) -> Option<Self> {
        Self::from_reason(status.strip_prefix(AUDIO_COPIED_WITHOUT_AI_PREFIX)?)
    }

    fn from_reason(reason: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|f| f.reason() == reason)
    }
}

pub const NO_TRANSCRIPT_TO_COPY: &str = "No transcript to copy yet.";
pub const LAST_TRANSCRIPT_COPIED: &str = "Last transcript copied.";
pub const COULD_NOT_COPY: &str = "Could not copy. Try again.";

/// Platform-appropriate paste-failed message (`⌘V` on macOS, `Ctrl+V` elsewhere).
pub const fn paste_failed_message(is_macos: bool) -> &'static str {
    if is_macos {
        PASTE_FAILED_MACOS
    } else {
        PASTE_FAILED_OTHER
    }
}

/// Platform-appropriate audio auto-paste fallback message (`⌘V` on macOS, `Ctrl+V` elsewhere).
pub const fn audio_paste_failed_message(is_macos: bool) -> &'static str {
    if is_macos {
        AUDIO_PASTE_FAILED_MACOS
    } else {
        AUDIO_PASTE_FAILED_OTHER
    }
}

/// Optional recovery hint shown beside a delivery failure status.
pub fn delivery_hint(feedback: &str) -> Option<&'static str> {
    if feedback == PASTE_FAILED_MACOS || feedback == PASTE_FAILED_OTHER {
        Some(PASTE_FAILED_HINT)
    } else if feedback == AUDIO_PASTE_FAILED_MACOS || feedback == AUDIO_PASTE_FAILED_OTHER {
        Some(AUDIO_PASTE_FAILED_HINT)
    } else if feedback == COPY_FAILED {
        Some(COPY_FAILED_HINT)
    } else if feedback == AUDIO_COPY_FAILED {
        Some(AUDIO_COPY_FAILED_HINT)
    } else if feedback == AUDIO_INTERRUPTED {
        Some(AUDIO_INTERRUPTED_HINT)
    } else {
        RefineFailure::from_audio_copied_status(feedback).map(RefineFailure::hint)
    }
}

/// Format the DONE payload combining delivery feedback, target app (only for pastes),
/// and optional non-negative transcription duration (e.g. `"Transcript pasted into Mail · 1.2 s"`).
pub fn done_status(feedback: &str, app: Option<&str>, seconds: Option<f64>) -> String {
    let mut text = String::from(feedback);
    if let Some(app_name) = app.filter(|s| !s.is_empty()) {
        if feedback == PASTED || feedback == AUDIO_PASTED {
            text.push_str(" into ");
            text.push_str(app_name);
        }
    }
    if let Some(secs) = seconds.filter(|s| s.is_finite() && *s >= 0.0) {
        let normalized = if secs == 0.0 { 0.0 } else { secs };
        text.push_str(&format!(" · {normalized:.1} s"));
    }
    text
}

/// Evaluate whether `PULSESCRIBE_SHOW_RTF` enables showing transcription duration.
///
/// Mirrors `utils/transcript_delivery.py:transcription_time_enabled` (`value.lower() in ("true", "1", "yes", "on")`).
pub fn transcription_time_enabled_from_value(value: Option<&str>) -> bool {
    value.is_some_and(|raw| {
        matches!(
            raw.to_ascii_lowercase().as_str(),
            "true" | "1" | "yes" | "on"
        )
    })
}

/// Read `PULSESCRIBE_SHOW_RTF` from `PreferencesStore` and return whether DONE shows duration.
pub fn transcription_time_enabled(store: &PreferencesStore) -> bool {
    let raw = store.get_env_setting("PULSESCRIBE_SHOW_RTF");
    transcription_time_enabled_from_value(raw.as_deref())
}

/// Result of copying and attempting to auto-paste a filesystem file from the OS clipboard.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FilePasteResult {
    /// File was copied to the clipboard and the platform paste shortcut was emitted.
    Pasted { change_token: Option<u64> },
    /// File was copied to the clipboard, but emitting `Cmd+V` / `Ctrl+V` failed.
    /// The file remains on the clipboard so the user can paste it manually.
    CopiedOnly {
        change_token: Option<u64>,
        error: String,
    },
    /// File was copied to the clipboard, but cancellation arrived before emitting the shortcut.
    /// Callers still receive `change_token` so the file stays tracked for cleanup.
    Cancelled { change_token: Option<u64> },
}

/// OS adapter boundary for pasting and copying transcripts and recorded audio files.
pub trait TranscriptClipboardBackend {
    fn paste_transcript(&mut self, text: &str) -> bool;
    fn copy_transcript(&mut self, text: &str) -> bool;

    /// Copy a filesystem file onto the OS clipboard as a native file object (not a path string).
    ///
    /// Returns `Ok(Some(token))` with the OS clipboard change token immediately after writing
    /// when change tracking is supported, `Ok(None)` when copied without change tracking, or
    /// `Err(reason)` if the write failed.
    fn copy_file(&mut self, _path: &Path) -> Result<Option<u64>, String> {
        Err("File clipboard copy is not supported on this platform".to_owned())
    }

    /// Copy a filesystem file onto the OS clipboard and emit the platform paste shortcut
    /// without restoring previous clipboard contents (so target apps can finish reading the file).
    ///
    /// When `cancel_flag` becomes `true` after copying, implementations skip emitting the paste
    /// shortcut and return [`FilePasteResult::Cancelled`].
    fn paste_file(
        &mut self,
        path: &Path,
        cancel_flag: Option<&AtomicBool>,
    ) -> Result<FilePasteResult, String> {
        let change_token = self.copy_file(path)?;
        if cancel_flag.is_some_and(|flag| flag.load(Ordering::Acquire)) {
            return Ok(FilePasteResult::Cancelled { change_token });
        }
        Ok(FilePasteResult::CopiedOnly {
            change_token,
            error: "Auto-paste for files is not supported on this platform".to_owned(),
        })
    }

    /// Query the current OS clipboard change token without reading clipboard contents.
    fn clipboard_change_token(&self) -> Option<u64> {
        None
    }

    /// Return the filesystem path of a single file currently on the OS clipboard (`Ok(None)` when
    /// empty/non-file, `Err` if reading failed so callers fail closed instead of assuming empty).
    fn read_file(&self) -> Result<Option<PathBuf>, String> {
        Ok(None)
    }
}

/// Result of `TranscriptDelivery::deliver`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeliveryOutcome {
    pub ok: bool,
    pub feedback: String,
}

/// Session-only tracker for the last normal dictation and its clipboard recovery.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TranscriptDelivery {
    text: String,
    is_macos: bool,
}

impl Default for TranscriptDelivery {
    fn default() -> Self {
        Self::new()
    }
}

impl TranscriptDelivery {
    pub fn new() -> Self {
        Self::for_platform(cfg!(target_os = "macos"))
    }

    pub fn for_platform(is_macos: bool) -> Self {
        Self {
            text: String::new(),
            is_macos,
        }
    }

    /// Last transcript handed to `deliver`, kept independent of clipboard restoration.
    pub fn last_text(&self) -> &str {
        &self.text
    }

    /// Record a transcript produced outside live dictation (e.g., audio-file transcription)
    /// so "Copy Last Transcript" recovers it without triggering clipboard or auto-paste.
    pub fn record_last(&mut self, text: impl Into<String>) {
        let candidate = text.into();
        if !candidate.trim().is_empty() {
            self.text = candidate;
        }
    }

    /// Store `text` and attempt auto-paste (with clipboard fallback) or copy-only delivery.
    pub fn deliver<B: TranscriptClipboardBackend>(
        &mut self,
        text: &str,
        auto_paste: bool,
        backend: &mut B,
    ) -> DeliveryOutcome {
        self.text = text.to_string();
        if auto_paste && backend.paste_transcript(text) {
            return DeliveryOutcome {
                ok: true,
                feedback: PASTED.to_string(),
            };
        }
        if backend.copy_transcript(text) {
            return if auto_paste {
                DeliveryOutcome {
                    ok: false,
                    feedback: paste_failed_message(self.is_macos).to_string(),
                }
            } else {
                DeliveryOutcome {
                    ok: true,
                    feedback: COPIED.to_string(),
                }
            };
        }
        DeliveryOutcome {
            ok: false,
            feedback: COPY_FAILED.to_string(),
        }
    }

    /// Explicitly copy the last stored transcript without auto-paste.
    pub fn copy_last<B: TranscriptClipboardBackend>(&self, backend: &mut B) -> &'static str {
        if self.text.is_empty() {
            return NO_TRANSCRIPT_TO_COPY;
        }
        if backend.copy_transcript(&self.text) {
            LAST_TRANSCRIPT_COPIED
        } else {
            COULD_NOT_COPY
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct FakeBackend {
        paste_ok: bool,
        copy_ok: bool,
        pasted: Vec<String>,
        copied: Vec<String>,
    }

    impl TranscriptClipboardBackend for FakeBackend {
        fn paste_transcript(&mut self, text: &str) -> bool {
            self.pasted.push(text.to_string());
            self.paste_ok
        }

        fn copy_transcript(&mut self, text: &str) -> bool {
            self.copied.push(text.to_string());
            self.copy_ok
        }
    }

    #[test]
    fn done_status_appends_app_only_for_paste_and_handles_durations() {
        assert_eq!(
            done_status(PASTED, Some("Mail"), Some(1.24)),
            "Transcript pasted into Mail · 1.2 s"
        );
        assert_eq!(
            done_status(AUDIO_PASTED, Some("Safari"), None),
            "Audio pasted into Safari"
        );
        assert_eq!(
            done_status(COPIED, Some("Mail"), Some(1.25)),
            "Copied to clipboard · 1.2 s"
        );
        assert_eq!(
            done_status(TEST_COMPLETE, Some("Mail"), Some(-0.1)),
            "Test complete"
        );
        assert_eq!(
            done_status(PASTED, None, Some(f64::NAN)),
            "Transcript pasted"
        );
        assert_eq!(
            done_status(PASTED, None, Some(f64::INFINITY)),
            "Transcript pasted"
        );
        assert_eq!(
            done_status(PASTED, None, Some(-0.0)),
            "Transcript pasted · 0.0 s"
        );
    }

    #[test]
    fn delivery_falls_back_to_copy_and_retains_last_text() {
        let mut delivery = TranscriptDelivery::for_platform(true);
        let mut backend = FakeBackend {
            paste_ok: false,
            copy_ok: true,
            pasted: Vec::new(),
            copied: Vec::new(),
        };

        assert_eq!(delivery.copy_last(&mut backend), NO_TRANSCRIPT_TO_COPY);

        let outcome = delivery.deliver("Hello", true, &mut backend);
        assert!(!outcome.ok);
        assert_eq!(outcome.feedback, PASTE_FAILED_MACOS);
        assert_eq!(delivery_hint(&outcome.feedback), Some(PASTE_FAILED_HINT));
        assert_eq!(delivery.last_text(), "Hello");
        assert_eq!(delivery.copy_last(&mut backend), LAST_TRANSCRIPT_COPIED);

        backend.copy_ok = false;
        let failed = delivery.deliver("World", false, &mut backend);
        assert!(!failed.ok);
        assert_eq!(failed.feedback, COPY_FAILED);
        assert_eq!(delivery_hint(&failed.feedback), Some(COPY_FAILED_HINT));
        assert_eq!(delivery.copy_last(&mut backend), COULD_NOT_COPY);

        assert_eq!(audio_paste_failed_message(true), AUDIO_PASTE_FAILED_MACOS);
        assert_eq!(audio_paste_failed_message(false), AUDIO_PASTE_FAILED_OTHER);
        assert_eq!(
            delivery_hint(AUDIO_PASTE_FAILED_MACOS),
            Some(AUDIO_PASTE_FAILED_HINT)
        );
        assert_eq!(
            delivery_hint(AUDIO_PASTE_FAILED_OTHER),
            Some(AUDIO_PASTE_FAILED_HINT)
        );
        assert!(!AUDIO_PASTE_FAILED_HINT.contains("Copy Last Transcript"));
    }
}
