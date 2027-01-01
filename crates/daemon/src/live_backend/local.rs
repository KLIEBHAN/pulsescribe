use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use pulsescribe_audio::TARGET_SAMPLE_RATE;
use pulsescribe_core::{DaemonErrorCode, DaemonStatusError};
use pulsescribe_local_asr::{
    model_prefers_fast_preview_cadence, model_supports_active_preview,
    model_trims_silence_before_inference, DownloadProgress, LocalAsrError, LocalAsrManager,
    LocalAsrRequest, LocalStreamingSession, ModelCache, ModelDownloader, ModelSpec,
};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use crate::runtime::{DaemonHandle, PipelineEvent};

use super::session::track_detached_task;
use super::LiveBackendState;

/// Normalized audio payload passed to a [`LocalTranscriber`] implementation (`crates/local-asr`).
#[derive(Debug, Clone)]
pub struct LocalTranscriptionRequest {
    pub samples_16k: Vec<f32>,
    pub model: Option<String>,
    pub language: Option<String>,
    pub keywords: Vec<String>,
    /// Cooperative cancellation flag set when the dictation run is cancelled or the daemon shuts down.
    pub cancel_flag: Arc<AtomicBool>,
}

/// Observer notified when background local ASR model auto-download/preload updates overlay
/// loading state or model download progress.
pub trait LocalPreloadObserver: Send + Sync {
    /// Update `AppState::Loading` detail (`Some(text)`) or clear loading back to `Idle` (`None`).
    fn on_loading_status(&self, _detail: Option<String>) {}

    /// Report throttled byte-level progress during an automatic local model download.
    fn on_download_progress(&self, _progress: DownloadProgress) {}

    /// Report completion (`Ok(())`) or failure/cancellation (`Err(msg)`) of an automatic download.
    /// An empty error string indicates intentional cancellation (no error banner needed).
    fn on_download_finished(&self, _model_id: &str, _result: Result<(), &str>) {}

    /// Report that the background offline local model finished preloading and is ready in RAM.
    fn on_preload_ready(&self, _model: Option<&str>) {}
}

impl LocalPreloadObserver for DaemonHandle {
    fn on_loading_status(&self, detail: Option<String>) {
        match detail {
            Some(text) => self.set_loading(Some(text)),
            None => self.finish_loading(),
        }
    }
}

/// Extension point for local ASR engines (`whisper-rs`, `sherpa-onnx`) wired in Phase 4.
pub trait LocalTranscriber: Send + Sync {
    fn transcribe(&self, request: LocalTranscriptionRequest) -> Result<String, DaemonStatusError>;

    /// Return the curated offline [`ModelSpec`] that must be downloaded before `preload`/`transcribe`,
    /// or `Ok(None)` when already cached, custom file path, or test/mock implementation.
    fn missing_download_spec(
        &self,
        _model: Option<&str>,
    ) -> Result<Option<&'static ModelSpec>, DaemonStatusError> {
        Ok(None)
    }

    /// Optional shared [`ModelCache`] and [`ModelDownloader`] enabling automatic model downloads.
    fn auto_downloader(&self) -> Option<(ModelCache, ModelDownloader)> {
        None
    }

    /// Warm up (load and cache) the configured offline local model without transcribing.
    ///
    /// Returns `Ok(true)` when a model is loaded/ready, `Ok(false)` when preloading is skipped
    /// (for example, not downloaded yet, runtime feature not compiled, or cancelled), or `Err` on
    /// unexpected load failure.
    fn preload(
        &self,
        _model: Option<&str>,
        _language: Option<&str>,
        _cancel_flag: &AtomicBool,
    ) -> Result<bool, DaemonStatusError> {
        Ok(false)
    }

    /// Return `true` when the offline model for `(model, language)` is already loaded in RAM
    /// without triggering a blocking load or download.
    fn is_model_loaded(&self, _model: Option<&str>, _language: Option<&str>) -> bool {
        true
    }

    /// Return `true` when `model` is fast or mid-decode-cancellable enough to run periodic
    /// active-model live preview without blocking final transcript delivery on stop.
    fn supports_active_model_preview(&self, _model: Option<&str>) -> bool {
        true
    }

    /// Return `true` when `model` executes on Apple Neural Engine with sub-100 ms latency and
    /// benefits from tighter live-preview draft spacing (`0.6 s` first draft, `0.35 s` interval).
    fn prefers_fast_preview_cadence(&self, _model: Option<&str>) -> bool {
        false
    }

    /// Return `true` when `model` applies `trim_leading_trailing_silence` before inference,
    /// allowing settled-preview reuse whenever the trimmed audio slices match bit-for-bit.
    fn trims_silence_before_inference(&self, _model: Option<&str>) -> bool {
        true
    }

    /// Open a live local streaming preview session (e.g., Nemotron 3.5) for one dictation run.
    ///
    /// Returns `Ok(None)` when live local preview is unavailable or not downloaded; errors are
    /// logged and never abort offline dictation.
    fn open_streaming_preview(
        &self,
        _language: Option<&str>,
        _cancel_flag: &AtomicBool,
    ) -> Result<Option<Box<dyn LocalStreamingSession>>, LocalAsrError> {
        Ok(None)
    }

    /// Release any cached local model weights (offline + streaming preview) from RAM.
    fn unload(&self) {}

    /// Release only the cached local streaming preview model from RAM, keeping offline weights.
    fn unload_streaming_preview(&self) {}
}

/// Default [`LocalTranscriber`] backed by [`LocalAsrManager`] (`crates/local-asr`).
#[derive(Clone)]
pub struct LocalAsrManagerTranscriber {
    manager: LocalAsrManager,
    downloader: Option<ModelDownloader>,
}

impl LocalAsrManagerTranscriber {
    pub fn new(manager: LocalAsrManager) -> Self {
        let downloader = match ModelDownloader::new() {
            Ok(d) => Some(d),
            Err(err) => {
                tracing::warn!(
                    error = %err,
                    "failed to initialize local model auto-downloader; continuing without auto-download"
                );
                None
            }
        };
        Self {
            manager,
            downloader,
        }
    }

    pub fn with_downloader(manager: LocalAsrManager, downloader: ModelDownloader) -> Self {
        Self {
            manager,
            downloader: Some(downloader),
        }
    }
}

impl LocalTranscriber for LocalAsrManagerTranscriber {
    fn transcribe(&self, request: LocalTranscriptionRequest) -> Result<String, DaemonStatusError> {
        let cancel_flag = Arc::clone(&request.cancel_flag);
        let local_req = LocalAsrRequest::new(request.samples_16k)
            .with_language(request.language)
            .with_keywords(request.keywords)
            .with_cancel_flag(request.cancel_flag);
        transcribe_despite_unload(&cancel_flag, || {
            self.manager
                .transcribe(request.model.as_deref(), &local_req)
        })
    }

    fn missing_download_spec(
        &self,
        model: Option<&str>,
    ) -> Result<Option<&'static ModelSpec>, DaemonStatusError> {
        self.manager
            .missing_downloadable_spec(model)
            .map_err(|err| map_local_asr_error(&err))
    }

    fn auto_downloader(&self) -> Option<(ModelCache, ModelDownloader)> {
        self.downloader
            .as_ref()
            .map(|d| (self.manager.cache().clone(), d.clone()))
    }

    fn preload(
        &self,
        model: Option<&str>,
        language: Option<&str>,
        cancel_flag: &AtomicBool,
    ) -> Result<bool, DaemonStatusError> {
        match self.manager.preload(model, language, Some(cancel_flag)) {
            Ok(_) => Ok(true),
            Err(
                LocalAsrError::ModelNotDownloaded(_)
                | LocalAsrError::MissingRuntime(_)
                | LocalAsrError::Cancelled,
            ) => Ok(false),
            Err(err) => Err(map_local_asr_error(&err)),
        }
    }

    fn is_model_loaded(&self, model: Option<&str>, language: Option<&str>) -> bool {
        self.manager.is_model_loaded(model, language)
    }

    fn supports_active_model_preview(&self, model: Option<&str>) -> bool {
        model_supports_active_preview(model)
    }

    fn prefers_fast_preview_cadence(&self, model: Option<&str>) -> bool {
        model_prefers_fast_preview_cadence(model)
    }

    fn trims_silence_before_inference(&self, model: Option<&str>) -> bool {
        model_trims_silence_before_inference(model)
    }

    fn open_streaming_preview(
        &self,
        language: Option<&str>,
        cancel_flag: &AtomicBool,
    ) -> Result<Option<Box<dyn LocalStreamingSession>>, LocalAsrError> {
        self.manager
            .open_streaming_preview(language, Some(cancel_flag))
    }

    fn unload(&self) {
        self.manager.unload();
    }

    fn unload_streaming_preview(&self) {
        self.manager.unload_streaming_preview();
    }
}

/// Load attempts per transcription when `unload()` keeps interrupting it.
const MAX_LOAD_ATTEMPTS: usize = 3;

/// Run `transcribe`, repeating it when the model was unloaded while it was still loading.
///
/// [`LocalAsrManager`] then reports `Cancelled` although this run was not cancelled. Treating that
/// as an empty transcript would silently drop the recording as "no speech".
pub(super) fn transcribe_despite_unload(
    cancel_flag: &AtomicBool,
    mut transcribe: impl FnMut() -> Result<String, LocalAsrError>,
) -> Result<String, DaemonStatusError> {
    for _ in 0..MAX_LOAD_ATTEMPTS {
        match transcribe() {
            Ok(text) => return Ok(text),
            Err(LocalAsrError::Cancelled) if cancel_flag.load(Ordering::Acquire) => {
                return Ok(String::new());
            }
            Err(LocalAsrError::Cancelled) => {
                tracing::info!("local model was unloaded while loading; loading it again");
            }
            Err(err) => return Err(map_local_asr_error(&err)),
        }
    }
    Err(DaemonStatusError::new(
        DaemonErrorCode::Unknown,
        Some("Local model was unloaded during transcription".to_owned()),
    ))
}

pub(super) fn map_local_asr_error(err: &LocalAsrError) -> DaemonStatusError {
    match err {
        LocalAsrError::MissingRuntime(msg) => {
            DaemonStatusError::new(DaemonErrorCode::MissingDependency, Some(msg.clone()))
        }
        LocalAsrError::ModelNotDownloaded(model) => DaemonStatusError::new(
            DaemonErrorCode::MissingDependency,
            Some(format!(
                "Lokales Modell '{model}' ist noch nicht heruntergeladen"
            )),
        ),
        LocalAsrError::UnknownModel(model) => DaemonStatusError::new(
            DaemonErrorCode::InvalidProvider,
            Some(format!("Unbekanntes lokales Modell: '{model}'")),
        ),
        LocalAsrError::InvalidModel(msg) => {
            DaemonStatusError::new(DaemonErrorCode::InvalidProvider, Some(msg.clone()))
        }
        LocalAsrError::Download(msg) => {
            DaemonStatusError::new(DaemonErrorCode::Connection, Some(msg.clone()))
        }
        LocalAsrError::Inference(msg) => {
            DaemonStatusError::new(DaemonErrorCode::Unknown, Some(msg.clone()))
        }
        LocalAsrError::Io(io_err) => {
            DaemonStatusError::new(DaemonErrorCode::Unknown, Some(io_err.to_string()))
        }
        LocalAsrError::Cancelled => DaemonStatusError::new(DaemonErrorCode::Unknown, None),
    }
}

pub(super) fn stop_preview_worker(
    state: &LiveBackendState,
    preview: Option<(Arc<AtomicBool>, JoinHandle<()>)>,
) {
    let Some((cancel, handle)) = preview else {
        return;
    };
    cancel.store(true, Ordering::Release);
    track_detached_task(state, Some(handle));
}

pub(super) fn run_local_preview_worker(
    local: &dyn LocalTranscriber,
    language: Option<&str>,
    rx: std::sync::mpsc::Receiver<Vec<f32>>,
    run_id: u64,
    cancel_flag: &AtomicBool,
    event_tx: &mpsc::UnboundedSender<(u64, PipelineEvent)>,
) {
    if cancel_flag.load(Ordering::Acquire) {
        return;
    }
    let mut session = match local.open_streaming_preview(language, cancel_flag) {
        Ok(Some(session)) => session,
        Ok(None) | Err(LocalAsrError::Cancelled) => return,
        Err(err) => {
            tracing::debug!(
                error = %err,
                "local streaming preview unavailable; continuing offline batch capture"
            );
            return;
        }
    };

    let mut chunk_buf = Vec::with_capacity(TARGET_SAMPLE_RATE as usize);
    let mut last_emitted = String::new();

    while let Ok(first) = rx.recv() {
        if cancel_flag.load(Ordering::Acquire) {
            break;
        }
        chunk_buf.clear();
        chunk_buf.extend_from_slice(&first);
        // Coalesce any already-buffered chunks so preview catches up in one decode pass.
        while let Ok(more) = rx.try_recv() {
            chunk_buf.extend_from_slice(&more);
            if chunk_buf.len() >= TARGET_SAMPLE_RATE as usize * 2 {
                break;
            }
        }
        if chunk_buf.is_empty() {
            continue;
        }
        if let Err(err) = session.feed(&chunk_buf) {
            tracing::debug!(error = %err, "local streaming preview feed failed");
            break;
        }
        if cancel_flag.load(Ordering::Acquire) {
            break;
        }
        match session.text() {
            Ok(text) => {
                let trimmed = text.trim();
                if !trimmed.is_empty()
                    && trimmed != last_emitted
                    && !cancel_flag.load(Ordering::Acquire)
                {
                    last_emitted.clear();
                    last_emitted.push_str(trimmed);
                    let _ =
                        event_tx.send((run_id, PipelineEvent::InterimText(last_emitted.clone())));
                }
            }
            Err(err) => {
                tracing::debug!(error = %err, "local streaming preview text read failed");
                break;
            }
        }
    }
}
