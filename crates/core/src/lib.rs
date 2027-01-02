//! Platform-independent domain logic and `~/.pulsescribe/` contracts for PulseScribe.
//!
//! This crate intentionally contains no OS or UI bindings so every module can be
//! tested identically on macOS, Windows, and Linux.

pub mod animation;
pub mod atomic_io;
pub mod daemon_status_feedback;
pub mod env;
pub mod history;
pub mod hold_state;
pub mod hotkey;
pub mod onboarding;
pub mod overlay_feedback;
pub mod overlay_style;
pub mod overlay_text;
pub mod paths;
pub mod preferences;
pub mod prompts;
pub mod recordings;
pub mod state;
pub mod status_de;
pub mod sync;
pub mod transcript_delivery;
pub mod ui_language;
pub mod user_file;
pub mod vocabulary;
pub mod vocabulary_correction;

pub use history::{HistoryStore, TranscriptEntry};
pub use hold_state::HoldHotkeyState;
pub use hotkey::{
    CarbonHotkey, HotkeyValidationContext, HotkeyValidationLevel, HotkeyValidationResult,
};
pub use preferences::{HotkeyKind, PreferencesStore};
pub use prompts::PromptsStore;
pub use state::{AppState, DaemonErrorCode, DaemonStatusError};
pub use sync::{lock_unpoisoned, read_unpoisoned, write_unpoisoned};
pub use transcript_delivery::{
    DeliveryOutcome, FilePasteResult, TranscriptClipboardBackend, TranscriptDelivery,
};
pub use ui_language::{
    load_ui_language_pref, normalize_ui_language_pref, resolve_ui_language, UiLanguage,
};
pub use vocabulary::VocabularyStore;
pub use vocabulary_correction::apply_vocabulary_corrections;
