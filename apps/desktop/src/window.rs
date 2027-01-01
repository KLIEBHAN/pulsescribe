//! Lazy WebView window lifecycle manager keeping idle memory at 0 WebViews.

#[cfg(target_os = "macos")]
use std::path::PathBuf;

use pulsescribe_core::{load_ui_language_pref, UiLanguage};
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, WebviewUrl, WebviewWindowBuilder};

use crate::state::DesktopState;

/// Singleton window label for PulseScribe's on-demand Settings / Onboarding WebView.
pub const MAIN_WINDOW_LABEL: &str = "main";

/// Singleton window label for PulseScribe's on-demand Audio File Transcription popup.
pub const TRANSCRIBE_WINDOW_LABEL: &str = "transcribe";

/// Event name pushed to the lazy WebView when an already-open window should switch views.
pub const NAVIGATE_EVENT: &str = "pulsescribe://navigate";

/// Asks the WebView to confirm closing, because it reported unsaved changes.
pub const CONFIRM_CLOSE_EVENT: &str = "pulsescribe://confirm-close";

/// Event name pushed to the lazy WebView for live daemon status/transcript/audio updates.
pub const DAEMON_EVENT: &str = "pulsescribe://daemon-event";

/// Tells the WebView that an audio file added a transcript to the history. Dictations report it with
/// [`DAEMON_EVENT`].
pub const HISTORY_CHANGED_EVENT: &str = "pulsescribe://history-changed";

/// Event name pushed to the lazy WebView during local model downloads.
pub const MODEL_DOWNLOAD_PROGRESS_EVENT: &str = "pulsescribe://model-download-progress";

/// Event name pushed to the lazy WebView when a local model download finishes or fails.
pub const MODEL_DOWNLOAD_FINISHED_EVENT: &str = "pulsescribe://model-download-finished";

/// Event name pushed to the lazy WebView whenever in-app updater state changes.
pub const UPDATE_STATE_EVENT: &str = "pulsescribe://update-state";

/// Event name pushed to the Audio File Transcription popup with live stage/download progress.
pub const FILE_TRANSCRIPTION_PROGRESS_EVENT: &str = "pulsescribe://file-transcription-progress";

/// Tells an open Audio File Transcription popup to pick up a file opened from Finder.
#[cfg(target_os = "macos")]
pub const AUDIO_FILE_OPENED_EVENT: &str = "pulsescribe://audio-file-opened";

/// Event name pushed to the Audio File Transcription popup when settings, theme, or UI language change.
pub const TRANSCRIBE_CONTEXT_CHANGED_EVENT: &str = "pulsescribe://transcribe-context-changed";

/// Open the lazy Settings/Onboarding WebView on `route`, or focus & navigate the existing window.
///
/// Closing the window lets Tauri destroy the WebView completely while `RunEvent::ExitRequested`
/// keeps the background daemon, tray icon, and native overlay running with 0 MB WebView overhead.
pub fn open_or_focus_window(app: &AppHandle, route: &str) -> Result<(), String> {
    let normalized = normalize_route(route);
    if let Some(state) = app.try_state::<DesktopState>() {
        state.set_pending_route(normalized);
    }

    if let Some(window) = app.get_webview_window(MAIN_WINDOW_LABEL) {
        let _ = window.emit(NAVIGATE_EVENT, normalized);
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
        return Ok(());
    }

    let window =
        WebviewWindowBuilder::new(app, MAIN_WINDOW_LABEL, WebviewUrl::App("index.html".into()))
            .title("PulseScribe")
            .inner_size(980.0, 680.0)
            .min_inner_size(760.0, 520.0)
            .center()
            .resizable(true)
            .visible(true)
            .build()
            .map_err(|err| format!("Failed to create PulseScribe window: {err}"))?;

    let _ = window.set_focus();
    Ok(())
}

/// Open or focus the compact lazy popup window for audio-file transcription.
pub fn open_or_focus_transcribe_window(app: &AppHandle) -> Result<(), String> {
    if let Some(window) = app.get_webview_window(TRANSCRIBE_WINDOW_LABEL) {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
        return Ok(());
    }

    let title = app
        .try_state::<DesktopState>()
        .map(|st| match load_ui_language_pref(&st.preferences).1 {
            UiLanguage::De => "PulseScribe — Audiodatei transkribieren",
            UiLanguage::En => "PulseScribe — Transcribe Audio File",
        })
        .unwrap_or("PulseScribe — Transcribe Audio File");

    let window = WebviewWindowBuilder::new(
        app,
        TRANSCRIBE_WINDOW_LABEL,
        WebviewUrl::App("transcribe.html".into()),
    )
    .title(title)
    .inner_size(560.0, 520.0)
    .min_inner_size(440.0, 380.0)
    .center()
    .resizable(true)
    .visible(true)
    .build()
    .map_err(|err| format!("Failed to create PulseScribe transcription window: {err}"))?;

    let _ = window.set_focus();
    Ok(())
}

/// Transcribe `path` in the Audio File Transcription popup.
///
/// A new popup asks for the file once it has loaded, an open one is told to by the event.
#[cfg(target_os = "macos")]
pub fn transcribe_opened_file(app: &AppHandle, path: PathBuf) -> Result<(), String> {
    if let Some(state) = app.try_state::<DesktopState>() {
        state.set_opened_audio_file(path);
    }
    open_or_focus_transcribe_window(app)?;
    emit_to_transcribe_if_open(app, AUDIO_FILE_OPENED_EVENT, &());
    Ok(())
}

/// Emit an event to the lazy WebView ONLY if it is currently open (zero work when idle).
pub fn emit_to_main_if_open<S: Serialize + Clone>(app: &AppHandle, event: &str, payload: &S) {
    if let Some(window) = app.get_webview_window(MAIN_WINDOW_LABEL) {
        let _ = window.emit(event, payload.clone());
    }
}

/// Emit an event to the Audio File Transcription popup ONLY if it is currently open.
pub fn emit_to_transcribe_if_open<S: Serialize + Clone>(app: &AppHandle, event: &str, payload: &S) {
    if let Some(window) = app.get_webview_window(TRANSCRIBE_WINDOW_LABEL) {
        let _ = window.emit(event, payload.clone());
    }
}

/// Normalize any requested route string to one of the known desktop UI sections.
pub fn normalize_route(route: &str) -> &'static str {
    match route.trim().to_ascii_lowercase().as_str() {
        "models" | "local" | "local-models" => "models",
        "prompts" => "prompts",
        "vocabulary" | "vocab" => "vocabulary",
        "history" | "transcripts" => "history",
        "onboarding" | "setup" | "welcome" => "onboarding",
        "diagnostics" | "about" => "diagnostics",
        "updates" => "updates",
        "changelog" | "releases" | "whats-new" => "changelog",
        _ => "general",
    }
}
