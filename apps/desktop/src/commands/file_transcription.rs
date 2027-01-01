use std::path::PathBuf;
use std::sync::Arc;

use pulsescribe_audio::SUPPORTED_AUDIO_EXTENSIONS;
use pulsescribe_core::{
    load_ui_language_pref, status_de, DaemonErrorCode, DaemonStatusError, UiLanguage,
};
use pulsescribe_daemon::{effective_model_name, FileTranscriptionError, FileTranscriptionProgress};
use serde::Serialize;
use tauri::{AppHandle, Manager, State};
use tauri_plugin_dialog::DialogExt;

use crate::state::DesktopState;
use crate::window::{
    emit_to_main_if_open, emit_to_transcribe_if_open, FILE_TRANSCRIPTION_PROGRESS_EVENT,
    HISTORY_CHANGED_EVENT, TRANSCRIBE_WINDOW_LABEL,
};

use super::get_theme_preference;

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
                &FileTranscriptionProgressPayload { progress },
            );
        })
        .await;

    match outcome {
        Ok(result) => {
            let trimmed_text = result.text.trim();
            if !trimmed_text.is_empty() {
                state.daemon.record_last_transcript(result.text.clone());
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
                emit_to_main_if_open(&app, HISTORY_CHANGED_EVENT, &());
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
