//! Integration tests for [`LiveDictationBackend`] wired into [`DaemonRuntime`].
//!
//! Uses deterministic synthetic PCM audio sources and local loopback mock HTTP/WebSocket servers
//! so the full audio -> resample -> provider -> LLM refinement -> delivery pipeline runs without
//! microphone hardware, API keys, or external network access.

use std::collections::VecDeque;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use pulsescribe_audio::AudioError;
use pulsescribe_core::paths::AppPaths;
use pulsescribe_core::transcript_delivery::RefineFailure;
use pulsescribe_core::{
    AppState, DaemonErrorCode, DaemonStatusError, FilePasteResult, HistoryStore, PreferencesStore,
    TranscriptClipboardBackend, TranscriptEntry,
};
use pulsescribe_daemon::{
    AudioSource, AudioSourceFactory, DaemonConfig, DaemonEvent, DaemonHandle, DaemonMode,
    DaemonPlatform, DaemonRuntime, DaemonRuntimeOptions, LiveDictationBackend,
    LocalPreloadObserver, LocalPreviewMode, LocalTranscriber, LocalTranscriptionRequest,
    NoopHotkeyBackend, ProviderEndpoints, RecordingMode,
};
use pulsescribe_local_asr::{
    resolve_model_spec, DownloadProgress, LocalAsrError, LocalStreamingSession, ModelCache,
    ModelDownloader, ModelSpec,
};
use pulsescribe_platform::{
    AppDetector, HotkeyBackend, HotkeyBinding, HotkeyCallback, HotkeyEvent, HotkeyRegistration,
    MicrophonePermissionStatus, NoopSoundPlayer, PermissionsChecker, PlatformError, PlatformKind,
};
use pulsescribe_providers::test_support::{spawn_http_mock, spawn_http_server, MockHttpResponse};
use tempfile::TempDir;
use tokio::net::TcpListener;
use tokio::sync::{broadcast, mpsc, Notify};
use tokio_tungstenite::accept_async;
use tokio_tungstenite::tungstenite::Message;

// ---------------------------------------------------------------------------
// Consolidated platform, audio, and local-ASR test doubles
// ---------------------------------------------------------------------------

type SharedClipboard = Arc<Mutex<dyn TranscriptClipboardBackend + Send>>;

#[derive(Clone)]
struct TestClipboardHandle {
    pasted: Arc<Mutex<Vec<String>>>,
    copied: Arc<Mutex<Vec<String>>>,
    copied_files: Arc<Mutex<Vec<PathBuf>>>,
    pasted_files: Arc<Mutex<Vec<PathBuf>>>,
    change_token: Arc<AtomicU64>,
    fail_copy_file: bool,
    fail_paste_shortcut: bool,
}

impl TestClipboardHandle {
    fn new() -> Self {
        Self {
            pasted: Arc::new(Mutex::new(Vec::new())),
            copied: Arc::new(Mutex::new(Vec::new())),
            copied_files: Arc::new(Mutex::new(Vec::new())),
            pasted_files: Arc::new(Mutex::new(Vec::new())),
            change_token: Arc::new(AtomicU64::new(1)),
            fail_copy_file: false,
            fail_paste_shortcut: false,
        }
    }

    fn with_token(self, initial: u64) -> Self {
        self.change_token.store(initial, Ordering::SeqCst);
        self
    }

    fn with_initial_file(self, path: PathBuf) -> Self {
        self.copied_files.lock().unwrap().push(path);
        self
    }

    fn fail_copy_file(mut self) -> Self {
        self.fail_copy_file = true;
        self
    }

    fn fail_paste_shortcut(mut self) -> Self {
        self.fail_paste_shortcut = true;
        self
    }

    fn shared(&self) -> SharedClipboard {
        Arc::new(Mutex::new(self.clone()))
    }

    fn pasted(&self) -> Vec<String> {
        self.pasted.lock().unwrap().clone()
    }

    fn copied(&self) -> Vec<String> {
        self.copied.lock().unwrap().clone()
    }

    fn copied_files(&self) -> Vec<PathBuf> {
        self.copied_files.lock().unwrap().clone()
    }

    fn pasted_files(&self) -> Vec<PathBuf> {
        self.pasted_files.lock().unwrap().clone()
    }

    fn bump_token(&self) {
        self.change_token.fetch_add(1, Ordering::SeqCst);
    }
}

impl TranscriptClipboardBackend for TestClipboardHandle {
    fn paste_transcript(&mut self, text: &str) -> bool {
        self.pasted.lock().unwrap().push(text.to_owned());
        self.change_token.fetch_add(1, Ordering::SeqCst);
        true
    }

    fn copy_transcript(&mut self, text: &str) -> bool {
        self.copied.lock().unwrap().push(text.to_owned());
        self.change_token.fetch_add(1, Ordering::SeqCst);
        true
    }

    fn copy_file(&mut self, path: &Path) -> Result<Option<u64>, String> {
        if self.fail_copy_file {
            return Err("simulated clipboard error".to_owned());
        }
        self.copied_files.lock().unwrap().push(path.to_path_buf());
        let next = self.change_token.fetch_add(1, Ordering::SeqCst) + 1;
        Ok(Some(next))
    }

    fn paste_file(
        &mut self,
        path: &Path,
        cancel_flag: Option<&AtomicBool>,
    ) -> Result<FilePasteResult, String> {
        let change_token = self.copy_file(path)?;
        if cancel_flag.is_some_and(|flag| flag.load(Ordering::Acquire)) {
            return Ok(FilePasteResult::Cancelled { change_token });
        }
        if self.fail_paste_shortcut {
            return Ok(FilePasteResult::CopiedOnly {
                change_token,
                error: "simulated accessibility denial".to_owned(),
            });
        }
        self.pasted_files.lock().unwrap().push(path.to_path_buf());
        Ok(FilePasteResult::Pasted { change_token })
    }

    fn clipboard_change_token(&self) -> Option<u64> {
        Some(self.change_token.load(Ordering::SeqCst))
    }

    fn read_file(&self) -> Result<Option<PathBuf>, String> {
        Ok(self.copied_files.lock().unwrap().last().cloned())
    }
}

struct StaticAppDetector {
    app_id: Option<String>,
    app_label: Option<String>,
}

impl AppDetector for StaticAppDetector {
    fn frontmost_app(&self) -> Option<String> {
        self.app_id.clone()
    }

    fn frontmost_app_label(&self) -> Option<String> {
        self.app_label.clone()
    }
}

struct StaticPermissions {
    mic: MicrophonePermissionStatus,
}

impl PermissionsChecker for StaticPermissions {
    fn microphone_status(&self) -> MicrophonePermissionStatus {
        self.mic
    }

    fn has_accessibility(&self) -> bool {
        true
    }

    fn has_input_monitoring(&self) -> bool {
        true
    }
}

struct ManualHotkeyBackend {
    callback: Mutex<Option<HotkeyCallback>>,
}

struct NoopHotkeyReg;

impl HotkeyRegistration for NoopHotkeyReg {
    fn unregister(&mut self) -> Result<(), PlatformError> {
        Ok(())
    }
}

impl HotkeyBackend for ManualHotkeyBackend {
    fn register(
        &self,
        _binding: &HotkeyBinding,
        on_event: HotkeyCallback,
    ) -> Result<Box<dyn HotkeyRegistration>, PlatformError> {
        *self.callback.lock().unwrap() = Some(on_event);
        Ok(Box::new(NoopHotkeyReg))
    }
}

impl ManualHotkeyBackend {
    fn new() -> Self {
        Self {
            callback: Mutex::new(None),
        }
    }

    fn emit(&self, event: HotkeyEvent) {
        let cb = self.callback.lock().unwrap().clone().expect("registered");
        cb(event);
    }
}

#[derive(Clone)]
enum AudioPattern {
    FiniteChunks {
        chunks: VecDeque<(f32, usize)>,
        disconnect_error: Option<String>,
    },
    Continuous {
        amplitude: f32,
        chunk_len: usize,
    },
}

struct FakeAudioSource {
    sample_rate: u32,
    pattern: AudioPattern,
    last_rms: f32,
    pending_error: Option<String>,
    dropped_counter: Arc<AtomicUsize>,
}

impl AudioSource for FakeAudioSource {
    fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    fn drain_into(&mut self, out: &mut Vec<f32>) -> usize {
        match &mut self.pattern {
            AudioPattern::FiniteChunks {
                chunks,
                disconnect_error,
            } => match chunks.pop_front() {
                Some((amplitude, len)) => {
                    out.extend(std::iter::repeat_n(amplitude, len));
                    self.last_rms = amplitude.abs();
                    if chunks.is_empty() {
                        self.pending_error = disconnect_error.clone();
                    }
                    len
                }
                None => 0,
            },
            AudioPattern::Continuous {
                amplitude,
                chunk_len,
            } => {
                out.extend(std::iter::repeat_n(*amplitude, *chunk_len));
                self.last_rms = amplitude.abs();
                *chunk_len
            }
        }
    }

    fn latest_rms(&self) -> f32 {
        self.last_rms
    }

    fn take_error(&self) -> Option<String> {
        self.pending_error.clone()
    }
}

impl Drop for FakeAudioSource {
    fn drop(&mut self) {
        self.dropped_counter.fetch_add(1, Ordering::SeqCst);
    }
}

struct FakeAudioFactory {
    sample_rate: u32,
    pattern: AudioPattern,
    opened: Arc<AtomicUsize>,
    dropped: Arc<AtomicUsize>,
}

impl FakeAudioFactory {
    fn speech(sample_rate: u32, samples_per_chunk: usize, chunk_count: usize) -> Self {
        let chunks = std::iter::repeat_n((0.25_f32, samples_per_chunk), chunk_count).collect();
        Self::from_pattern(
            sample_rate,
            AudioPattern::FiniteChunks {
                chunks,
                disconnect_error: None,
            },
        )
    }

    fn continuous_speech(sample_rate: u32, samples_per_chunk: usize) -> Self {
        Self::from_pattern(
            sample_rate,
            AudioPattern::Continuous {
                amplitude: 0.25,
                chunk_len: samples_per_chunk,
            },
        )
    }

    fn silence(sample_rate: u32, samples_per_chunk: usize) -> Self {
        Self::from_pattern(
            sample_rate,
            AudioPattern::Continuous {
                amplitude: 0.0,
                chunk_len: samples_per_chunk,
            },
        )
    }

    fn speech_then_silence(
        sample_rate: u32,
        samples_per_chunk: usize,
        speech_chunks: usize,
        silence_chunks: usize,
    ) -> Self {
        let mut chunks = VecDeque::with_capacity(speech_chunks + silence_chunks);
        chunks.extend(std::iter::repeat_n(
            (0.1_f32, samples_per_chunk),
            speech_chunks,
        ));
        chunks.extend(std::iter::repeat_n(
            (0.0_f32, samples_per_chunk),
            silence_chunks,
        ));
        Self::from_pattern(
            sample_rate,
            AudioPattern::FiniteChunks {
                chunks,
                disconnect_error: None,
            },
        )
    }

    fn disconnect_after(sample_rate: u32, samples_per_chunk: usize, error: &str) -> Self {
        Self::disconnect_after_chunk(sample_rate, (0.25, samples_per_chunk), error)
    }

    /// `chunk` is the amplitude and length of the only audio delivered before the failure.
    fn disconnect_after_chunk(sample_rate: u32, chunk: (f32, usize), error: &str) -> Self {
        Self::from_pattern(
            sample_rate,
            AudioPattern::FiniteChunks {
                chunks: VecDeque::from([chunk]),
                disconnect_error: Some(error.to_owned()),
            },
        )
    }

    fn from_pattern(sample_rate: u32, pattern: AudioPattern) -> Self {
        Self {
            sample_rate,
            pattern,
            opened: Arc::new(AtomicUsize::new(0)),
            dropped: Arc::new(AtomicUsize::new(0)),
        }
    }

    fn opened(&self) -> usize {
        self.opened.load(Ordering::SeqCst)
    }

    fn dropped(&self) -> usize {
        self.dropped.load(Ordering::SeqCst)
    }
}

impl AudioSourceFactory for FakeAudioFactory {
    fn open(&self, _device_name: Option<&str>) -> Result<Box<dyn AudioSource>, AudioError> {
        self.opened.fetch_add(1, Ordering::SeqCst);
        Ok(Box::new(FakeAudioSource {
            sample_rate: self.sample_rate,
            pattern: self.pattern.clone(),
            last_rms: 0.0,
            pending_error: None,
            dropped_counter: Arc::clone(&self.dropped),
        }))
    }
}

struct FakeStreamingPreviewSession {
    samples_seen: usize,
}

impl LocalStreamingSession for FakeStreamingPreviewSession {
    fn feed(&mut self, samples_16k: &[f32]) -> Result<(), LocalAsrError> {
        self.samples_seen += samples_16k.len();
        Ok(())
    }

    fn text(&self) -> Result<String, LocalAsrError> {
        if self.samples_seen >= 960 {
            Ok("Hallo Welt".to_owned())
        } else if self.samples_seen > 0 {
            Ok("Hallo".to_owned())
        } else {
            Ok(String::new())
        }
    }
}

#[derive(Clone, Copy)]
enum PreviewMode {
    None,
    Live,
    Error,
}

struct FakeLocalEngine {
    response: String,
    seen_sample_counts: Arc<Mutex<Vec<usize>>>,
    preview_opens: Arc<AtomicUsize>,
    preview_mode: PreviewMode,
    fast_preview_cadence: bool,
    trims_silence: bool,
    missing_model: bool,
}

impl FakeLocalEngine {
    fn fixed(response: impl Into<String>) -> Self {
        Self {
            response: response.into(),
            seen_sample_counts: Arc::new(Mutex::new(Vec::new())),
            preview_opens: Arc::new(AtomicUsize::new(0)),
            preview_mode: PreviewMode::None,
            fast_preview_cadence: false,
            trims_silence: false,
            missing_model: false,
        }
    }

    fn missing_model() -> Self {
        Self {
            missing_model: true,
            ..Self::fixed("")
        }
    }

    fn with_preview(mut self, mode: PreviewMode) -> Self {
        self.preview_mode = mode;
        self
    }

    fn fast_ane(mut self, trims_silence: bool) -> Self {
        self.fast_preview_cadence = true;
        self.trims_silence = trims_silence;
        self
    }

    fn seen_sample_counts(&self) -> Vec<usize> {
        self.seen_sample_counts.lock().unwrap().clone()
    }

    fn transcribe_calls(&self) -> usize {
        self.seen_sample_counts.lock().unwrap().len()
    }

    fn preview_opens(&self) -> usize {
        self.preview_opens.load(Ordering::SeqCst)
    }
}

impl LocalTranscriber for FakeLocalEngine {
    fn transcribe(&self, request: LocalTranscriptionRequest) -> Result<String, DaemonStatusError> {
        assert!(
            !self.missing_model,
            "a missing model must not be used for transcription"
        );
        assert!(!request.samples_16k.is_empty());
        self.seen_sample_counts
            .lock()
            .unwrap()
            .push(request.samples_16k.len());
        Ok(self.response.clone())
    }

    fn missing_download_spec(
        &self,
        _model: Option<&str>,
    ) -> Result<Option<&'static ModelSpec>, DaemonStatusError> {
        if self.missing_model {
            Ok(Some(resolve_model_spec(None).unwrap()))
        } else {
            Ok(None)
        }
    }

    fn open_streaming_preview(
        &self,
        _language: Option<&str>,
        _cancel_flag: &AtomicBool,
    ) -> Result<Option<Box<dyn LocalStreamingSession>>, LocalAsrError> {
        if matches!(self.preview_mode, PreviewMode::None) {
            return Ok(None);
        }
        self.preview_opens.fetch_add(1, Ordering::SeqCst);
        match self.preview_mode {
            PreviewMode::Live => Ok(Some(Box::new(FakeStreamingPreviewSession {
                samples_seen: 0,
            }))),
            PreviewMode::Error => Err(LocalAsrError::MissingRuntime(
                "libsherpa-onnx-c-api missing".to_owned(),
            )),
            PreviewMode::None => Ok(None),
        }
    }

    fn prefers_fast_preview_cadence(&self, _model: Option<&str>) -> bool {
        self.fast_preview_cadence
    }

    fn trims_silence_before_inference(&self, _model: Option<&str>) -> bool {
        self.trims_silence
    }
}

// ---------------------------------------------------------------------------
// Composable LiveTestHarness + LiveTestBuilder
// ---------------------------------------------------------------------------

struct LiveTestBuilder {
    config_dir: Option<TempDir>,
    use_clipboard_audio_dir: bool,
    config: DaemonConfig,
    runtime_options: DaemonRuntimeOptions,
    endpoints: ProviderEndpoints,
    mic_permission: MicrophonePermissionStatus,
    app_id: Option<String>,
    app_label: Option<String>,
    platform_kind: PlatformKind,
    hotkeys: Option<Arc<dyn HotkeyBackend>>,
    clipboard: TestClipboardHandle,
    audio: Arc<FakeAudioFactory>,
    local: Option<Arc<dyn LocalTranscriber>>,
}

impl LiveTestBuilder {
    fn new(config: DaemonConfig) -> Self {
        Self {
            config_dir: None,
            use_clipboard_audio_dir: false,
            config,
            runtime_options: DaemonRuntimeOptions {
                enable_reload_watcher: false,
                ..DaemonRuntimeOptions::default()
            },
            endpoints: ProviderEndpoints::default(),
            mic_permission: MicrophonePermissionStatus::Authorized,
            app_id: None,
            app_label: None,
            platform_kind: PlatformKind::current(),
            hotkeys: None,
            clipboard: TestClipboardHandle::new(),
            audio: Arc::new(FakeAudioFactory::speech(16_000, 1_600, 2)),
            local: None,
        }
    }

    fn config_dir(mut self, dir: TempDir) -> Self {
        self.config_dir = Some(dir);
        self
    }

    fn with_clipboard_audio_dir(mut self) -> Self {
        self.use_clipboard_audio_dir = true;
        self
    }

    fn clipboard_watch(mut self, watch_interval: Duration, delete_delay: Duration) -> Self {
        self.runtime_options.clipboard_watch_interval = watch_interval;
        self.runtime_options.clipboard_audio_delete_delay = delete_delay;
        self
    }

    fn endpoints(mut self, endpoints: ProviderEndpoints) -> Self {
        self.endpoints = endpoints;
        self
    }

    fn mic(mut self, status: MicrophonePermissionStatus) -> Self {
        self.mic_permission = status;
        self
    }

    fn app(mut self, id: Option<&str>, label: Option<&str>) -> Self {
        self.app_id = id.map(ToOwned::to_owned);
        self.app_label = label.map(ToOwned::to_owned);
        self
    }

    fn platform(mut self, kind: PlatformKind) -> Self {
        self.platform_kind = kind;
        self
    }

    fn hotkeys(mut self, hotkeys: Arc<dyn HotkeyBackend>) -> Self {
        self.hotkeys = Some(hotkeys);
        self
    }

    fn clipboard(mut self, clipboard: TestClipboardHandle) -> Self {
        self.clipboard = clipboard;
        self
    }

    fn audio(mut self, audio: Arc<FakeAudioFactory>) -> Self {
        self.audio = audio;
        self
    }

    fn local(mut self, engine: Arc<dyn LocalTranscriber>) -> Self {
        self.local = Some(engine);
        self
    }

    fn build_platform_and_backend(
        self,
    ) -> (
        TempDir,
        Option<TempDir>,
        DaemonConfig,
        DaemonRuntimeOptions,
        DaemonPlatform,
        LiveDictationBackend,
        TestClipboardHandle,
        Arc<FakeAudioFactory>,
    ) {
        let config_dir = self
            .config_dir
            .unwrap_or_else(|| tempfile::tempdir().unwrap());
        let clip_dir = self
            .use_clipboard_audio_dir
            .then(|| tempfile::tempdir().unwrap());
        let permissions: Arc<dyn PermissionsChecker> = Arc::new(StaticPermissions {
            mic: self.mic_permission,
        });
        let platform = DaemonPlatform {
            app_detector: Arc::new(StaticAppDetector {
                app_id: self.app_id,
                app_label: self.app_label,
            }),
            sound: Arc::new(NoopSoundPlayer),
            hotkeys: self
                .hotkeys
                .unwrap_or_else(|| Arc::new(NoopHotkeyBackend) as Arc<dyn HotkeyBackend>),
            permissions: Arc::clone(&permissions),
            clipboard: self.clipboard.shared(),
            platform_kind: self.platform_kind,
        };
        let backend = LiveDictationBackend::with_components(
            config_dir.path(),
            permissions,
            Arc::clone(&self.audio) as Arc<dyn AudioSourceFactory>,
            self.local,
            self.endpoints,
        )
        .unwrap();
        if let Some(ref cd) = clip_dir {
            backend.set_clipboard_audio_dir(cd.path());
        }
        (
            config_dir,
            clip_dir,
            self.config,
            self.runtime_options,
            platform,
            backend,
            self.clipboard,
            self.audio,
        )
    }

    async fn spawn(self) -> LiveTestHarness {
        let (config_dir, clip_dir, config, runtime_options, platform, backend, clipboard, audio) =
            self.build_platform_and_backend();
        LiveTestHarness::from_parts(
            config_dir,
            clip_dir,
            config,
            runtime_options,
            platform,
            backend,
            clipboard,
            audio,
        )
        .await
    }

    /// Build the backend, run an async setup hook (e.g. `warm_up_deepgram`) before spawning the
    /// runtime, then return the live harness.
    async fn spawn_after<F, Fut>(self, before_spawn: F) -> LiveTestHarness
    where
        F: FnOnce(LiveDictationBackend, DaemonConfig) -> Fut,
        Fut: std::future::Future<Output = ()>,
    {
        let (config_dir, clip_dir, config, runtime_options, platform, backend, clipboard, audio) =
            self.build_platform_and_backend();
        before_spawn(backend.clone(), config.clone()).await;
        LiveTestHarness::from_parts(
            config_dir,
            clip_dir,
            config,
            runtime_options,
            platform,
            backend,
            clipboard,
            audio,
        )
        .await
    }
}

struct LiveTestHarness {
    config_dir: TempDir,
    clip_dir: Option<TempDir>,
    runtime: Option<DaemonRuntime>,
    handle: DaemonHandle,
    events: broadcast::Receiver<DaemonEvent>,
    backend: LiveDictationBackend,
    clipboard: TestClipboardHandle,
    audio: Arc<FakeAudioFactory>,
}

impl LiveTestHarness {
    fn builder(config: DaemonConfig) -> LiveTestBuilder {
        LiveTestBuilder::new(config)
    }

    #[allow(clippy::too_many_arguments)]
    async fn from_parts(
        config_dir: TempDir,
        clip_dir: Option<TempDir>,
        config: DaemonConfig,
        runtime_options: DaemonRuntimeOptions,
        platform: DaemonPlatform,
        backend: LiveDictationBackend,
        clipboard: TestClipboardHandle,
        audio: Arc<FakeAudioFactory>,
    ) -> Self {
        let store = Arc::new(PreferencesStore::new(config_dir.path()));
        let runtime = DaemonRuntime::spawn(
            store,
            config,
            platform,
            Arc::new(backend.clone()),
            runtime_options,
        )
        .await;
        let handle = runtime.handle();
        let events = handle.subscribe();
        Self {
            config_dir,
            clip_dir,
            runtime: Some(runtime),
            handle,
            events,
            backend,
            clipboard,
            audio,
        }
    }

    fn config_dir(&self) -> &Path {
        self.config_dir.path()
    }

    fn clip_dir(&self) -> &Path {
        self.clip_dir
            .as_ref()
            .expect("clip_dir configured via with_clipboard_audio_dir")
            .path()
    }

    fn history(&self, limit: usize) -> Vec<TranscriptEntry> {
        HistoryStore::new(self.config_dir()).get_recent_transcripts(limit)
    }

    async fn wait_until<F>(&mut self, timeout: Duration, predicate: F) -> DaemonEvent
    where
        F: Fn(&DaemonEvent) -> bool,
    {
        tokio::time::timeout(timeout, async {
            loop {
                match self.events.recv().await {
                    Ok(ev) if predicate(&ev) => return ev,
                    Ok(_) => continue,
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(err) => panic!("event bus closed unexpectedly: {err}"),
                }
            }
        })
        .await
        .expect("timed out waiting for expected daemon event")
    }

    async fn wait_state(
        &mut self,
        expected: AppState,
    ) -> (Option<String>, Option<DaemonStatusError>) {
        match self
            .wait_until(
                Duration::from_secs(5),
                |e| matches!(e, DaemonEvent::StateChanged { state, .. } if *state == expected),
            )
            .await
        {
            DaemonEvent::StateChanged { detail, error, .. } => (detail, error),
            other => panic!("unexpected event: {other:?}"),
        }
    }

    async fn wait_done(&mut self) -> Option<String> {
        self.wait_state(AppState::Done).await.0
    }

    async fn wait_error(&mut self) -> (Option<String>, Option<DaemonStatusError>) {
        self.wait_state(AppState::Error).await
    }

    async fn wait_transcript(&mut self) -> (String, Option<String>) {
        match self
            .wait_until(Duration::from_secs(5), |e| {
                matches!(e, DaemonEvent::TranscriptDelivered { .. })
            })
            .await
        {
            DaemonEvent::TranscriptDelivered {
                text, target_app, ..
            } => (text, target_app),
            other => panic!("unexpected event: {other:?}"),
        }
    }

    async fn wait_interim<F>(&mut self, predicate: F) -> String
    where
        F: Fn(&str) -> bool,
    {
        match self
            .wait_until(
                Duration::from_secs(5),
                |e| matches!(e, DaemonEvent::InterimText { text, .. } if predicate(text)),
            )
            .await
        {
            DaemonEvent::InterimText { text, .. } => text,
            other => panic!("unexpected event: {other:?}"),
        }
    }

    async fn shutdown(&mut self) {
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown().await;
        }
        self.backend.shutdown().await;
    }
}

async fn wait_file_removed(path: &Path, message: &str) {
    tokio::time::timeout(Duration::from_secs(2), async {
        while path.exists() {
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    })
    .await
    .expect(message);
}

// ---------------------------------------------------------------------------
// End-to-end LiveDictationBackend integration tests
// ---------------------------------------------------------------------------

#[tokio::test]
async fn batch_openai_plus_groq_refinement_routes_email_context_and_delivers() {
    let (openai_url, openai_req_rx) =
        spawn_http_mock(MockHttpResponse::ok_json(r#"{"text":"ähm hallo welt"}"#)).await;
    let (refine_url, refine_req_rx) = spawn_http_mock(MockHttpResponse::ok_json(
        r#"{"choices":[{"message":{"content":"Hallo Welt."}}]}"#,
    ))
    .await;

    let config = DaemonConfig {
        mode: DaemonMode::OpenAi,
        streaming: false,
        refine: true,
        refine_provider: Some("groq".to_owned()),
        ..DaemonConfig::default()
    }
    .with_provider_env("OPENAI_API_KEY", "sk-mock-openai")
    .with_provider_env("GROQ_API_KEY", "gsk-mock-groq");

    let mut harness = LiveTestHarness::builder(config)
        .app(Some("Mail"), Some("Apple Mail"))
        .audio(Arc::new(FakeAudioFactory::speech(48_000, 2_880, 1)))
        .endpoints(ProviderEndpoints {
            openai_base_url: Some(openai_url),
            refine_base_url: Some(refine_url),
            ..ProviderEndpoints::default()
        })
        .spawn()
        .await;

    harness.handle.start_recording();
    harness.wait_state(AppState::Recording).await;
    harness.handle.stop_recording();
    harness.wait_state(AppState::Refining).await;

    let (text, target_app) = harness.wait_transcript().await;
    assert_eq!(text, "Hallo Welt.");
    assert_eq!(target_app.as_deref(), Some("Apple Mail"));

    let openai_req = openai_req_rx.await.unwrap();
    assert_eq!(openai_req.method, "POST");
    assert_eq!(openai_req.target, "/v1/audio/transcriptions");
    // OpenAI receives recordings as Ogg Opus instead of WAV.
    let openai_body = openai_req.body_text();
    assert!(openai_body.contains(".ogg\"") && openai_body.contains("audio/ogg"));
    assert!(openai_body.contains("OggS") && openai_body.contains("OpusHead"));
    assert!(!openai_body.contains("RIFF"));

    // Verify `Mail` frontmost app triggered the email refinement prompt.
    let refine_req = refine_req_rx.await.unwrap();
    assert_eq!(refine_req.method, "POST");
    assert_eq!(refine_req.target, "/v1/chat/completions");
    let refine_body = refine_req.body_text();
    assert!(refine_body.contains("E-Mail"));
    assert!(refine_body.contains("hallo welt"));

    assert_eq!(harness.clipboard.pasted(), ["Hallo Welt."]);
    assert_eq!(harness.audio.dropped(), 1);

    harness.shutdown().await;

    let recent = harness.history(5);
    assert_eq!(recent.len(), 1);
    assert_eq!(recent[0].text, "Hallo Welt.");
    assert_eq!(recent[0].app.as_deref(), Some("Mail"));
}

#[tokio::test]
async fn deepgram_streaming_forwards_interims_handles_finalize_and_reuses_warm_socket() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let ws_url = format!("ws://{addr}/v1/listen");
    let connections = Arc::new(AtomicUsize::new(0));
    let conn_counter = Arc::clone(&connections);

    let server_task = tokio::spawn(async move {
        // Handle up to 3 connections: initial warm-up, re-warm for run 2, and post-run-2 re-warm.
        for turn in 0..3 {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            conn_counter.fetch_add(1, Ordering::SeqCst);
            let mut ws = accept_async(stream).await.unwrap();

            let mut saw_binary = false;
            while let Some(Ok(msg)) = ws.next().await {
                match msg {
                    Message::Binary(bytes) if !bytes.is_empty() => {
                        if !saw_binary {
                            saw_binary = true;
                            let interim = serde_json::json!({
                                "type": "Results",
                                "is_final": false,
                                "from_finalize": false,
                                "channel": { "alternatives": [{ "transcript": format!("teil {turn}") }] }
                            });
                            let _ = ws.send(Message::Text(interim.to_string().into())).await;
                        }
                    }
                    Message::Text(txt) => {
                        if txt.contains("Finalize") {
                            let final_msg = serde_json::json!({
                                "type": "Results",
                                "is_final": true,
                                "from_finalize": true,
                                "channel": { "alternatives": [{ "transcript": format!("fertig {turn}") }] }
                            });
                            let _ = ws.send(Message::Text(final_msg.to_string().into())).await;
                        } else if txt.contains("CloseStream") {
                            let _ = ws.close(None).await;
                            break;
                        }
                    }
                    Message::Close(_) => break,
                    _ => {}
                }
            }
        }
    });

    let mut config = DaemonConfig {
        mode: DaemonMode::Deepgram,
        streaming: true,
        deepgram_warm_websocket: true,
        ..DaemonConfig::default()
    }
    .with_provider_env("DEEPGRAM_API_KEY", "dg-mock-key")
    .with_provider_env("PULSESCRIBE_DEEPGRAM_TAIL_PADDING_SECONDS", "0");
    config.timings.done_display_hold = Duration::from_millis(50);

    let connections_check = Arc::clone(&connections);
    let mut harness = LiveTestHarness::builder(config)
        .audio(Arc::new(FakeAudioFactory::speech(16_000, 480, 6)))
        .endpoints(ProviderEndpoints {
            deepgram_ws_url: Some(ws_url),
            ..ProviderEndpoints::default()
        })
        .spawn_after(move |backend, cfg| async move {
            // Prewarm before first dictation -> connection #1.
            backend.warm_up_deepgram(&cfg).await.unwrap();
            assert_eq!(connections_check.load(Ordering::SeqCst), 1);
        })
        .await;

    harness.handle.start_recording();
    harness.wait_interim(|t| t == "teil 0").await;
    harness.handle.stop_recording();
    assert_eq!(harness.wait_transcript().await.0, "fertig 0");

    // Wait for Done -> Idle before running second dictation (uses background re-warmed connection #2).
    harness.wait_state(AppState::Idle).await;

    harness.handle.start_recording();
    harness.wait_interim(|t| t == "teil 1").await;
    harness.handle.stop_recording();
    assert_eq!(harness.wait_transcript().await.0, "fertig 1");

    assert_eq!(harness.clipboard.pasted(), ["fertig 0", "fertig 1"]);

    harness.shutdown().await;
    server_task.abort();
}

#[tokio::test]
async fn local_transcriber_missing_key_mic_permission_and_cancel_paths() {
    // 1. Missing API key fast-fails BEFORE opening the microphone.
    {
        let mut harness = LiveTestHarness::builder(DaemonConfig {
            mode: DaemonMode::OpenAi,
            streaming: false,
            ..DaemonConfig::default()
        })
        .audio(Arc::new(FakeAudioFactory::speech(16_000, 480, 4)))
        .spawn()
        .await;

        harness.handle.start_recording();
        let (_, error) = harness.wait_error().await;
        assert_eq!(error.unwrap().code, DaemonErrorCode::MissingApiKey);
        assert_eq!(harness.audio.opened(), 0);
        harness.shutdown().await;
    }

    // 2. Denied microphone permission fails cleanly without opening audio device.
    {
        let mut harness = LiveTestHarness::builder(DaemonConfig {
            mode: DaemonMode::Local,
            streaming: false,
            ..DaemonConfig::default()
        })
        .mic(MicrophonePermissionStatus::Denied)
        .audio(Arc::new(FakeAudioFactory::speech(16_000, 480, 4)))
        .local(Arc::new(FakeLocalEngine::fixed("unused")))
        .spawn()
        .await;

        harness.handle.start_recording();
        let (_, error) = harness.wait_error().await;
        assert_eq!(error.unwrap().code, DaemonErrorCode::MicrophonePermission);
        assert_eq!(harness.audio.opened(), 0);
        harness.shutdown().await;
    }

    // 3. Local mode resamples 48 kHz -> 16 kHz and delegates to LocalTranscriber, plus mid-capture cancel drops mic.
    {
        let local = Arc::new(FakeLocalEngine::fixed("Lokales Transkript"));
        let mut config = DaemonConfig {
            mode: DaemonMode::Local,
            streaming: false,
            ..DaemonConfig::default()
        };
        config.timings.done_display_hold = Duration::from_millis(50);

        let mut harness = LiveTestHarness::builder(config)
            .audio(Arc::new(FakeAudioFactory::speech(48_000, 2_880, 1)))
            .local(Arc::clone(&local) as Arc<dyn LocalTranscriber>)
            .spawn()
            .await;

        harness.handle.start_recording();
        harness.wait_state(AppState::Recording).await;
        harness.handle.stop_recording();
        assert_eq!(harness.wait_transcript().await.0, "Lokales Transkript");

        // 2880 samples at 48 kHz -> ~960 samples at 16 kHz.
        let counts = local.seen_sample_counts();
        assert_eq!(counts.len(), 1);
        assert!(
            (900..=1000).contains(&counts[0]),
            "expected ~960 resampled 16 kHz samples, got {}",
            counts[0]
        );

        harness.wait_state(AppState::Idle).await;

        // Mid-capture cancel drops audio source without calling LocalTranscriber.
        harness.handle.start_recording();
        harness.wait_state(AppState::Recording).await;
        harness.handle.cancel();
        harness.wait_state(AppState::Idle).await;
        assert_eq!(local.transcribe_calls(), 1);

        harness.shutdown().await;
        assert_eq!(harness.audio.dropped(), 2);
    }
}

struct BlockingLocalEngine {
    started: Arc<Notify>,
    observed_cancel: Arc<AtomicBool>,
    finished: Arc<AtomicBool>,
}

impl LocalTranscriber for BlockingLocalEngine {
    fn transcribe(&self, request: LocalTranscriptionRequest) -> Result<String, DaemonStatusError> {
        self.started.notify_one();
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        while std::time::Instant::now() < deadline {
            if request.cancel_flag.load(Ordering::Acquire) {
                self.observed_cancel.store(true, Ordering::SeqCst);
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        self.finished.store(true, Ordering::SeqCst);
        Ok(String::new())
    }
}

#[tokio::test]
async fn premature_deepgram_close_silent_batch_and_local_cancel_drain() {
    // 1. Clean Deepgram WebSocket close before user stops surfaces `Connection` error instead of wedging,
    // even with a continuous live mic where `capture_handle` observes closed `audio_tx` first.
    {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let ws_url = format!("ws://{addr}/v1/listen");

        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut ws = accept_async(stream).await.unwrap();
            if let Some(Ok(Message::Binary(_))) = ws.next().await {
                let _ = ws.close(None).await;
            }
        });

        let config = DaemonConfig {
            mode: DaemonMode::Deepgram,
            streaming: true,
            deepgram_warm_websocket: false,
            ..DaemonConfig::default()
        }
        .with_provider_env("DEEPGRAM_API_KEY", "dg-mock");

        let mut harness = LiveTestHarness::builder(config)
            .audio(Arc::new(FakeAudioFactory::continuous_speech(16_000, 320)))
            .endpoints(ProviderEndpoints {
                deepgram_ws_url: Some(ws_url),
                ..ProviderEndpoints::default()
            })
            .spawn()
            .await;

        harness.handle.start_recording();
        let (_, error) = harness.wait_error().await;
        assert_eq!(error.unwrap().code, DaemonErrorCode::Connection);

        harness.shutdown().await;
        assert_eq!(harness.audio.dropped(), 1);
        server.abort();
    }

    // 2. Pure silence in batch mode transitions to `NoSpeech` without invoking local ASR.
    {
        let local = Arc::new(FakeLocalEngine::fixed("should not be called"));
        let mut harness = LiveTestHarness::builder(DaemonConfig {
            mode: DaemonMode::Local,
            streaming: false,
            ..DaemonConfig::default()
        })
        .audio(Arc::new(FakeAudioFactory::silence(16_000, 320)))
        .local(Arc::clone(&local) as Arc<dyn LocalTranscriber>)
        .spawn()
        .await;

        harness.handle.start_recording();
        harness.wait_state(AppState::Listening).await;
        harness.handle.stop_recording();
        harness.wait_state(AppState::NoSpeech).await;
        assert!(local.seen_sample_counts().is_empty());

        harness.shutdown().await;
    }

    // 3. Cancellation mid-local-inference sets `cancel_flag` and `backend.shutdown()` awaits teardown.
    {
        let started = Arc::new(Notify::new());
        let observed_cancel = Arc::new(AtomicBool::new(false));
        let finished = Arc::new(AtomicBool::new(false));
        let mut harness = LiveTestHarness::builder(DaemonConfig {
            mode: DaemonMode::Local,
            streaming: false,
            ..DaemonConfig::default()
        })
        .audio(Arc::new(FakeAudioFactory::speech(16_000, 960, 1)))
        .local(Arc::new(BlockingLocalEngine {
            started: Arc::clone(&started),
            observed_cancel: Arc::clone(&observed_cancel),
            finished: Arc::clone(&finished),
        }))
        .spawn()
        .await;

        harness.handle.start_recording();
        harness.wait_state(AppState::Recording).await;
        harness.handle.stop_recording();
        harness.wait_state(AppState::Transcribing).await;

        tokio::time::timeout(Duration::from_secs(2), started.notified())
            .await
            .expect("blocking local engine should enter transcribe");

        harness.handle.cancel();
        harness.wait_state(AppState::Idle).await;

        harness.shutdown().await;
        assert!(observed_cancel.load(Ordering::SeqCst));
        assert!(finished.load(Ordering::SeqCst));
    }
}

/// Needs `delay` for every recording, like a slow CPU model.
struct SlowLocalEngine {
    delay: Duration,
}

impl LocalTranscriber for SlowLocalEngine {
    fn transcribe(&self, _request: LocalTranscriptionRequest) -> Result<String, DaemonStatusError> {
        std::thread::sleep(self.delay);
        Ok("Langes Diktat".to_owned())
    }
}

#[tokio::test]
async fn watchdog_allows_long_recordings_more_time_to_transcribe() {
    let mut config = DaemonConfig {
        mode: DaemonMode::Local,
        local_preview: LocalPreviewMode::Off,
        ..DaemonConfig::default()
    };
    config.timings.transcribing_timeout = Duration::from_millis(300);

    // 4 s of speech, transcribed faster than real time but slower than the bare timeout.
    let mut harness = LiveTestHarness::builder(config)
        .audio(Arc::new(FakeAudioFactory::speech(16_000, 64_000, 1)))
        .local(Arc::new(SlowLocalEngine {
            delay: Duration::from_millis(900),
        }))
        .spawn()
        .await;

    harness.handle.start_recording();
    harness.wait_state(AppState::Recording).await;
    harness.handle.stop_recording();
    assert_eq!(harness.wait_transcript().await.0, "Langes Diktat");
    harness.shutdown().await;
}

#[tokio::test]
async fn history_marks_text_as_refined_only_when_refinement_succeeded() {
    let (refine_url, _req_rx) = spawn_http_mock(MockHttpResponse::ok_json(
        r#"{"choices":[{"message":{"content":"Hallo Welt."}}]}"#,
    ))
    .await;
    for (url, text, refined) in [
        (refine_url, "Hallo Welt.", true),
        (unreachable_url().await, "hallo welt", false),
    ] {
        let config = DaemonConfig {
            mode: DaemonMode::Local,
            local_preview: LocalPreviewMode::Off,
            refine: true,
            refine_provider: Some("groq".to_owned()),
            ..DaemonConfig::default()
        }
        .with_provider_env("GROQ_API_KEY", "gsk-mock-groq");
        let mut harness = LiveTestHarness::builder(config)
            .local(Arc::new(FakeLocalEngine::fixed("hallo welt")))
            .endpoints(ProviderEndpoints {
                refine_base_url: Some(url),
                ..ProviderEndpoints::default()
            })
            .spawn()
            .await;

        harness.handle.start_recording();
        harness.wait_state(AppState::Recording).await;
        harness.handle.stop_recording();
        assert_eq!(harness.wait_transcript().await.0, text);
        harness.shutdown().await;

        let history = harness.history(5);
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].refined, refined, "text: {text}");
    }
}

type PreloadRecordList = Arc<Mutex<Vec<(Option<String>, Option<String>)>>>;

struct TrackingPreloadEngine {
    preloads: PreloadRecordList,
    unloads: Arc<AtomicUsize>,
    preview_unloads: Arc<AtomicUsize>,
    block_model: Option<String>,
    block_release: Arc<AtomicBool>,
    blocked_started_tx: mpsc::UnboundedSender<()>,
    blocked_finished_tx: mpsc::UnboundedSender<()>,
    blocked_observed_cancel: Arc<AtomicBool>,
    blocked_finished_flag: Arc<AtomicBool>,
}

impl LocalTranscriber for TrackingPreloadEngine {
    fn transcribe(&self, _request: LocalTranscriptionRequest) -> Result<String, DaemonStatusError> {
        Ok("ok".to_owned())
    }

    fn preload(
        &self,
        model: Option<&str>,
        language: Option<&str>,
        cancel_flag: &AtomicBool,
    ) -> Result<bool, DaemonStatusError> {
        self.preloads.lock().unwrap().push((
            model.map(ToOwned::to_owned),
            language.map(ToOwned::to_owned),
        ));
        if self.block_model.as_deref() == model {
            let _ = self.blocked_started_tx.send(());
            let deadline = std::time::Instant::now() + Duration::from_secs(3);
            while std::time::Instant::now() < deadline {
                let cancelled = cancel_flag.load(Ordering::Acquire);
                let released = self.block_release.load(Ordering::Acquire);
                if cancelled && released {
                    break;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            self.blocked_observed_cancel
                .store(cancel_flag.load(Ordering::Acquire), Ordering::SeqCst);
            self.blocked_finished_flag.store(true, Ordering::SeqCst);
            let _ = self.blocked_finished_tx.send(());
            return Ok(false);
        }
        Ok(true)
    }

    fn unload(&self) {
        self.unloads.fetch_add(1, Ordering::SeqCst);
    }

    fn unload_streaming_preview(&self) {
        self.preview_unloads.fetch_add(1, Ordering::SeqCst);
    }
}

struct PreloadReadyObserver {
    ready_tx: mpsc::UnboundedSender<Option<String>>,
}

impl LocalPreloadObserver for PreloadReadyObserver {
    fn on_preload_ready(&self, model: Option<&str>) {
        let _ = self.ready_tx.send(model.map(ToOwned::to_owned));
    }
}

#[tokio::test]
async fn local_preload_coalesces_cancels_on_switch_and_unloads_on_cloud_mode() {
    let dir = tempfile::tempdir().unwrap();
    let preloads = Arc::new(Mutex::new(Vec::new()));
    let unloads = Arc::new(AtomicUsize::new(0));
    let preview_unloads = Arc::new(AtomicUsize::new(0));
    let block_release = Arc::new(AtomicBool::new(true));
    let blocked_observed_cancel = Arc::new(AtomicBool::new(false));
    let blocked_finished_flag = Arc::new(AtomicBool::new(false));
    let (blocked_started_tx, mut blocked_started_rx) = mpsc::unbounded_channel();
    let (blocked_finished_tx, mut blocked_finished_rx) = mpsc::unbounded_channel();
    let (ready_tx, mut ready_rx) = mpsc::unbounded_channel();

    let permissions = Arc::new(StaticPermissions {
        mic: MicrophonePermissionStatus::Authorized,
    });
    let backend = LiveDictationBackend::with_components(
        dir.path(),
        permissions,
        Arc::new(FakeAudioFactory::speech(16_000, 320, 1)),
        Some(Arc::new(TrackingPreloadEngine {
            preloads: Arc::clone(&preloads),
            unloads: Arc::clone(&unloads),
            preview_unloads: Arc::clone(&preview_unloads),
            block_model: Some("large-v3-turbo".to_owned()),
            block_release: Arc::clone(&block_release),
            blocked_started_tx,
            blocked_finished_tx,
            blocked_observed_cancel: Arc::clone(&blocked_observed_cancel),
            blocked_finished_flag: Arc::clone(&blocked_finished_flag),
        })),
        ProviderEndpoints::default(),
    )
    .unwrap();
    backend.set_local_preload_observer(Arc::new(PreloadReadyObserver { ready_tx }));

    // 1. Initial local config preloads once and coalesces duplicate sync calls.
    let parakeet_cfg = DaemonConfig {
        mode: DaemonMode::Local,
        model: Some("parakeet-v3".to_owned()),
        language: Some("de".to_owned()),
        local_preview: LocalPreviewMode::Streaming,
        ..DaemonConfig::default()
    };
    backend.sync_local_preload_state(&parakeet_cfg);
    let ready_model = tokio::time::timeout(Duration::from_secs(2), ready_rx.recv())
        .await
        .expect("preload task should report ready")
        .unwrap();
    assert_eq!(ready_model.as_deref(), Some("parakeet-v3"));

    // `preload.ready` is set before `on_preload_ready` fires; a duplicate sync must coalesce
    // synchronously without spawning a second preload task.
    backend.sync_local_preload_state(&parakeet_cfg);
    assert_eq!(
        *preloads.lock().unwrap(),
        vec![(Some("parakeet-v3".to_owned()), Some("de".to_owned()))]
    );
    assert_eq!(preview_unloads.load(Ordering::SeqCst), 0);

    // 2. Switching preview off Nemotron (`ActiveModel` or `Off`) unloads only the streaming
    // preview without reloading offline weights.
    let mut no_streaming_cfg = parakeet_cfg.clone();
    no_streaming_cfg.local_preview = LocalPreviewMode::ActiveModel;
    backend.sync_local_preload_state(&no_streaming_cfg);
    assert_eq!(preview_unloads.load(Ordering::SeqCst), 1);
    assert_eq!(preloads.lock().unwrap().len(), 1);

    // 3. Switching to a slow model then leaving Local cancels in-flight preload & unloads.
    let turbo_cfg = DaemonConfig {
        mode: DaemonMode::Local,
        model: Some("large-v3-turbo".to_owned()),
        streaming: true,
        ..DaemonConfig::default()
    };
    backend.sync_local_preload_state(&turbo_cfg);
    tokio::time::timeout(Duration::from_secs(2), blocked_started_rx.recv())
        .await
        .expect("slow preload should start")
        .unwrap();

    let cloud_cfg = DaemonConfig {
        mode: DaemonMode::Deepgram,
        ..DaemonConfig::default()
    };
    backend.sync_local_preload_state(&cloud_cfg);
    tokio::time::timeout(Duration::from_secs(2), blocked_finished_rx.recv())
        .await
        .expect("cancelled slow preload should exit")
        .unwrap();
    assert!(blocked_observed_cancel.load(Ordering::SeqCst));
    assert!(unloads.load(Ordering::SeqCst) >= 1);

    // 4. `unload_local_model_if_matching` matches aliases (`"turbo"` -> `"large-v3-turbo"`).
    let alias_cfg = DaemonConfig {
        mode: DaemonMode::Local,
        model: Some("turbo".to_owned()),
        ..DaemonConfig::default()
    };
    backend.sync_local_preload_state(&alias_cfg);
    assert!(!backend.unload_local_model_if_matching("parakeet-v3").await);
    assert!(
        backend
            .unload_local_model_if_matching("large-v3-turbo")
            .await
    );

    // 5. Superseded in-flight preload is still awaited when deleting the previous model.
    blocked_finished_flag.store(false, Ordering::SeqCst);
    block_release.store(false, Ordering::SeqCst);
    backend.sync_local_preload_state(&turbo_cfg);
    tokio::time::timeout(Duration::from_secs(2), blocked_started_rx.recv())
        .await
        .expect("second slow preload should start")
        .unwrap();
    // Drain any ready notification from step 4's `"turbo"` alias preload (already joined above)
    // and ensure steps 1-2 never emitted an extra `"parakeet-v3"` ready event.
    while let Ok(stale) = ready_rx.try_recv() {
        assert_eq!(stale.as_deref(), Some("turbo"));
    }
    // Switch to `parakeet-v3` while `large-v3-turbo` is still inside its native loader.
    backend.sync_local_preload_state(&parakeet_cfg);
    let release_clone = Arc::clone(&block_release);
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(30)).await;
        release_clone.store(true, Ordering::Release);
    });
    assert!(
        backend
            .unload_local_model_if_matching("large-v3-turbo")
            .await
    );
    assert!(blocked_finished_flag.load(Ordering::SeqCst));

    let second_ready = tokio::time::timeout(Duration::from_secs(2), ready_rx.recv())
        .await
        .expect("second parakeet preload should report ready")
        .unwrap();
    assert_eq!(second_ready.as_deref(), Some("parakeet-v3"));

    backend.shutdown().await;
    // Confirm the duplicate `sync_local_preload_state(&parakeet_cfg)` in step 1 never triggered a
    // second parakeet preload before step 5 switched back to `parakeet_cfg`.
    let parakeet_loads = preloads
        .lock()
        .unwrap()
        .iter()
        .filter(|(m, _)| m.as_deref() == Some("parakeet-v3"))
        .count();
    assert_eq!(parakeet_loads, 2);
}

#[tokio::test]
async fn local_mode_streaming_preview_emits_interim_text_and_final_offline_transcript() {
    // 1. Local mode with `local_preview = Streaming`: emits live Nemotron `InterimText`, then final offline transcript.
    {
        let local = Arc::new(FakeLocalEngine::fixed("Hallo Welt!").with_preview(PreviewMode::Live));
        let mut harness = LiveTestHarness::builder(DaemonConfig {
            mode: DaemonMode::Local,
            local_preview: LocalPreviewMode::Streaming,
            ..DaemonConfig::default()
        })
        .audio(Arc::new(FakeAudioFactory::speech(16_000, 640, 3)))
        .local(Arc::clone(&local) as Arc<dyn LocalTranscriber>)
        .spawn()
        .await;

        harness.handle.start_recording();
        harness.wait_interim(|t| t.contains("Hallo")).await;
        assert_eq!(local.preview_opens(), 1);

        harness.handle.stop_recording();
        assert_eq!(harness.wait_transcript().await.0, "Hallo Welt!");
        assert_eq!(harness.clipboard.pasted(), ["Hallo Welt!"]);
        harness.shutdown().await;
    }

    // 2. Local mode with `local_preview = Off` skips opening preview completely.
    {
        let local =
            Arc::new(FakeLocalEngine::fixed("Offline only").with_preview(PreviewMode::Live));
        let mut harness = LiveTestHarness::builder(DaemonConfig {
            mode: DaemonMode::Local,
            local_preview: LocalPreviewMode::Off,
            ..DaemonConfig::default()
        })
        .audio(Arc::new(FakeAudioFactory::speech(16_000, 640, 2)))
        .local(Arc::clone(&local) as Arc<dyn LocalTranscriber>)
        .spawn()
        .await;

        harness.handle.start_recording();
        harness.wait_state(AppState::Recording).await;
        harness.handle.stop_recording();
        assert_eq!(harness.wait_transcript().await.0, "Offline only");
        assert_eq!(local.preview_opens(), 0);
        harness.shutdown().await;
    }

    // 3. Preview runtime error never aborts offline dictation.
    {
        let local =
            Arc::new(FakeLocalEngine::fixed("Fallback ok").with_preview(PreviewMode::Error));
        let mut harness = LiveTestHarness::builder(DaemonConfig {
            mode: DaemonMode::Local,
            local_preview: LocalPreviewMode::Streaming,
            ..DaemonConfig::default()
        })
        .audio(Arc::new(FakeAudioFactory::speech(16_000, 640, 2)))
        .local(Arc::clone(&local) as Arc<dyn LocalTranscriber>)
        .spawn()
        .await;

        harness.handle.start_recording();
        harness.wait_state(AppState::Recording).await;
        harness.handle.stop_recording();
        assert_eq!(harness.wait_transcript().await.0, "Fallback ok");
        assert_eq!(local.preview_opens(), 1);
        harness.shutdown().await;
    }

    // 4. Local mode with `local_preview = ActiveModel` previews via the active local model without
    // ever opening Nemotron.
    {
        let local = Arc::new(
            FakeLocalEngine::fixed("Hallo aktive Vorschau").with_preview(PreviewMode::Live),
        );
        // 12 chunks of 1,600 samples @ 16 kHz = 1.2 s of speech (> 1.0 s first-draft threshold).
        let mut harness = LiveTestHarness::builder(DaemonConfig {
            mode: DaemonMode::Local,
            local_preview: LocalPreviewMode::ActiveModel,
            ..DaemonConfig::default()
        })
        .audio(Arc::new(FakeAudioFactory::speech(16_000, 1_600, 12)))
        .local(Arc::clone(&local) as Arc<dyn LocalTranscriber>)
        .spawn()
        .await;

        harness.handle.start_recording();
        // Draft pass holds back the trailing word ("Vorschau") while speaking.
        harness.wait_interim(|t| t == "Hallo aktive").await;
        assert_eq!(
            local.preview_opens(),
            0,
            "ActiveModel preview must never open Nemotron"
        );

        harness.handle.stop_recording();
        assert_eq!(harness.wait_transcript().await.0, "Hallo aktive Vorschau");
        assert_eq!(harness.clipboard.pasted(), ["Hallo aktive Vorschau"]);
        harness.shutdown().await;
    }
}

#[tokio::test]
async fn active_model_settled_preview_is_reused_as_final_transcript_after_pause() {
    let local = Arc::new(FakeLocalEngine::fixed("Hallo nach Pause.").fast_ane(true));
    // 6 speech chunks (0.6 s >= 0.5 s min speech) + 5 silence chunks (0.5 s >= 0.35 s pause hold).
    let mut harness = LiveTestHarness::builder(DaemonConfig {
        mode: DaemonMode::Local,
        local_preview: LocalPreviewMode::ActiveModel,
        ..DaemonConfig::default()
    })
    .audio(Arc::new(FakeAudioFactory::speech_then_silence(
        16_000, 1_600, 6, 5,
    )))
    .local(Arc::clone(&local) as Arc<dyn LocalTranscriber>)
    .spawn()
    .await;

    harness.handle.start_recording();
    // Wait for the settled pass to reveal the full sentence (including final word + period).
    harness.wait_interim(|t| t == "Hallo nach Pause.").await;
    let calls_before_stop = local.transcribe_calls();
    assert!(calls_before_stop >= 1);

    // Stopping during the trailing silence must reuse the settled pass without calling `transcribe` again.
    harness.handle.stop_recording();
    assert_eq!(harness.wait_transcript().await.0, "Hallo nach Pause.");
    assert_eq!(
        local.transcribe_calls(),
        calls_before_stop,
        "stopping after a settled pause must reuse the settled transcript without a second decode"
    );
    assert_eq!(harness.clipboard.pasted(), ["Hallo nach Pause."]);

    harness.shutdown().await;
}

#[tokio::test]
async fn active_model_settled_preview_is_not_reused_for_untrimmed_engines() {
    let local = Arc::new(FakeLocalEngine::fixed("Hallo nach Pause.").fast_ane(false));
    let mut harness = LiveTestHarness::builder(DaemonConfig {
        mode: DaemonMode::Local,
        local_preview: LocalPreviewMode::ActiveModel,
        ..DaemonConfig::default()
    })
    .audio(Arc::new(FakeAudioFactory::speech_then_silence(
        16_000, 1_600, 6, 5,
    )))
    .local(Arc::clone(&local) as Arc<dyn LocalTranscriber>)
    .spawn()
    .await;

    harness.handle.start_recording();
    harness.wait_interim(|t| t == "Hallo nach Pause.").await;
    let calls_before_stop = local.transcribe_calls();
    assert!(calls_before_stop >= 1);

    harness.handle.stop_recording();
    harness.wait_transcript().await;
    assert!(
        local.transcribe_calls() > calls_before_stop,
        "untrimmed engines like Whisper must still run a final decode on stop"
    );

    harness.shutdown().await;
}

struct AutoDownloadLocalEngine {
    cache: ModelCache,
    downloader: ModelDownloader,
    preloads: Arc<AtomicUsize>,
}

impl LocalTranscriber for AutoDownloadLocalEngine {
    fn transcribe(&self, request: LocalTranscriptionRequest) -> Result<String, DaemonStatusError> {
        let spec = resolve_model_spec(request.model.as_deref()).expect("curated model");
        assert!(
            self.cache.find_installed(spec).is_some(),
            "model must be downloaded before transcribe"
        );
        Ok(format!("transcribed:{}", spec.id))
    }

    fn missing_download_spec(
        &self,
        model: Option<&str>,
    ) -> Result<Option<&'static ModelSpec>, DaemonStatusError> {
        let spec = resolve_model_spec(model).expect("curated model");
        if self.cache.find_installed(spec).is_some() {
            Ok(None)
        } else {
            Ok(Some(spec))
        }
    }

    fn auto_downloader(&self) -> Option<(ModelCache, ModelDownloader)> {
        Some((self.cache.clone(), self.downloader.clone()))
    }

    fn preload(
        &self,
        model: Option<&str>,
        _language: Option<&str>,
        _cancel_flag: &AtomicBool,
    ) -> Result<bool, DaemonStatusError> {
        let spec = resolve_model_spec(model).expect("curated model");
        assert!(
            self.cache.find_installed(spec).is_some(),
            "model must be downloaded before preload"
        );
        self.preloads.fetch_add(1, Ordering::SeqCst);
        Ok(true)
    }
}

struct RecordingPreloadObserver {
    loading_events: Arc<Mutex<Vec<Option<String>>>>,
    progress_count: Arc<AtomicUsize>,
    finished: Arc<Mutex<Vec<(String, bool)>>>,
    ready_tx: mpsc::UnboundedSender<Option<String>>,
}

impl LocalPreloadObserver for RecordingPreloadObserver {
    fn on_loading_status(&self, detail: Option<String>) {
        self.loading_events.lock().unwrap().push(detail);
    }

    fn on_download_progress(&self, _progress: DownloadProgress) {
        self.progress_count.fetch_add(1, Ordering::SeqCst);
    }

    fn on_download_finished(&self, model_id: &str, result: Result<(), &str>) {
        self.finished
            .lock()
            .unwrap()
            .push((model_id.to_owned(), result.is_ok()));
    }

    fn on_preload_ready(&self, model: Option<&str>) {
        let _ = self.ready_tx.send(model.map(ToOwned::to_owned));
    }
}

#[tokio::test]
async fn local_mode_auto_downloads_missing_model_on_preload_and_on_demand() {
    let dir = tempfile::tempdir().unwrap();

    // Loopback HTTP server serving synthetic weights for every curated model file path.
    let http_hits = Arc::new(AtomicUsize::new(0));
    let http_hits_server = Arc::clone(&http_hits);
    let (server_url, server) = spawn_http_server(usize::MAX, move |_req| {
        http_hits_server.fetch_add(1, Ordering::SeqCst);
        MockHttpResponse::new(
            200,
            "application/octet-stream",
            b"synthetic-model-weight-bytes",
        )
    })
    .await;
    let base_url = server_url
        .strip_suffix("/v1")
        .expect("spawn_http_server returns http://<addr>/v1")
        .to_owned();

    let cache = ModelCache::new(dir.path().join("models"), None);
    let downloader = ModelDownloader::with_base_url(base_url).unwrap();
    let preloads = Arc::new(AtomicUsize::new(0));
    let loading_events = Arc::new(Mutex::new(Vec::new()));
    let progress_count = Arc::new(AtomicUsize::new(0));
    let finished = Arc::new(Mutex::new(Vec::new()));
    let (ready_tx, mut ready_rx) = mpsc::unbounded_channel();

    let observer = Arc::new(RecordingPreloadObserver {
        loading_events: Arc::clone(&loading_events),
        progress_count: Arc::clone(&progress_count),
        finished: Arc::clone(&finished),
        ready_tx,
    });

    // 1. Background preload auto-downloads all 3 Canary 1B v2 files, emits loading progress, then
    // preloads; 2. Dictating with an un-cached `parakeet-v3` auto-downloads on demand.
    let cache_for_preload = cache.clone();
    let preloads_check = Arc::clone(&preloads);
    let http_hits_check = Arc::clone(&http_hits);
    let progress_check = Arc::clone(&progress_count);
    let finished_check = Arc::clone(&finished);
    let loading_check = Arc::clone(&loading_events);

    let mut harness = LiveTestHarness::builder(DaemonConfig {
        mode: DaemonMode::Local,
        model: Some("parakeet-v3".to_owned()),
        streaming: false,
        ..DaemonConfig::default()
    })
    .config_dir(dir)
    .audio(Arc::new(FakeAudioFactory::speech(16_000, 640, 2)))
    .local(Arc::new(AutoDownloadLocalEngine {
        cache: cache.clone(),
        downloader,
        preloads,
    }))
    .spawn_after(move |backend, _cfg| async move {
        backend.set_local_preload_observer(observer);
        let canary_cfg = DaemonConfig {
            mode: DaemonMode::Local,
            model: Some("canary-1b-v2".to_owned()),
            language: Some("de".to_owned()),
            streaming: false,
            ..DaemonConfig::default()
        };
        backend.sync_local_preload_state(&canary_cfg);
        let ready = tokio::time::timeout(Duration::from_secs(5), ready_rx.recv())
            .await
            .expect("canary preload should complete")
            .unwrap();
        assert_eq!(ready.as_deref(), Some("canary-1b-v2"));
        assert_eq!(preloads_check.load(Ordering::SeqCst), 1);

        let canary_spec = resolve_model_spec(Some("canary-1b-v2")).unwrap();
        assert!(cache_for_preload.find_installed(canary_spec).is_some());
        assert_eq!(
            http_hits_check.load(Ordering::SeqCst),
            canary_spec.files.len()
        );
        assert!(progress_check.load(Ordering::SeqCst) >= canary_spec.files.len());
        assert_eq!(
            *finished_check.lock().unwrap(),
            vec![("canary-1b-v2".to_owned(), true)]
        );
        let statuses = loading_check.lock().unwrap().clone();
        assert!(statuses.iter().any(|s| s
            .as_deref()
            .is_some_and(|t| t.starts_with("Downloading canary-1b-v2"))));
        assert!(statuses
            .iter()
            .any(|s| s.as_deref() == Some("Loading canary-1b-v2")));
        assert_eq!(statuses.last(), Some(&None));
        assert_eq!(backend.active_local_download_model_id(), None);
    })
    .await;

    harness.handle.start_recording();
    harness.wait_state(AppState::Recording).await;
    let progress_before_on_demand = progress_count.load(Ordering::SeqCst);
    harness.handle.stop_recording();

    let mut saw_download_detail = false;
    let mut saw_transcribing_reset = false;
    let delivered = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let evt = harness.events.recv().await.unwrap();
            match &evt {
                DaemonEvent::StateChanged {
                    state: AppState::Transcribing,
                    detail: Some(d),
                    ..
                } if d.starts_with("Downloading parakeet-v3") => {
                    saw_download_detail = true;
                }
                DaemonEvent::StateChanged {
                    state: AppState::Transcribing,
                    detail: None,
                    ..
                } if saw_download_detail => {
                    saw_transcribing_reset = true;
                }
                DaemonEvent::TranscriptDelivered { .. } => return evt,
                _ => {}
            }
        }
    })
    .await
    .unwrap();
    match delivered {
        DaemonEvent::TranscriptDelivered { text, .. } => {
            assert_eq!(text, "transcribed:parakeet-v3");
        }
        other => panic!("unexpected event: {other:?}"),
    }

    let parakeet_spec = resolve_model_spec(Some("parakeet-v3")).unwrap();
    assert!(cache.find_installed(parakeet_spec).is_some());
    assert!(
        saw_download_detail,
        "expected Transcribing overlay detail showing on-demand download progress"
    );
    assert!(
        saw_transcribing_reset,
        "expected Transcribing overlay detail to reset to None before offline inference"
    );
    assert!(
        progress_count.load(Ordering::SeqCst)
            >= progress_before_on_demand + parakeet_spec.files.len(),
        "expected dictation-started download to forward progress to Settings observer"
    );
    assert_eq!(
        *finished.lock().unwrap(),
        vec![
            ("canary-1b-v2".to_owned(), true),
            ("parakeet-v3".to_owned(), true),
        ]
    );
    assert_eq!(harness.backend.active_local_download_model_id(), None);

    harness.shutdown().await;
    server.abort();
}

#[tokio::test]
async fn local_mode_applies_vocabulary_post_correction_before_delivery() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("vocabulary.json"),
        r#"{"keywords":["PulseScribe","TATEX GmbH","Parakeet Ultra","macOS"]}"#,
    )
    .unwrap();

    let mut config = DaemonConfig {
        mode: DaemonMode::Local,
        streaming: false,
        refine: false,
        ..DaemonConfig::default()
    };
    config.timings.done_display_hold = Duration::from_millis(20);

    let mut harness = LiveTestHarness::builder(config)
        .config_dir(dir)
        .audio(Arc::new(FakeAudioFactory::speech(16_000, 960, 1)))
        .local(Arc::new(FakeLocalEngine::fixed(
            "Wir testen Pulses Kriebe mit Paraket Ultra bei Tateks GmbH auf Mac OS.",
        )))
        .spawn()
        .await;

    harness.handle.start_recording();
    harness.wait_state(AppState::Recording).await;
    harness.handle.stop_recording();

    let expected = "Wir testen PulseScribe mit Parakeet Ultra bei TATEX GmbH auf macOS.";
    assert_eq!(harness.wait_transcript().await.0, expected);
    assert_eq!(harness.clipboard.pasted(), [expected]);

    harness.shutdown().await;
}

#[tokio::test]
async fn audio_clipboard_mode_skips_transcription_copies_wav_and_deletes_on_clipboard_change() {
    // Deliberately configure cloud OpenAI + LLM refine WITHOUT any API keys; AudioClipboard
    // must skip transcription and refinement completely without failing.
    let mut config = DaemonConfig {
        recording_mode: RecordingMode::AudioClipboard,
        mode: DaemonMode::OpenAi,
        streaming: true,
        refine: true,
        auto_paste: true,
        ..DaemonConfig::default()
    };
    config.timings.done_display_hold = Duration::from_millis(20);

    let mut harness = LiveTestHarness::builder(config)
        .with_clipboard_audio_dir()
        .clipboard(TestClipboardHandle::new().with_token(10))
        .clipboard_watch(Duration::from_millis(25), Duration::from_millis(300))
        .app(Some("com.apple.Safari"), Some("Safari"))
        .platform(PlatformKind::MacOs)
        .spawn()
        .await;

    // 1. First recording: copied as valid WAV, no text paste, no history entry.
    harness.handle.start_recording();
    harness.wait_state(AppState::Recording).await;
    harness.handle.stop_recording();

    let (saving_detail, _) = harness.wait_state(AppState::Transcribing).await;
    assert_eq!(
        saving_detail.as_deref(),
        Some(pulsescribe_core::overlay_feedback::SAVING_AUDIO)
    );
    assert_eq!(
        harness.wait_done().await.as_deref(),
        Some(pulsescribe_core::transcript_delivery::AUDIO_COPIED)
    );

    assert!(harness.clipboard.pasted().is_empty());
    let first_path = {
        let files = harness.clipboard.copied_files();
        assert_eq!(files.len(), 1);
        files[0].clone()
    };
    assert!(
        first_path.exists(),
        "WAV file must exist while on clipboard"
    );
    let decoded = pulsescribe_audio::read_wav(&first_path).expect("copied file must be valid WAV");
    assert_eq!(decoded.sample_rate(), 16_000);
    assert_eq!(decoded.channels(), 1);
    assert!(!decoded.samples().is_empty());
    assert!(
        harness.history(10).is_empty(),
        "audio clipboard mode must not write transcript history"
    );

    // 2. While clipboard token stays unchanged across several poll ticks, file stays alive.
    tokio::time::sleep(Duration::from_millis(90)).await;
    assert!(
        first_path.exists(),
        "WAV file must remain available as long as it is in the clipboard"
    );

    // 3. Second recording replaces the first: first file is automatically removed, second exists.
    harness.wait_state(AppState::Idle).await;
    harness.handle.start_recording();
    harness.wait_state(AppState::Recording).await;
    harness.handle.stop_recording();
    harness.wait_done().await;

    let second_path = {
        let files = harness.clipboard.copied_files();
        assert_eq!(files.len(), 2);
        files[1].clone()
    };
    assert_ne!(first_path, second_path);
    assert!(second_path.exists());
    assert!(
        first_path.exists(),
        "a replaced WAV must stay readable for a while so a pending paste can finish"
    );
    wait_file_removed(
        &first_path,
        "first WAV file should be deleted when replaced by a newer recording",
    )
    .await;

    // 4. Simulate another app overwriting the clipboard: second file must be deleted automatically.
    harness.clipboard.bump_token();
    wait_file_removed(
        &second_path,
        "WAV file must be automatically deleted once clipboard contents change",
    )
    .await;

    harness.shutdown().await;
}

#[tokio::test]
async fn audio_clipboard_mode_keeps_recording_when_clipboard_write_fails() {
    for (audio_auto_paste, config_dir_blocked) in [(false, false), (true, false), (false, true)] {
        let case = format!("auto_paste={audio_auto_paste}, blocked={config_dir_blocked}");
        let config_dir = tempfile::tempdir().unwrap();
        let mut kept_dir = AppPaths::new(config_dir.path()).kept_recordings_dir();
        if config_dir_blocked {
            fs::write(&kept_dir, "not a directory").unwrap();
        }
        let mut harness = LiveTestHarness::builder(DaemonConfig {
            recording_mode: RecordingMode::AudioClipboard,
            audio_auto_paste,
            ..DaemonConfig::default()
        })
        .config_dir(config_dir)
        .with_clipboard_audio_dir()
        .clipboard(TestClipboardHandle::new().fail_copy_file())
        .audio(Arc::new(FakeAudioFactory::speech(16_000, 1_600, 1)))
        .platform(PlatformKind::MacOs)
        .spawn()
        .await;

        let clip_dir = harness.clip_dir().to_path_buf();

        harness.handle.start_recording();
        harness.wait_state(AppState::Recording).await;
        harness.handle.stop_recording();

        let (detail, _) = harness.wait_error().await;
        assert_eq!(
            detail.as_deref(),
            Some(pulsescribe_core::transcript_delivery::AUDIO_COPY_FAILED)
        );

        harness.shutdown().await;
        // The next start of the desktop app deletes leftover clipboard files.
        let removed = pulsescribe_daemon::cleanup_orphaned_clipboard_audio_files(&clip_dir, None);
        assert_eq!(removed, 0, "{case}");

        if config_dir_blocked {
            kept_dir = clip_dir.join("kept");
        }
        let kept: Vec<PathBuf> = fs::read_dir(&kept_dir)
            .unwrap()
            .flatten()
            .map(|entry| entry.path())
            .collect();
        assert_eq!(kept.len(), 1, "{case}: {kept:?}");
        let decoded = pulsescribe_audio::read_wav(&kept[0]).expect("kept WAV must be readable");
        assert!(!decoded.samples().is_empty());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
            assert_eq!((mode(&kept_dir), mode(&kept[0])), (0o700, 0o600), "{case}");
        }
    }
}

#[tokio::test]
async fn daemon_start_deletes_only_expired_kept_recordings() {
    let config_dir = tempfile::tempdir().unwrap();
    let kept_dir = AppPaths::new(config_dir.path()).kept_recordings_dir();
    // Used when a recording cannot be moved into the config directory.
    let clip_dir = pulsescribe_daemon::clipboard_audio_dir_for_config(config_dir.path());
    let fallback_dir = clip_dir.join("kept");
    let outside = tempfile::tempdir().unwrap();
    let days_ago = |path: PathBuf, days: u64| {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let file = fs::File::create(&path).unwrap();
        file.set_modified(std::time::SystemTime::now() - Duration::from_secs(days * 86_400))
            .unwrap();
        path
    };

    let expired = [
        days_ago(kept_dir.join("pulsescribe-old.wav"), 8),
        days_ago(fallback_dir.join("pulsescribe-old.wav"), 8),
    ];
    let untouched = [
        days_ago(kept_dir.join("pulsescribe-recent.wav"), 6),
        days_ago(kept_dir.join("interview.wav"), 30),
        days_ago(kept_dir.join("pulsescribe-notes.txt"), 30),
        days_ago(kept_dir.join("sub").join("pulsescribe-old.wav"), 30),
        days_ago(config_dir.path().join("pulsescribe-old.wav"), 30),
        days_ago(outside.path().join("pulsescribe-old.wav"), 30),
    ];
    #[cfg(unix)]
    let link = {
        let link = kept_dir.join("pulsescribe-link.wav");
        std::os::unix::fs::symlink(&untouched[5], &link).unwrap();
        link
    };

    let mut harness = LiveTestHarness::builder(DaemonConfig::default())
        .config_dir(config_dir)
        .spawn()
        .await;
    for path in &expired {
        assert!(!path.exists(), "{path:?} is older than 7 days");
    }
    for path in &untouched {
        assert!(path.exists(), "{path:?} must be kept");
    }
    #[cfg(unix)]
    assert!(link.is_symlink());

    harness.shutdown().await;
    let _ = fs::remove_dir_all(&clip_dir);
}

/// A kept-recordings folder replaced by a symlink must not make cleanup delete files elsewhere.
#[cfg(unix)]
#[tokio::test]
async fn daemon_start_does_not_follow_a_symlinked_kept_recordings_folder() {
    let config_dir = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let foreign = outside.path().join("pulsescribe-old.wav");
    let file = fs::File::create(&foreign).unwrap();
    file.set_modified(std::time::SystemTime::now() - Duration::from_secs(30 * 86_400))
        .unwrap();
    let kept_dir = AppPaths::new(config_dir.path()).kept_recordings_dir();
    std::os::unix::fs::symlink(outside.path(), kept_dir).unwrap();

    let mut harness = LiveTestHarness::builder(DaemonConfig::default())
        .config_dir(config_dir)
        .spawn()
        .await;
    assert!(foreign.exists());
    harness.shutdown().await;
}

#[tokio::test]
async fn daemon_adopts_preserved_clipboard_audio_on_startup_and_deletes_on_change() {
    let dir = tempfile::tempdir().unwrap();
    let clip_dir = pulsescribe_daemon::clipboard_audio_dir_for_config(dir.path());
    let (preserved, mut w1) =
        pulsescribe_daemon::create_clipboard_audio_wav_writer(&clip_dir).unwrap();
    w1.push_samples(&[0.2_f32; 800]).unwrap();
    w1.finalize().unwrap();
    let (orphan, mut w2) =
        pulsescribe_daemon::create_clipboard_audio_wav_writer(&clip_dir).unwrap();
    w2.push_samples(&[0.2_f32; 800]).unwrap();
    w2.finalize().unwrap();

    // Startup cleanup deletes orphan while keeping the file still on the clipboard.
    let removed =
        pulsescribe_daemon::cleanup_orphaned_clipboard_audio_files(&clip_dir, Some(&preserved));
    assert_eq!(removed, 1);
    assert!(!orphan.exists());
    assert!(preserved.exists());

    let mut harness = LiveTestHarness::builder(DaemonConfig::default())
        .config_dir(dir)
        .clipboard(
            TestClipboardHandle::new()
                .with_token(42)
                .with_initial_file(preserved.clone()),
        )
        .audio(Arc::new(FakeAudioFactory::speech(16_000, 1_600, 1)))
        .clipboard_watch(Duration::from_millis(20), Duration::from_millis(20))
        .platform(PlatformKind::MacOs)
        .spawn()
        .await;

    // Preserved file stays alive while token is unchanged, then deletes once clipboard changes.
    tokio::time::sleep(Duration::from_millis(70)).await;
    assert!(preserved.exists());

    harness.clipboard.bump_token();
    wait_file_removed(
        &preserved,
        "adopted clipboard audio file must delete automatically when clipboard changes",
    )
    .await;

    harness.shutdown().await;
    let _ = fs::remove_dir_all(&clip_dir);
}

#[tokio::test]
async fn audio_clipboard_auto_paste_pastes_file_and_preserves_until_clipboard_changes() {
    let mut config = DaemonConfig {
        recording_mode: RecordingMode::AudioClipboard,
        audio_auto_paste: true,
        ..DaemonConfig::default()
    };
    config.timings.done_display_hold = Duration::from_millis(20);

    let mut harness = LiveTestHarness::builder(config)
        .with_clipboard_audio_dir()
        .clipboard(TestClipboardHandle::new().with_token(5))
        .clipboard_watch(Duration::from_millis(20), Duration::from_millis(20))
        .app(Some("com.apple.Safari"), Some("Safari"))
        .platform(PlatformKind::MacOs)
        .spawn()
        .await;

    harness.handle.start_recording();
    harness.wait_state(AppState::Recording).await;
    harness.handle.stop_recording();

    assert_eq!(
        harness.wait_done().await.as_deref(),
        Some("Audio pasted into Safari")
    );

    let pasted_path = {
        let files = harness.clipboard.pasted_files();
        assert_eq!(files.len(), 1);
        files[0].clone()
    };
    assert!(
        pasted_path.exists(),
        "auto-pasted WAV must stay on disk while referenced by the clipboard"
    );

    harness.clipboard.bump_token();
    wait_file_removed(
        &pasted_path,
        "auto-pasted WAV must be deleted once clipboard contents change",
    )
    .await;

    harness.shutdown().await;
}

#[tokio::test]
async fn audio_clipboard_auto_paste_shortcut_failure_keeps_file_tracked_for_manual_paste() {
    let mut harness = LiveTestHarness::builder(DaemonConfig {
        recording_mode: RecordingMode::AudioClipboard,
        audio_auto_paste: true,
        ..DaemonConfig::default()
    })
    .with_clipboard_audio_dir()
    .clipboard(
        TestClipboardHandle::new()
            .with_token(7)
            .fail_paste_shortcut(),
    )
    .audio(Arc::new(FakeAudioFactory::speech(16_000, 1_600, 1)))
    .clipboard_watch(Duration::from_millis(20), Duration::from_millis(20))
    .platform(PlatformKind::MacOs)
    .spawn()
    .await;

    harness.handle.start_recording();
    harness.wait_state(AppState::Recording).await;
    harness.handle.stop_recording();

    let (detail, _) = harness.wait_error().await;
    assert_eq!(
        detail.as_deref(),
        Some(pulsescribe_core::transcript_delivery::AUDIO_PASTE_FAILED_MACOS)
    );
    assert_eq!(
        detail
            .as_deref()
            .and_then(pulsescribe_core::transcript_delivery::delivery_hint),
        Some(pulsescribe_core::transcript_delivery::AUDIO_PASTE_FAILED_HINT)
    );

    let copied_path = {
        let files = harness.clipboard.copied_files();
        assert_eq!(files.len(), 1);
        files[0].clone()
    };
    assert!(
        copied_path.exists(),
        "WAV must remain available for manual Cmd+V after paste-shortcut failure"
    );

    harness.clipboard.bump_token();
    wait_file_removed(
        &copied_path,
        "fallback WAV must still auto-delete once clipboard contents change",
    )
    .await;

    harness.shutdown().await;
}

#[tokio::test]
async fn secondary_hotkey_triggers_audio_clipboard_when_primary_mode_is_transcribe() {
    let hotkeys = Arc::new(ManualHotkeyBackend::new());
    // Primary mode is Transcribe (with NO API keys!) while secondary hotkey triggers AudioClipboard.
    let config = DaemonConfig {
        recording_mode: RecordingMode::Transcribe,
        audio_auto_paste: true,
        hotkeys: HotkeyBinding::with_secondary(None, Some("fn".into()), Some("f18".into()), None),
        ..DaemonConfig::default()
    };

    let mut harness = LiveTestHarness::builder(config)
        .with_clipboard_audio_dir()
        .clipboard(TestClipboardHandle::new().with_token(300))
        .hotkeys(Arc::clone(&hotkeys) as Arc<dyn HotkeyBackend>)
        .audio(Arc::new(FakeAudioFactory::speech(16_000, 1_600, 1)))
        .clipboard_watch(Duration::from_millis(20), Duration::from_millis(20))
        .app(None, Some("Safari"))
        .platform(PlatformKind::MacOs)
        .spawn()
        .await;

    hotkeys.emit(HotkeyEvent::SecondaryToggle);
    harness.wait_state(AppState::Recording).await;
    hotkeys.emit(HotkeyEvent::SecondaryToggle);

    assert_eq!(
        harness.wait_done().await.as_deref(),
        Some("Audio pasted into Safari")
    );

    let pasted_path = {
        let files = harness.clipboard.pasted_files();
        assert_eq!(files.len(), 1);
        files[0].clone()
    };
    assert!(pasted_path.exists());

    harness.clipboard.bump_token();
    wait_file_removed(
        &pasted_path,
        "secondary-hotkey WAV must auto-delete once clipboard changes",
    )
    .await;

    harness.shutdown().await;
}

#[tokio::test]
async fn audio_clipboard_keeps_recording_when_microphone_disconnects() {
    let mut harness = LiveTestHarness::builder(DaemonConfig {
        recording_mode: RecordingMode::AudioClipboard,
        audio_auto_paste: true,
        ..DaemonConfig::default()
    })
    .with_clipboard_audio_dir()
    .audio(Arc::new(FakeAudioFactory::disconnect_after(
        16_000,
        1_600,
        "device disconnected",
    )))
    .clipboard_watch(Duration::from_millis(10), Duration::from_secs(60))
    .platform(PlatformKind::MacOs)
    .spawn()
    .await;

    // The recording is never stopped by the user; the device error ends it.
    harness.handle.start_recording();
    let (detail, _) = harness.wait_error().await;
    assert_eq!(
        detail.as_deref(),
        Some(pulsescribe_core::transcript_delivery::AUDIO_INTERRUPTED)
    );
    assert!(
        harness.clipboard.pasted_files().is_empty(),
        "an interrupted recording must never be pasted automatically"
    );

    let path = harness.clipboard.copied_files()[0].clone();
    let decoded = pulsescribe_audio::read_wav(&path).expect("partial WAV must be valid");
    assert_eq!(decoded.samples().len(), 1_600);

    // Still readable after leaving the clipboard, but removed when the daemon exits.
    harness.clipboard.bump_token();
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(path.exists());
    harness.shutdown().await;
    assert!(!path.exists());
}

/// Dictate until the microphone fails on its own and expect `expected` to be copied, not pasted.
async fn assert_interrupted_dictation_is_copied(builder: LiveTestBuilder, expected: &str) {
    let mut harness = builder
        .audio(Arc::new(FakeAudioFactory::disconnect_after(
            16_000,
            1_600,
            "device disconnected",
        )))
        .spawn()
        .await;

    harness.handle.start_recording();
    let (detail, error) = harness.wait_error().await;
    assert_eq!(
        detail.as_deref(),
        Some(pulsescribe_core::transcript_delivery::TRANSCRIPT_INTERRUPTED)
    );
    assert_eq!(error, None);
    // Only pasting restores the previous clipboard, so the copied text stays there.
    assert!(harness.clipboard.pasted().is_empty());
    assert_eq!(harness.clipboard.copied(), [expected]);

    harness.shutdown().await;
    let history = harness.history(5);
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].text, expected);
}

fn local_config() -> DaemonConfig {
    DaemonConfig {
        mode: DaemonMode::Local,
        streaming: false,
        ..DaemonConfig::default()
    }
}

#[tokio::test]
async fn local_dictation_is_transcribed_and_copied_when_microphone_disconnects() {
    let local = Arc::new(FakeLocalEngine::fixed("Lokales Transkript"));
    let builder = LiveTestHarness::builder(local_config())
        .local(Arc::clone(&local) as Arc<dyn LocalTranscriber>);
    assert_interrupted_dictation_is_copied(builder, "Lokales Transkript").await;
    assert_eq!(local.seen_sample_counts(), [1_600]);
}

#[tokio::test]
async fn cloud_dictation_is_refined_and_copied_when_microphone_disconnects() {
    let (openai_url, _openai_req) =
        spawn_http_mock(MockHttpResponse::ok_json(r#"{"text":"ähm hallo welt"}"#)).await;
    let (refine_url, _refine_req) = spawn_http_mock(MockHttpResponse::ok_json(
        r#"{"choices":[{"message":{"content":"Hallo Welt."}}]}"#,
    ))
    .await;
    let config = DaemonConfig {
        mode: DaemonMode::OpenAi,
        streaming: false,
        refine: true,
        refine_provider: Some("groq".to_owned()),
        ..DaemonConfig::default()
    }
    .with_provider_env("OPENAI_API_KEY", "sk-mock-openai")
    .with_provider_env("GROQ_API_KEY", "gsk-mock-groq");
    let builder = LiveTestHarness::builder(config).endpoints(ProviderEndpoints {
        openai_base_url: Some(openai_url),
        refine_base_url: Some(refine_url),
        ..ProviderEndpoints::default()
    });
    assert_interrupted_dictation_is_copied(builder, "Hallo Welt.").await;
}

/// Deepgram stand-in for one connection that answers `Finalize` with `transcript`.
async fn spawn_deepgram_mock(transcript: &'static str) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let ws_url = format!("ws://{}/v1/listen", listener.local_addr().unwrap());
    tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut ws = accept_async(stream).await.unwrap();
        while let Some(Ok(msg)) = ws.next().await {
            let Message::Text(txt) = msg else { continue };
            if txt.contains("Finalize") {
                let final_msg = serde_json::json!({
                    "type": "Results",
                    "is_final": true,
                    "from_finalize": true,
                    "channel": { "alternatives": [{ "transcript": transcript }] }
                });
                let _ = ws.send(Message::Text(final_msg.to_string().into())).await;
            } else if txt.contains("CloseStream") {
                let _ = ws.close(None).await;
                break;
            }
        }
    });
    ws_url
}

async fn streaming_builder(transcript: &'static str) -> LiveTestBuilder {
    let config = DaemonConfig {
        mode: DaemonMode::Deepgram,
        streaming: true,
        deepgram_warm_websocket: false,
        ..DaemonConfig::default()
    }
    .with_provider_env("DEEPGRAM_API_KEY", "dg-mock")
    .with_provider_env("PULSESCRIBE_DEEPGRAM_TAIL_PADDING_SECONDS", "0");
    LiveTestHarness::builder(config).endpoints(ProviderEndpoints {
        deepgram_ws_url: Some(spawn_deepgram_mock(transcript).await),
        ..ProviderEndpoints::default()
    })
}

#[tokio::test]
async fn streaming_dictation_is_copied_when_microphone_disconnects() {
    let builder = streaming_builder("Gestreamtes Transkript").await;
    assert_interrupted_dictation_is_copied(builder, "Gestreamtes Transkript").await;
}

#[tokio::test]
async fn microphone_error_remains_when_nothing_can_be_rescued() {
    let silence = (0.0, 1_600);
    let speech = (0.25, 1_600);
    let (rejecting_url, _req) = spawn_http_mock(MockHttpResponse::error(401, "{}")).await;
    let rejecting_cloud = LiveTestHarness::builder(
        DaemonConfig {
            mode: DaemonMode::OpenAi,
            streaming: false,
            ..DaemonConfig::default()
        }
        .with_provider_env("OPENAI_API_KEY", "sk-mock-openai"),
    )
    .endpoints(ProviderEndpoints {
        openai_base_url: Some(rejecting_url),
        ..ProviderEndpoints::default()
    });
    let local = |text: &str| {
        LiveTestHarness::builder(local_config()).local(Arc::new(FakeLocalEngine::fixed(text)))
    };

    for (case, chunk, builder) in [
        ("local silence", silence, local("unused")),
        (
            "streamed silence",
            silence,
            streaming_builder("unused").await,
        ),
        ("empty transcript", speech, local("")),
        ("failed transcription", speech, rejecting_cloud),
    ] {
        let mut harness = builder
            .audio(Arc::new(FakeAudioFactory::disconnect_after_chunk(
                16_000,
                chunk,
                "device disconnected",
            )))
            .spawn()
            .await;
        harness.handle.start_recording();
        let (_, error) = harness.wait_error().await;
        assert_eq!(
            error.map(|err| err.code),
            Some(DaemonErrorCode::MicrophoneUnavailable),
            "{case}"
        );
        assert!(harness.clipboard.copied().is_empty(), "{case}");
        harness.shutdown().await;
        assert!(harness.history(5).is_empty(), "{case}");
    }
}

#[tokio::test]
async fn test_dictation_still_fails_when_microphone_disconnects() {
    let mut harness = LiveTestHarness::builder(local_config())
        .local(Arc::new(FakeLocalEngine::fixed("unused")))
        .audio(Arc::new(FakeAudioFactory::disconnect_after(
            16_000,
            1_600,
            "device disconnected",
        )))
        .spawn()
        .await;

    harness.handle.start_test();
    let result = harness
        .wait_until(Duration::from_secs(5), |e| {
            matches!(e, DaemonEvent::TestTranscript { .. })
        })
        .await;
    let DaemonEvent::TestTranscript { text, error, .. } = result else {
        unreachable!("filtered above");
    };
    assert!(text.is_empty());
    assert!(error.is_some());
    let (_, error) = harness.wait_error().await;
    assert_eq!(error.unwrap().code, DaemonErrorCode::MicrophoneUnavailable);
    assert!(harness.clipboard.copied().is_empty());
    harness.shutdown().await;
}

/// Clipboard contents, files, and history after one audio-clipboard run with `audio_refine`.
struct AudioRefineRun {
    final_state: AppState,
    detail: Option<String>,
    pasted: Vec<String>,
    copied_files: Vec<PathBuf>,
    pasted_files: Vec<PathBuf>,
    temp_files: usize,
    history: Vec<TranscriptEntry>,
}

/// `local` is the configured transcription provider; without it, Deepgram has no key and fails.
async fn run_audio_refine(
    refine_url: &str,
    local: Option<Arc<dyn LocalTranscriber>>,
) -> AudioRefineRun {
    let config = DaemonConfig {
        mode: if local.is_some() {
            DaemonMode::Local
        } else {
            DaemonMode::Deepgram
        },
        recording_mode: RecordingMode::AudioClipboard,
        audio_auto_paste: true,
        audio_refine: true,
        refine_provider: Some("openai_compatible".to_owned()),
        refine_model: Some("audio-model".to_owned()),
        ..DaemonConfig::default()
    }
    .with_provider_env("PULSESCRIBE_REFINE_BASE_URL", refine_url)
    .with_provider_env("PULSESCRIBE_REFINE_REASONING_EFFORT", "low");

    let mut builder = LiveTestHarness::builder(config)
        .with_clipboard_audio_dir()
        .app(Some("Mail"), Some("Apple Mail"))
        .platform(PlatformKind::MacOs);
    if let Some(engine) = local {
        builder = builder.local(engine);
    }
    let mut harness = builder.spawn().await;

    harness.handle.start_recording();
    harness.wait_state(AppState::Recording).await;
    harness.handle.stop_recording();
    harness.wait_state(AppState::Refining).await;

    let finished = harness
        .wait_until(Duration::from_secs(5), |e| {
            matches!(
                e,
                DaemonEvent::StateChanged {
                    state: AppState::Done | AppState::Error | AppState::NoSpeech,
                    ..
                }
            )
        })
        .await;
    let DaemonEvent::StateChanged {
        state: final_state,
        detail,
        ..
    } = finished
    else {
        unreachable!("filtered above");
    };
    let temp_files = fs::read_dir(harness.clip_dir()).unwrap().count();
    harness.shutdown().await;

    AudioRefineRun {
        final_state,
        detail,
        pasted: harness.clipboard.pasted(),
        copied_files: harness.clipboard.copied_files(),
        pasted_files: harness.clipboard.pasted_files(),
        temp_files,
        history: harness.history(5),
    }
}

#[tokio::test]
async fn audio_refine_sends_recording_with_app_prompt_and_pastes_text() {
    let (url, req_rx) = spawn_http_mock(MockHttpResponse::ok_json(
        r#"{"choices":[{"finish_reason":"stop","message":{"content":"Hallo Welt."}}]}"#,
    ))
    .await;
    let run = run_audio_refine(&url, None).await;

    assert_eq!(run.final_state, AppState::Done);
    assert_eq!(run.pasted, ["Hallo Welt."]);
    assert!(run.copied_files.is_empty());
    assert_eq!(run.temp_files, 0, "the recording is deleted after success");
    assert_eq!(run.history.len(), 1);
    assert_eq!(run.history[0].text, "Hallo Welt.");
    assert_eq!(run.history[0].mode.as_deref(), Some("audio_clipboard"));
    assert!(run.history[0].refined);

    let request = req_rx.await.unwrap();
    assert_eq!(request.method, "POST");
    assert_eq!(request.target, "/v1/chat/completions");
    let body = request.body_text();
    assert!(
        body.contains("E-Mail"),
        "frontmost Mail selects the email prompt"
    );
    assert!(body.contains(r#""reasoning_effort":"low""#));
    // "OggS" + version byte, base64-encoded.
    assert!(body.contains(r#""format":"ogg""#) && body.contains("T2dnUw"));
}

#[tokio::test]
async fn audio_refine_copies_recording_when_no_provider_can_transcribe_it() {
    let (url, _req_rx) = spawn_http_mock(MockHttpResponse::ok_json(
        r#"{"error":{"message":"audio not supported"}}"#,
    ))
    .await;
    let run = run_audio_refine(&url, None).await;

    assert_eq!(run.final_state, AppState::Error);
    assert_eq!(
        run.detail.as_deref(),
        Some(RefineFailure::NoAnswer.audio_copied_status().as_str())
    );
    assert_eq!(run.copied_files.len(), 1);
    assert_eq!(run.temp_files, 1, "the recording stays available");
    assert!(run.pasted.is_empty() && run.history.is_empty());
    assert!(
        run.pasted_files.is_empty(),
        "the fallback file must never be pasted automatically"
    );
}

/// Base URL of a local port nobody listens on.
async fn unreachable_url() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    format!("http://{}/v1", listener.local_addr().unwrap())
}

#[tokio::test]
async fn audio_refine_transcribes_with_the_configured_provider_when_the_server_is_unreachable() {
    let local = Arc::new(FakeLocalEngine::fixed("Hallo Welt"));
    let run = run_audio_refine(
        &unreachable_url().await,
        Some(Arc::clone(&local) as Arc<dyn LocalTranscriber>),
    )
    .await;

    assert_eq!(run.final_state, AppState::Done);
    assert_eq!(
        run.detail.as_deref(),
        Some(RefineFailure::Unreachable.transcribed_status().as_str())
    );
    assert_eq!(local.transcribe_calls(), 1);
    assert_eq!(run.pasted, ["Hallo Welt"]);
    assert!(run.copied_files.is_empty());
    assert_eq!(run.temp_files, 0, "the text replaces the recording");
    assert_eq!(run.history.len(), 1);
    assert_eq!(run.history[0].mode.as_deref(), Some("local"));
    assert!(!run.history[0].refined);
}

#[tokio::test]
async fn audio_refine_keeps_the_recording_when_the_fallback_hears_nothing() {
    let local = Arc::new(FakeLocalEngine::fixed(" "));
    let run = run_audio_refine(&unreachable_url().await, Some(local)).await;

    assert_eq!(run.final_state, AppState::Error);
    assert_eq!(
        run.detail.as_deref(),
        Some(RefineFailure::Unreachable.audio_copied_status().as_str())
    );
    assert_eq!(run.copied_files.len(), 1);
    assert!(run.pasted.is_empty());
}

#[tokio::test]
async fn audio_refine_fallback_never_downloads_a_missing_local_model() {
    let run = run_audio_refine(
        &unreachable_url().await,
        Some(Arc::new(FakeLocalEngine::missing_model())),
    )
    .await;

    assert_eq!(run.final_state, AppState::Error);
    assert_eq!(run.copied_files.len(), 1);
}
