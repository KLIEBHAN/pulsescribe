//! Live audio capture, cloud/local transcription, and optional LLM refinement backend.
//!
//! Implements [`DictationBackend`] using `pulsescribe-audio` (`CaptureStream`, `MonoResampler`),
//! `pulsescribe-providers` (`DeepgramWarmConnectionManager`, `CloudProvider`, `LlmRefineProvider`),
//! and `pulsescribe-core` (`VocabularyStore`, `PromptsStore`). All credentials and overrides are
//! read from the immutable [`DaemonConfig`] snapshot rather than mutating global process env.

mod audio_io;
mod batch;
mod deepgram;
mod file_transcribe;
mod local;
mod local_preload;
mod refine;
mod session;

#[cfg(test)]
mod tests;

pub use audio_io::{
    AudioSource, AudioSourceFactory, CpalAudioSourceFactory, SPEECH_VAD_THRESHOLD_RMS,
};
pub use file_transcribe::{
    effective_model_name, FileTranscriptionError, FileTranscriptionProgress,
    FileTranscriptionResult,
};
pub use local::{
    LocalAsrManagerTranscriber, LocalPreloadObserver, LocalTranscriber, LocalTranscriptionRequest,
};

use std::fmt;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use pulsescribe_core::{lock_unpoisoned, PromptsStore, VocabularyStore};
use pulsescribe_local_asr::{LocalAsrManager, ModelDownloader};
use pulsescribe_platform::{AppDetector, PermissionsChecker};
use pulsescribe_providers::{
    build_http_client, build_http_client_with_connect_timeout, ProviderError, RefineProviderKind,
    DEEPGRAM_API_BASE_URL, DEEPGRAM_WS_URL, GROQ_API_BASE_URL, OPENAI_API_BASE_URL,
};
use reqwest::Client;
use tokio::sync::{mpsc, oneshot, watch, Mutex as AsyncMutex};
use tokio::task::JoinHandle;

use crate::clipboard_audio::clipboard_audio_dir_for_config;
use crate::config::DaemonConfig;
use crate::runtime::{ActiveSession, DictationBackend, PipelineEvent};

use deepgram::{invalidate_warm_slot, RewarmState, WarmDeepgramState};
use local_preload::LocalPreloadState;
use session::run_session;

/// Connect limit for the user's own refine server, which is often a LAN host that is out of reach
/// on the road. Short, because the fallback only starts afterwards.
const REFINE_SERVER_CONNECT_TIMEOUT: Duration = Duration::from_secs(3);

/// Optional endpoint overrides for cloud transcription and LLM refinement (defaults to official URLs).
///
/// [`fmt::Debug`] prints only which overrides are set so query-string tokens can never leak into logs.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct ProviderEndpoints {
    pub openai_base_url: Option<String>,
    pub groq_base_url: Option<String>,
    pub deepgram_rest_base_url: Option<String>,
    pub deepgram_ws_url: Option<String>,
    pub refine_base_url: Option<String>,
}

impl fmt::Debug for ProviderEndpoints {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProviderEndpoints")
            .field("openai_override", &self.openai_base_url.is_some())
            .field("groq_override", &self.groq_base_url.is_some())
            .field(
                "deepgram_rest_override",
                &self.deepgram_rest_base_url.is_some(),
            )
            .field("deepgram_ws_override", &self.deepgram_ws_url.is_some())
            .field("refine_override", &self.refine_base_url.is_some())
            .finish()
    }
}

impl ProviderEndpoints {
    fn openai_url(&self) -> &str {
        self.openai_base_url
            .as_deref()
            .unwrap_or(OPENAI_API_BASE_URL)
    }

    fn groq_url(&self) -> &str {
        self.groq_base_url.as_deref().unwrap_or(GROQ_API_BASE_URL)
    }

    fn deepgram_rest_url(&self) -> &str {
        self.deepgram_rest_base_url
            .as_deref()
            .unwrap_or(DEEPGRAM_API_BASE_URL)
    }

    fn deepgram_ws_url(&self) -> &str {
        self.deepgram_ws_url.as_deref().unwrap_or(DEEPGRAM_WS_URL)
    }

    fn refine_url(&self, kind: RefineProviderKind) -> &str {
        self.refine_base_url
            .as_deref()
            .unwrap_or_else(|| kind.default_base_url())
    }
}

#[derive(Default)]
struct SessionRegistry {
    shutting_down: bool,
    sessions: Vec<JoinHandle<()>>,
    detached_blocking: Vec<JoinHandle<()>>,
}

struct LiveBackendState {
    http_client: Client,
    refine_server_client: Client,
    permissions: Arc<dyn PermissionsChecker>,
    audio_factory: Arc<dyn AudioSourceFactory>,
    local_transcriber: Option<Arc<dyn LocalTranscriber>>,
    vocabulary_store: Arc<VocabularyStore>,
    prompts_store: Arc<PromptsStore>,
    endpoints: ProviderEndpoints,
    clipboard_audio_dir: Mutex<PathBuf>,
    warm_deepgram: AsyncMutex<WarmDeepgramState>,
    rewarm_state: AsyncMutex<RewarmState>,
    // Lock order: `loading_emit_lock` -> `local_preload` (never lock `loading_emit_lock` while
    // holding `local_preload`). Serializes `loading_generation` updates with observer emission so
    // an older `SetLoading` can never land after a newer `FinishLoading` (or vice versa).
    loading_emit_lock: Mutex<()>,
    local_preload: Mutex<LocalPreloadState>,
    registry: Mutex<SessionRegistry>,
    shutdown_tx: watch::Sender<bool>,
}

/// Production [`DictationBackend`] wiring live microphone capture, Deepgram streaming with
/// warm-connection reuse, cloud REST providers, pluggable local ASR, and optional LLM refinement.
#[derive(Clone)]
pub struct LiveDictationBackend {
    inner: Arc<LiveBackendState>,
}

impl fmt::Debug for LiveDictationBackend {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LiveDictationBackend")
            .field(
                "config_dir",
                &self.inner.vocabulary_store.paths().config_dir(),
            )
            .field(
                "has_local_transcriber",
                &self.inner.local_transcriber.is_some(),
            )
            .field("endpoints", &self.inner.endpoints)
            .finish_non_exhaustive()
    }
}

impl LiveDictationBackend {
    /// Construct a live dictation backend using `cpal` microphone capture, the default
    /// [`LocalAsrManager`], and official cloud URLs.
    pub fn new(
        config_dir: impl Into<PathBuf>,
        permissions: Arc<dyn PermissionsChecker>,
    ) -> Result<Self, ProviderError> {
        let dir = config_dir.into();
        let manager = LocalAsrManager::from_config_dir(&dir);
        Self::with_components(
            dir,
            permissions,
            Arc::new(CpalAudioSourceFactory),
            Some(Arc::new(LocalAsrManagerTranscriber::new(manager))),
            ProviderEndpoints::default(),
        )
    }

    /// Construct a live dictation backend sharing both [`LocalAsrManager`] and [`ModelDownloader`]
    /// with the desktop shell so automatic and manual model downloads serialize per model.
    pub fn with_local_asr_and_downloader(
        config_dir: impl Into<PathBuf>,
        permissions: Arc<dyn PermissionsChecker>,
        manager: LocalAsrManager,
        downloader: ModelDownloader,
    ) -> Result<Self, ProviderError> {
        Self::with_components(
            config_dir,
            permissions,
            Arc::new(CpalAudioSourceFactory),
            Some(Arc::new(LocalAsrManagerTranscriber::with_downloader(
                manager, downloader,
            ))),
            ProviderEndpoints::default(),
        )
    }

    /// Construct a live dictation backend with custom audio source, local ASR engine, and/or
    /// endpoint overrides.
    pub fn with_components(
        config_dir: impl Into<PathBuf>,
        permissions: Arc<dyn PermissionsChecker>,
        audio_factory: Arc<dyn AudioSourceFactory>,
        local_transcriber: Option<Arc<dyn LocalTranscriber>>,
        endpoints: ProviderEndpoints,
    ) -> Result<Self, ProviderError> {
        let dir = config_dir.into();
        let http_client = build_http_client()?;
        let refine_server_client =
            build_http_client_with_connect_timeout(REFINE_SERVER_CONNECT_TIMEOUT)?;
        let (shutdown_tx, _) = watch::channel(false);
        Ok(Self {
            inner: Arc::new(LiveBackendState {
                http_client,
                refine_server_client,
                permissions,
                audio_factory,
                local_transcriber,
                vocabulary_store: Arc::new(VocabularyStore::new(&dir)),
                prompts_store: Arc::new(PromptsStore::new(&dir)),
                endpoints,
                clipboard_audio_dir: Mutex::new(clipboard_audio_dir_for_config(&dir)),
                warm_deepgram: AsyncMutex::new(WarmDeepgramState::default()),
                rewarm_state: AsyncMutex::new(RewarmState::default()),
                loading_emit_lock: Mutex::new(()),
                local_preload: Mutex::new(LocalPreloadState::default()),
                registry: Mutex::new(SessionRegistry::default()),
                shutdown_tx,
            }),
        })
    }

    /// Override the directory where temporary Audio-to-Clipboard WAV files are written.
    pub fn set_clipboard_audio_dir(&self, dir: impl Into<PathBuf>) {
        let mut guard = lock_unpoisoned(&self.inner.clipboard_audio_dir);
        *guard = dir.into();
    }

    /// Cancel all active sessions, await audio/network/local-ASR teardown, abort background
    /// re-warm and preloads, and gracefully close any prewarmed Deepgram socket.
    pub async fn shutdown(&self) {
        self.inner.shutdown_tx.send_replace(true);
        let preload_tasks = {
            let _emit_guard = lock_unpoisoned(&self.inner.loading_emit_lock);
            let (preload_tasks, clear_observer) = {
                let mut preload = lock_unpoisoned(&self.inner.local_preload);
                preload.shutting_down = true;
                preload.generation = preload.generation.wrapping_add(1);
                preload.desired = None;
                preload.ready = false;
                preload.downloading_model_id = None;
                if let Some((_, _, cancel)) = preload.dictation_download.take() {
                    cancel.store(true, Ordering::Release);
                }
                let clear_observer = preload
                    .loading_generation
                    .take()
                    .and_then(|_| preload.observer.clone());
                if let Some(cancel) = preload.cancel_flag.take() {
                    cancel.store(true, Ordering::Release);
                }
                let mut tasks: Vec<JoinHandle<()>> = std::mem::take(&mut preload.superseded)
                    .into_iter()
                    .map(|entry| entry.handle)
                    .collect();
                if let Some(task) = preload.task.take() {
                    tasks.push(task);
                }
                (tasks, clear_observer)
            };
            if let Some(observer) = clear_observer {
                observer.on_loading_status(None);
            }
            preload_tasks
        };
        let (session_handles, detached_handles) = {
            let mut reg = lock_unpoisoned(&self.inner.registry);
            reg.shutting_down = true;
            (
                std::mem::take(&mut reg.sessions),
                std::mem::take(&mut reg.detached_blocking),
            )
        };
        for task in preload_tasks {
            let _ = task.await;
        }
        for handle in session_handles {
            let _ = handle.await;
        }
        // Drain any detached local-inference/preview/preload tasks pushed while sessions unwound.
        let extra_detached = {
            let mut reg = lock_unpoisoned(&self.inner.registry);
            std::mem::take(&mut reg.detached_blocking)
        };
        for handle in detached_handles.into_iter().chain(extra_detached) {
            let _ = handle.await;
        }
        {
            let mut rewarm = self.inner.rewarm_state.lock().await;
            rewarm.shutting_down = true;
            if let Some(handle) = rewarm.task.take() {
                handle.abort();
                let _ = handle.await;
            }
        }
        invalidate_warm_slot(&self.inner).await;
        if let Some(local) = &self.inner.local_transcriber {
            let local = Arc::clone(local);
            let _ = tokio::task::spawn_blocking(move || local.unload()).await;
        }
    }
}

impl DictationBackend for LiveDictationBackend {
    fn start_session(
        &self,
        run_id: u64,
        config: DaemonConfig,
        is_test: bool,
        app_detector: Arc<dyn AppDetector>,
        event_tx: mpsc::UnboundedSender<(u64, PipelineEvent)>,
    ) -> ActiveSession {
        let mut reg = lock_unpoisoned(&self.inner.registry);
        if reg.shutting_down {
            return ActiveSession::default();
        }
        let (stop_tx, stop_rx) = oneshot::channel();
        let (cancel_tx, cancel_rx) = oneshot::channel();
        let state = Arc::clone(&self.inner);
        let shutdown_rx = self.inner.shutdown_tx.subscribe();

        let handle = tokio::spawn(async move {
            run_session(
                state,
                run_id,
                config,
                is_test,
                app_detector,
                event_tx,
                stop_rx,
                cancel_rx,
                shutdown_rx,
            )
            .await;
        });

        reg.sessions.retain(|h| !h.is_finished());
        reg.sessions.push(handle);

        ActiveSession::new(stop_tx, cancel_tx)
    }
}
