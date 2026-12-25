//! Cross-platform dictation daemon core for PulseScribe (ADR-003).
//!
//! Unifies macOS and Windows daemon configuration, event bus, lifecycle state machine,
//! platform adapter bundle, async runtime actor, and live audio/provider dictation backend
//! into one platform-agnostic crate.

mod clipboard_audio;
mod config;
mod events;
mod live_backend;
mod local_preview;
mod platform_bundle;
mod runtime;
mod state_machine;

pub use clipboard_audio::{
    cleanup_orphaned_clipboard_audio_files, clipboard_audio_dir_for_config,
    create_clipboard_audio_wav_writer,
};
pub use config::{
    DaemonConfig, DaemonMode, DaemonTimings, LocalPreviewMode, RecordingMode, RedactedEnv,
};
pub use events::DaemonEvent;
pub use live_backend::{
    effective_model_name, AudioSource, AudioSourceFactory, FileTranscriptionError,
    FileTranscriptionProgress, FileTranscriptionResult, LiveDictationBackend, LocalPreloadObserver,
    LocalTranscriber, LocalTranscriptionRequest, ProviderEndpoints,
};
pub use platform_bundle::{DaemonPlatform, NoopHotkeyBackend};
pub use runtime::{
    ActiveSession, DaemonHandle, DaemonRuntime, DaemonRuntimeOptions, DictationBackend,
    HotkeyCaptureStart, PipelineEvent,
};
pub use state_machine::AudioFallback;
