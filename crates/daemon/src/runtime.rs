//! Async dictation daemon runtime actor wiring [`DaemonStateMachine`], platform adapters,
//! history persistence, hot-reload polling, and a pluggable [`DictationBackend`].

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use pulsescribe_core::transcript_delivery::{
    audio_paste_failed_message, RefineFailure, AUDIO_COPIED, AUDIO_COPY_FAILED, AUDIO_PASTED,
    TRANSCRIPT_INTERRUPTED,
};
use pulsescribe_core::{
    lock_unpoisoned, AppState, DaemonStatusError, DeliveryOutcome, FilePasteResult, HistoryStore,
    PreferencesStore, TranscriptClipboardBackend, TranscriptDelivery,
};
use pulsescribe_platform::{
    AppDetector, HotkeyBinding, HotkeyCallback, HotkeyEvent, HotkeyRegistration, SoundName,
};
use serde::Serialize;
use tokio::sync::{broadcast, mpsc, oneshot, watch};
use tokio::task::JoinHandle;

use crate::clipboard_audio::{
    clipboard_audio_dir_for_config, is_clipboard_audio_file_in_dir, remove_clipboard_audio_file,
};
use crate::config::{DaemonConfig, RecordingMode, ReloadTracker};
use crate::events::{DaemonEvent, DaemonEventBus};
use crate::platform_bundle::DaemonPlatform;
use crate::state_machine::{AudioFallback, DaemonAction, DaemonStateMachine};

/// Default interval for polling `~/.pulsescribe/.env` changes.
pub const DEFAULT_RELOAD_POLL_INTERVAL: Duration = Duration::from_secs(1);

/// Default interval for checking whether a temporary audio file is still on the OS clipboard.
pub const DEFAULT_CLIPBOARD_WATCH_INTERVAL: Duration = Duration::from_secs(1);

/// Default time a temporary audio file stays on disk after it left the clipboard.
///
/// Browsers and Electron apps read pasted files lazily (on upload or send), so deleting right away
/// would break attachments that were already pasted.
pub const DEFAULT_CLIPBOARD_AUDIO_DELETE_DELAY: Duration = Duration::from_secs(5 * 60);

/// Events pushed from an active [`DictationBackend`] capture/transcription session into the runtime.
#[derive(Debug, Clone, PartialEq)]
pub enum PipelineEvent {
    CaptureStarted,
    AudioLevel(f32),
    SpeechDetected,
    /// Batch capture reached the maximum buffer duration and stopped automatically to transcribe.
    CaptureLimitReached,
    /// The microphone failed with this error after speech was recorded, which is now transcribed.
    CaptureInterrupted(DaemonStatusError),
    InterimText(String),
    /// Emitted periodically while downloading a missing local model on demand during `Transcribing`
    /// so the stall watchdog refreshes as long as bytes are actively streaming and the overlay can
    /// display live download progress (`update_detail == true`).
    ModelDownloadProgress {
        detail: Option<String>,
        update_detail: bool,
    },
    /// Batch transcription of a recording of length `audio` begins; long recordings legitimately
    /// take longer than the configured stall timeout.
    TranscriptionStarted {
        audio: Duration,
    },
    /// The refine model returned no text; the unrefined transcript follows in `TranscriptReady`.
    TextRefinementFailed,
    /// `watchdog_timeout` extends the stall watchdog for requests that may take longer.
    RefiningStarted {
        watchdog_timeout: Option<Duration>,
    },
    /// The refine model failed; the configured provider now transcribes the recording.
    RefineFallbackStarted {
        failure: RefineFailure,
        watchdog_timeout: Duration,
    },
    TranscriptReady {
        text: String,
        duration_secs: Option<f64>,
    },
    /// Recorded temporary WAV file ready to be copied onto the OS clipboard (`None` = no speech).
    /// `fallback` marks files copied because the capture or its refinement failed.
    AudioFileReady {
        path: Option<PathBuf>,
        duration_secs: Option<f64>,
        fallback: Option<AudioFallback>,
    },
    Failed(DaemonStatusError),
}

/// Control channels returned by [`DictationBackend::start_session`] for stopping or aborting a run.
#[derive(Debug, Default)]
pub struct ActiveSession {
    pub stop_tx: Option<oneshot::Sender<()>>,
    pub cancel_tx: Option<oneshot::Sender<()>>,
}

impl ActiveSession {
    pub fn new(stop_tx: oneshot::Sender<()>, cancel_tx: oneshot::Sender<()>) -> Self {
        Self {
            stop_tx: Some(stop_tx),
            cancel_tx: Some(cancel_tx),
        }
    }

    pub fn stop(&mut self) {
        if let Some(tx) = self.stop_tx.take() {
            let _ = tx.send(());
        }
    }

    pub fn cancel(&mut self) {
        // Send cancel before dropping `stop_tx` so listeners selecting on both receivers observe
        // an explicit cancellation signal first.
        if let Some(tx) = self.cancel_tx.take() {
            let _ = tx.send(());
        }
        self.stop_tx = None;
    }
}

/// Pluggable audio capture + transcription + optional refinement engine driven by [`DaemonRuntime`].
///
/// Receives `app_detector` so implementations can query [`AppDetector::frontmost_app`] (process
/// identifier for LLM context routing) off the Tokio worker thread.
pub trait DictationBackend: Send + Sync {
    fn start_session(
        &self,
        run_id: u64,
        config: DaemonConfig,
        is_test: bool,
        app_detector: Arc<dyn AppDetector>,
        event_tx: mpsc::UnboundedSender<(u64, PipelineEvent)>,
    ) -> ActiveSession;
}

/// Optional timing and feature switches for [`DaemonRuntime::spawn`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DaemonRuntimeOptions {
    pub enable_reload_watcher: bool,
    pub reload_poll_interval: Duration,
    pub clipboard_watch_interval: Duration,
    pub clipboard_audio_delete_delay: Duration,
    /// Defer initial hotkey registration until [`DaemonHandle::ensure_hotkeys_registered`] is
    /// called (used on macOS desktop startup so Carbon FFI never dispatches before AppKit's main
    /// run loop is pumping `_dispatch_main_q`).
    pub defer_hotkey_registration: bool,
}

impl Default for DaemonRuntimeOptions {
    fn default() -> Self {
        Self {
            enable_reload_watcher: true,
            reload_poll_interval: DEFAULT_RELOAD_POLL_INTERVAL,
            clipboard_watch_interval: DEFAULT_CLIPBOARD_WATCH_INTERVAL,
            clipboard_audio_delete_delay: DEFAULT_CLIPBOARD_AUDIO_DELETE_DELAY,
            defer_hotkey_registration: false,
        }
    }
}

struct DynClipboardRef<'a>(&'a mut (dyn TranscriptClipboardBackend + Send));

impl TranscriptClipboardBackend for DynClipboardRef<'_> {
    fn paste_transcript(&mut self, text: &str) -> bool {
        self.0.paste_transcript(text)
    }

    fn copy_transcript(&mut self, text: &str) -> bool {
        self.0.copy_transcript(text)
    }

    fn copy_file(&mut self, path: &Path) -> Result<Option<u64>, String> {
        self.0.copy_file(path)
    }

    fn paste_file(
        &mut self,
        path: &Path,
        cancel_flag: Option<&AtomicBool>,
    ) -> Result<FilePasteResult, String> {
        self.0.paste_file(path, cancel_flag)
    }

    fn clipboard_change_token(&self) -> Option<u64> {
        self.0.clipboard_change_token()
    }

    fn read_file(&self) -> Result<Option<PathBuf>, String> {
        self.0.read_file()
    }
}

struct TrackedClipboardAudio {
    path: PathBuf,
    change_token: Option<u64>,
}

struct PendingHistoryEntry {
    text: String,
    mode: Option<String>,
    language: Option<String>,
    refined: bool,
    target_app: Option<String>,
}

enum RuntimeCommand {
    Hotkey(HotkeyEvent),
    StartRecording,
    StopRecording,
    StartTest,
    Cancel,
    SetTestHotkeyMode(bool),
    StartHotkeyCapture(oneshot::Sender<HotkeyCaptureStart>),
    StopHotkeyCapture,
    EnsureHotkeysRegistered,
    SetLoading(Option<String>),
    FinishLoading,
    ReloadConfig,
    ReloadConfigSync(oneshot::Sender<Option<DaemonConfig>>),
    RecordLastTranscript(String),
    CopyLastTranscript(oneshot::Sender<&'static str>),
    DeliveryFinished {
        run_id: u64,
        text: String,
        outcome: DeliveryOutcome,
        target_app: Option<String>,
        duration_secs: Option<f64>,
    },
    AudioDeliveryFinished {
        run_id: u64,
        path: PathBuf,
        outcome: DeliveryOutcome,
        file_on_clipboard: bool,
        change_token: Option<u64>,
        target_app: Option<String>,
        duration_secs: Option<f64>,
    },
    ClipboardAudioSuperseded {
        expected_path: PathBuf,
    },
    AdoptClipboardAudio {
        path: PathBuf,
        change_token: Option<u64>,
    },
    ConfigReloadLoaded(Box<DaemonConfig>),
    WatchdogTimeout {
        run_id: u64,
        token: u64,
    },
    IdleReset(u64),
    Shutdown(Option<oneshot::Sender<()>>),
}

/// Answer to [`DaemonHandle::start_hotkey_capture`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HotkeyCaptureStart {
    /// The global hotkeys are released and every key can be recorded.
    Ready,
    /// Like [`Self::Ready`], but macOS does not let PulseScribe listen for Fn.
    ReadyWithoutFn,
    /// Nothing changed: a dictation is running, and its hotkey must stay able to stop it.
    Busy,
}

type DaemonStatusSnapshot = (AppState, Option<String>, Option<DaemonStatusError>);

/// Thread-safe, cheap-to-clone handle used by Tray, Native Overlay, Tauri WebView, and CLI to
/// control and observe a running [`DaemonRuntime`].
#[derive(Clone)]
pub struct DaemonHandle {
    cmd_tx: mpsc::UnboundedSender<RuntimeCommand>,
    event_bus: DaemonEventBus,
    state_rx: watch::Receiver<AppState>,
    status_rx: watch::Receiver<DaemonStatusSnapshot>,
    config_rx: watch::Receiver<DaemonConfig>,
    history: Arc<HistoryStore>,
}

impl DaemonHandle {
    pub fn subscribe(&self) -> broadcast::Receiver<DaemonEvent> {
        self.event_bus.subscribe()
    }

    pub fn history_store(&self) -> Arc<HistoryStore> {
        Arc::clone(&self.history)
    }

    pub fn state(&self) -> AppState {
        *self.state_rx.borrow()
    }

    pub fn status_snapshot(&self) -> (AppState, Option<String>, Option<DaemonStatusError>) {
        self.status_rx.borrow().clone()
    }

    pub fn config(&self) -> DaemonConfig {
        self.config_rx.borrow().clone()
    }

    pub fn toggle_recording(&self) {
        let _ = self
            .cmd_tx
            .send(RuntimeCommand::Hotkey(HotkeyEvent::Toggle));
    }

    pub fn start_recording(&self) {
        let _ = self.cmd_tx.send(RuntimeCommand::StartRecording);
    }

    pub fn stop_recording(&self) {
        let _ = self.cmd_tx.send(RuntimeCommand::StopRecording);
    }

    pub fn start_test(&self) {
        let _ = self.cmd_tx.send(RuntimeCommand::StartTest);
    }

    pub fn cancel(&self) {
        let _ = self.cmd_tx.send(RuntimeCommand::Cancel);
    }

    pub fn set_test_hotkey_mode(&self, enabled: bool) {
        let _ = self.cmd_tx.send(RuntimeCommand::SetTestHotkeyMode(enabled));
    }

    /// Release the global hotkeys so the settings window can record keys without triggering them.
    /// On macOS, Fn is reported as [`DaemonEvent::CapturedFnKey`] until
    /// [`Self::stop_hotkey_capture`].
    pub async fn start_hotkey_capture(&self) -> HotkeyCaptureStart {
        let (tx, rx) = oneshot::channel();
        let _ = self.cmd_tx.send(RuntimeCommand::StartHotkeyCapture(tx));
        rx.await.unwrap_or(HotkeyCaptureStart::Busy)
    }

    /// Register the configured hotkeys again after [`Self::start_hotkey_capture`].
    pub fn stop_hotkey_capture(&self) {
        let _ = self.cmd_tx.send(RuntimeCommand::StopHotkeyCapture);
    }

    /// Retry global hotkey registration if configured hotkeys are not completely registered
    /// (for example after macOS Input Monitoring permission is granted).
    pub fn ensure_hotkeys_registered(&self) {
        let _ = self.cmd_tx.send(RuntimeCommand::EnsureHotkeysRegistered);
    }

    /// Enter or update `AppState::Loading` (e.g., while downloading/loading a local ASR model).
    pub fn set_loading(&self, detail: Option<String>) {
        let _ = self.cmd_tx.send(RuntimeCommand::SetLoading(detail));
    }

    /// Leave `AppState::Loading` back to `AppState::Idle`.
    pub fn finish_loading(&self) {
        let _ = self.cmd_tx.send(RuntimeCommand::FinishLoading);
    }

    pub fn reload_config(&self) {
        let _ = self.cmd_tx.send(RuntimeCommand::ReloadConfig);
    }

    /// Trigger a configuration reload and wait until the reloaded [`DaemonConfig`] has been
    /// applied to [`Self::config`]. Returns `None` immediately when a dictation run is active
    /// (marking the reload pending) or if the runtime shuts down.
    pub async fn reload_config_and_wait(&self) -> Option<DaemonConfig> {
        let (tx, rx) = oneshot::channel();
        if self
            .cmd_tx
            .send(RuntimeCommand::ReloadConfigSync(tx))
            .is_err()
        {
            return None;
        }
        rx.await.ok().flatten()
    }

    /// Store a transcript produced outside live dictation (e.g., audio-file transcription)
    /// so [`Self::copy_last_transcript`] can recover it without modifying the clipboard now.
    pub fn record_last_transcript(&self, text: impl Into<String>) {
        let _ = self
            .cmd_tx
            .send(RuntimeCommand::RecordLastTranscript(text.into()));
    }

    pub async fn copy_last_transcript(&self) -> Option<&'static str> {
        let (tx, rx) = oneshot::channel();
        if self
            .cmd_tx
            .send(RuntimeCommand::CopyLastTranscript(tx))
            .is_err()
        {
            return None;
        }
        rx.await.ok()
    }

    /// Request graceful shutdown and wait until the runtime finishes draining pending history,
    /// delivery, reload, sound, and hotkey cleanup tasks.
    pub async fn shutdown(&self) {
        let (tx, rx) = oneshot::channel();
        if self.cmd_tx.send(RuntimeCommand::Shutdown(Some(tx))).is_ok() {
            let _ = rx.await;
        }
    }
}

/// Running dictation daemon actor and its background task handle.
pub struct DaemonRuntime {
    handle: DaemonHandle,
    join_handle: JoinHandle<Option<Box<dyn HotkeyRegistration>>>,
}

impl DaemonRuntime {
    /// Start the unified daemon actor on the current Tokio runtime.
    pub async fn spawn(
        store: Arc<PreferencesStore>,
        initial_config: DaemonConfig,
        platform: DaemonPlatform,
        backend: Arc<dyn DictationBackend>,
        options: DaemonRuntimeOptions,
    ) -> Self {
        let event_bus = DaemonEventBus::default();
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let (pipeline_tx, pipeline_rx) = mpsc::unbounded_channel();
        let (state_tx, state_rx) = watch::channel(AppState::Idle);
        let (status_tx, status_rx) = watch::channel((AppState::Idle, None, None));
        let (config_tx, config_rx) = watch::channel(initial_config.clone());

        let history = Arc::new(HistoryStore::new(store.paths().config_dir()));

        let handle = DaemonHandle {
            cmd_tx: cmd_tx.clone(),
            event_bus: event_bus.clone(),
            state_rx,
            status_rx,
            config_rx,
            history: Arc::clone(&history),
        };

        let (reload_shutdown_tx, mut reload_shutdown_rx) = watch::channel(false);
        let reload_task = if options.enable_reload_watcher {
            let tracker_paths = store.paths().clone();
            // Capture the initial `.env` baseline before `spawn` returns so immediate post-spawn
            // edits are never absorbed into the baseline snapshot.
            let initial_tracker =
                tokio::task::spawn_blocking(move || ReloadTracker::new(&tracker_paths))
                    .await
                    .ok();
            initial_tracker.map(|mut tracker| {
                let reload_cmd_tx = cmd_tx.clone();
                let interval = options.reload_poll_interval.max(Duration::from_millis(50));
                tokio::spawn(async move {
                    let mut ticker = tokio::time::interval(interval);
                    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                    // Consume initial immediate tick so startup doesn't trigger a redundant poll.
                    ticker.tick().await;
                    loop {
                        tokio::select! {
                            biased;
                            changed = reload_shutdown_rx.changed() => {
                                if changed.is_err() || *reload_shutdown_rx.borrow() {
                                    break;
                                }
                            }
                            _ = ticker.tick() => {
                                if *reload_shutdown_rx.borrow() {
                                    break;
                                }
                                let res = tokio::task::spawn_blocking(move || {
                                    let changed = tracker.poll_changed();
                                    (tracker, changed)
                                })
                                .await;
                                match res {
                                    Ok((updated, changed)) => {
                                        tracker = updated;
                                        if changed
                                            && reload_cmd_tx
                                                .send(RuntimeCommand::ReloadConfig)
                                                .is_err()
                                        {
                                            break;
                                        }
                                    }
                                    Err(_) => break,
                                }
                            }
                        }
                    }
                })
            })
        } else {
            None
        };

        // Serialized FIFO history writer (preserves chronological JSONL order and drains on shutdown).
        let history_app_detector = Arc::clone(&platform.app_detector);
        let (history_tx, mut history_rx) = mpsc::unbounded_channel::<PendingHistoryEntry>();
        let history_writer_task = tokio::spawn(async move {
            while let Some(item) = history_rx.recv().await {
                let history = Arc::clone(&history);
                let app_detector = Arc::clone(&history_app_detector);
                let _ = tokio::task::spawn_blocking(move || {
                    let app_ctx = item.target_app.or_else(|| app_detector.frontmost_app());
                    if let Err(err) = history.save_transcript(
                        &item.text,
                        item.mode.as_deref(),
                        item.language.as_deref(),
                        item.refined,
                        app_ctx.as_deref(),
                    ) {
                        tracing::warn!(error = %err, "failed to save transcript history");
                    }
                })
                .await;
            }
        });

        // Serialized sound playback worker so cold asset loads / Win32 alias lookups never stall
        // Tokio worker threads.
        let sound_player = Arc::clone(&platform.sound);
        let (sound_tx, mut sound_rx) = mpsc::unbounded_channel::<SoundName>();
        let sound_task = tokio::spawn(async move {
            while let Some(sound) = sound_rx.recv().await {
                let player = Arc::clone(&sound_player);
                let _ = tokio::task::spawn_blocking(move || {
                    player.play(sound);
                })
                .await;
            }
        });

        let delivery = Arc::new(Mutex::new(TranscriptDelivery::for_platform(
            platform.platform_kind.is_macos(),
        )));
        let mut state_machine = DaemonStateMachine::new(initial_config.timings);
        state_machine.set_recording_mode(initial_config.recording_mode);

        let mut actor = DaemonActor {
            store,
            delivery,
            config: initial_config,
            platform,
            backend,
            state_machine,
            event_bus,
            cmd_tx,
            pipeline_tx,
            state_tx,
            status_tx,
            config_tx,
            history_tx: Some(history_tx),
            history_writer_task: Some(history_writer_task),
            sound_tx: Some(sound_tx),
            sound_task: Some(sound_task),
            reload_shutdown_tx,
            reload_task,
            hotkey_registration: None,
            hotkeys_deferred: options.defer_hotkey_registration,
            capturing_hotkey: false,
            sessions: HashMap::new(),
            delivery_cancels: HashMap::new(),
            delivery_tasks: Vec::new(),
            clipboard_watch_interval: options.clipboard_watch_interval,
            clipboard_audio_delete_delay: options.clipboard_audio_delete_delay,
            retired_clipboard_audio: Vec::new(),
            tracked_clipboard_audio: None,
            clipboard_watch_task: None,
            watchdog_task: None,
            idle_reset_task: None,
            reload_in_flight: false,
            reload_pending_after_flight: false,
            reload_waiters: Vec::new(),
            next_reload_waiters: Vec::new(),
            shutting_down: false,
        };

        actor.adopt_existing_clipboard_audio().await;
        if !actor.hotkeys_deferred {
            actor.register_hotkeys().await;
        }
        let join_handle = tokio::spawn(actor.run(cmd_rx, pipeline_rx));

        Self {
            handle,
            join_handle,
        }
    }

    pub fn handle(&self) -> DaemonHandle {
        self.handle.clone()
    }

    /// Shut down the daemon actor cleanly, await completion of all background tasks, and
    /// unregister active global hotkeys directly on the caller's thread.
    pub async fn shutdown(self) {
        self.handle.shutdown().await;
        if let Ok(Some(mut reg)) = self.join_handle.await {
            if let Err(err) = reg.unregister() {
                tracing::warn!(error = %err, "failed to unregister global hotkeys on shutdown");
            }
        }
    }
}

struct DaemonActor {
    store: Arc<PreferencesStore>,
    delivery: Arc<Mutex<TranscriptDelivery>>,
    config: DaemonConfig,
    platform: DaemonPlatform,
    backend: Arc<dyn DictationBackend>,
    state_machine: DaemonStateMachine,
    event_bus: DaemonEventBus,
    cmd_tx: mpsc::UnboundedSender<RuntimeCommand>,
    pipeline_tx: mpsc::UnboundedSender<(u64, PipelineEvent)>,
    state_tx: watch::Sender<AppState>,
    status_tx: watch::Sender<DaemonStatusSnapshot>,
    config_tx: watch::Sender<DaemonConfig>,
    history_tx: Option<mpsc::UnboundedSender<PendingHistoryEntry>>,
    history_writer_task: Option<JoinHandle<()>>,
    sound_tx: Option<mpsc::UnboundedSender<SoundName>>,
    sound_task: Option<JoinHandle<()>>,
    reload_shutdown_tx: watch::Sender<bool>,
    reload_task: Option<JoinHandle<()>>,
    hotkey_registration: Option<Box<dyn HotkeyRegistration>>,
    hotkeys_deferred: bool,
    capturing_hotkey: bool,
    sessions: HashMap<u64, ActiveSession>,
    delivery_cancels: HashMap<u64, Arc<AtomicBool>>,
    delivery_tasks: Vec<JoinHandle<()>>,
    clipboard_watch_interval: Duration,
    clipboard_audio_delete_delay: Duration,
    /// Files that left the clipboard, each with its pending delayed deletion.
    retired_clipboard_audio: Vec<(PathBuf, JoinHandle<()>)>,
    tracked_clipboard_audio: Option<TrackedClipboardAudio>,
    clipboard_watch_task: Option<JoinHandle<()>>,
    watchdog_task: Option<JoinHandle<()>>,
    idle_reset_task: Option<JoinHandle<()>>,
    reload_in_flight: bool,
    reload_pending_after_flight: bool,
    reload_waiters: Vec<oneshot::Sender<Option<DaemonConfig>>>,
    next_reload_waiters: Vec<oneshot::Sender<Option<DaemonConfig>>>,
    shutting_down: bool,
}

impl DaemonActor {
    async fn run(
        mut self,
        mut cmd_rx: mpsc::UnboundedReceiver<RuntimeCommand>,
        mut pipeline_rx: mpsc::UnboundedReceiver<(u64, PipelineEvent)>,
    ) -> Option<Box<dyn HotkeyRegistration>> {
        let mut shutdown_ack: Option<oneshot::Sender<()>> = None;

        loop {
            tokio::select! {
                biased;
                maybe_cmd = cmd_rx.recv() => {
                    let Some(cmd) = maybe_cmd else {
                        break;
                    };
                    match cmd {
                        RuntimeCommand::Shutdown(ack) => {
                            shutdown_ack = ack;
                            break;
                        }
                        other => self.handle_command(other).await,
                    }
                }
                maybe_evt = pipeline_rx.recv() => {
                    let Some((run_id, event)) = maybe_evt else {
                        break;
                    };
                    self.handle_pipeline_event(run_id, event).await;
                }
            }
        }

        let hotkey_registration = self.cleanup_on_shutdown().await;
        if let Some(ack) = shutdown_ack {
            let _ = ack.send(());
        }
        hotkey_registration
    }

    async fn handle_command(&mut self, cmd: RuntimeCommand) {
        let actions = match cmd {
            RuntimeCommand::Hotkey(event) => self.state_machine.on_hotkey(event, None),
            RuntimeCommand::StartRecording => self.state_machine.on_start_recording(None),
            RuntimeCommand::StopRecording => self.state_machine.on_stop_recording(),
            RuntimeCommand::StartTest => self.state_machine.on_start_test(),
            RuntimeCommand::Cancel => self.state_machine.on_cancel(),
            RuntimeCommand::SetTestHotkeyMode(enabled) => {
                self.state_machine.set_test_hotkey_mode(enabled);
                Vec::new()
            }
            RuntimeCommand::StartHotkeyCapture(reply_tx) => {
                let start = if self.state_machine.active_run().is_some() {
                    HotkeyCaptureStart::Busy
                } else {
                    self.hotkeys_deferred = false;
                    self.capturing_hotkey = true;
                    self.register_hotkeys().await;
                    // Only macOS needs a listener here, see `fn_key_capture`.
                    if self.platform.platform_kind.is_macos() && self.hotkey_registration.is_none()
                    {
                        HotkeyCaptureStart::ReadyWithoutFn
                    } else {
                        HotkeyCaptureStart::Ready
                    }
                };
                let _ = reply_tx.send(start);
                Vec::new()
            }
            RuntimeCommand::StopHotkeyCapture => {
                self.hotkeys_deferred = false;
                if std::mem::take(&mut self.capturing_hotkey) {
                    self.register_hotkeys().await;
                }
                Vec::new()
            }
            RuntimeCommand::EnsureHotkeysRegistered => {
                self.hotkeys_deferred = false;
                if !self.capturing_hotkey && self.needs_hotkey_registration() {
                    self.register_hotkeys().await;
                }
                Vec::new()
            }
            RuntimeCommand::SetLoading(detail) => self.state_machine.on_loading_started(detail),
            RuntimeCommand::FinishLoading => self.state_machine.on_loading_finished(),
            RuntimeCommand::ReloadConfig => self.state_machine.on_config_reload_requested(),
            RuntimeCommand::ReloadConfigSync(reply_tx) => {
                if !self.state_machine.can_reload_config() {
                    let _ = reply_tx.send(None);
                    self.state_machine.on_config_reload_requested()
                } else {
                    let _ = self.state_machine.on_config_reload_requested();
                    if self.shutting_down {
                        let _ = reply_tx.send(None);
                    } else if self.reload_in_flight {
                        self.reload_pending_after_flight = true;
                        self.next_reload_waiters.push(reply_tx);
                    } else {
                        self.reload_waiters.push(reply_tx);
                        self.spawn_config_reload();
                    }
                    Vec::new()
                }
            }
            RuntimeCommand::RecordLastTranscript(text) => {
                let mut d = lock_unpoisoned(&self.delivery);
                d.record_last(text);
                Vec::new()
            }
            RuntimeCommand::CopyLastTranscript(reply_tx) => {
                let delivery = Arc::clone(&self.delivery);
                let clipboard = Arc::clone(&self.platform.clipboard);
                let handle = tokio::task::spawn_blocking(move || {
                    let msg = {
                        let d = lock_unpoisoned(&delivery);
                        let mut c = lock_unpoisoned(clipboard.as_ref());
                        let mut backend_ref = DynClipboardRef(&mut *c);
                        d.copy_last(&mut backend_ref)
                    };
                    let _ = reply_tx.send(msg);
                });
                self.track_delivery_task(handle);
                Vec::new()
            }
            RuntimeCommand::DeliveryFinished {
                run_id,
                text,
                outcome,
                target_app,
                duration_secs,
            } => {
                self.prune_finished_delivery_tasks();
                self.delivery_cancels.remove(&run_id);
                if outcome.ok {
                    // PulseScribe just wrote text to the clipboard; retire any previously copied
                    // temporary audio file without waiting for the next poll tick.
                    self.clear_tracked_clipboard_audio();
                }
                self.state_machine.on_delivery_finished(
                    run_id,
                    text,
                    outcome,
                    target_app,
                    duration_secs,
                    self.config.show_rtf,
                )
            }
            RuntimeCommand::AudioDeliveryFinished {
                run_id,
                path,
                outcome,
                file_on_clipboard,
                change_token,
                target_app,
                duration_secs,
            } => {
                self.prune_finished_delivery_tasks();
                self.delivery_cancels.remove(&run_id);
                let is_active_run = self
                    .state_machine
                    .active_run()
                    .is_some_and(|r| r.run_id == run_id && r.delivering);
                if file_on_clipboard {
                    if is_active_run {
                        self.track_clipboard_audio(path, change_token);
                    } else {
                        // A stale/cancelled completion must never evict a newer live clipboard file.
                        let still_tracked = self
                            .tracked_clipboard_audio
                            .as_ref()
                            .is_some_and(|t| t.path == path);
                        if !still_tracked {
                            let clipboard = Arc::clone(&self.platform.clipboard);
                            let cmd_tx = self.cmd_tx.clone();
                            let handle = tokio::task::spawn_blocking(move || {
                                let still_on_clipboard = change_token.is_some_and(|expected| {
                                    lock_unpoisoned(clipboard.as_ref()).clipboard_change_token()
                                        == Some(expected)
                                });
                                if still_on_clipboard {
                                    let _ = cmd_tx.send(RuntimeCommand::AdoptClipboardAudio {
                                        path,
                                        change_token,
                                    });
                                } else {
                                    remove_clipboard_audio_file(&path);
                                }
                            });
                            self.track_delivery_task(handle);
                        }
                    }
                }
                self.state_machine.on_audio_delivery_finished(
                    run_id,
                    outcome,
                    target_app,
                    duration_secs,
                    self.config.show_rtf,
                )
            }
            RuntimeCommand::ClipboardAudioSuperseded { expected_path } => {
                if self
                    .tracked_clipboard_audio
                    .as_ref()
                    .is_some_and(|tracked| tracked.path == expected_path)
                {
                    self.clear_tracked_clipboard_audio();
                }
                Vec::new()
            }
            RuntimeCommand::AdoptClipboardAudio { path, change_token } => {
                // Only adopt if no newer file already owns the clipboard (same token implies
                // nothing has replaced this file since `copy_file` ran).
                let current_matches = self
                    .tracked_clipboard_audio
                    .as_ref()
                    .is_some_and(|t| t.path == path);
                if !current_matches {
                    self.track_clipboard_audio(path, change_token);
                }
                Vec::new()
            }
            RuntimeCommand::ConfigReloadLoaded(new_cfg) => {
                self.reload_in_flight = false;
                if self.shutting_down {
                    self.reload_pending_after_flight = false;
                    self.fail_reload_waiters();
                    Vec::new()
                } else if self.state_machine.can_reload_config() {
                    let applied = *new_cfg;
                    self.apply_reloaded_config(applied.clone()).await;
                    for waiter in self.reload_waiters.drain(..) {
                        let _ = waiter.send(Some(applied.clone()));
                    }
                    if std::mem::take(&mut self.reload_pending_after_flight)
                        || !self.next_reload_waiters.is_empty()
                    {
                        self.reload_waiters.append(&mut self.next_reload_waiters);
                        self.spawn_config_reload();
                    }
                    Vec::new()
                } else {
                    // A dictation started while `.env` was loading; defer reload until Idle and
                    // release waiters immediately so callers never block on an active dictation.
                    self.reload_pending_after_flight = false;
                    self.fail_reload_waiters();
                    self.state_machine.on_config_reload_requested()
                }
            }
            RuntimeCommand::WatchdogTimeout { run_id, token } => {
                self.state_machine.on_watchdog_timeout(run_id, token)
            }
            RuntimeCommand::IdleReset(generation) => self.state_machine.on_reset_timer(generation),
            RuntimeCommand::Shutdown(_) => Vec::new(),
        };

        self.execute_actions(actions).await;
    }

    async fn handle_pipeline_event(&mut self, run_id: u64, event: PipelineEvent) {
        let mut stale_failed_run = None;
        let actions = match event {
            PipelineEvent::CaptureStarted => self.state_machine.on_capture_started(run_id),
            PipelineEvent::AudioLevel(level) => {
                if self
                    .state_machine
                    .active_run()
                    .is_some_and(|r| r.run_id == run_id)
                    && self.state_machine.is_capturing()
                {
                    self.event_bus.publish(DaemonEvent::audio_level(level));
                }
                Vec::new()
            }
            PipelineEvent::SpeechDetected => self.state_machine.on_speech_detected(run_id),
            PipelineEvent::CaptureLimitReached => {
                self.state_machine.on_capture_limit_reached(run_id)
            }
            PipelineEvent::CaptureInterrupted(err) => {
                self.state_machine.on_capture_interrupted(run_id, err)
            }
            PipelineEvent::InterimText(text) => self.state_machine.on_interim_text(run_id, text),
            PipelineEvent::ModelDownloadProgress {
                detail,
                update_detail,
            } => self
                .state_machine
                .on_model_download_progress(run_id, detail, update_detail),
            PipelineEvent::TranscriptionStarted { audio } => {
                self.state_machine.on_transcription_started(run_id, audio)
            }
            PipelineEvent::TextRefinementFailed => {
                self.state_machine.on_text_refinement_failed(run_id);
                Vec::new()
            }
            PipelineEvent::RefiningStarted { watchdog_timeout } => self
                .state_machine
                .on_refining_started(run_id, watchdog_timeout),
            PipelineEvent::RefineFallbackStarted {
                failure,
                watchdog_timeout,
            } => self
                .state_machine
                .on_refine_fallback_started(run_id, failure, watchdog_timeout),
            PipelineEvent::TranscriptReady {
                text,
                duration_secs,
            } => {
                self.sessions.remove(&run_id);
                self.state_machine
                    .on_transcript_ready(run_id, text, duration_secs)
            }
            PipelineEvent::AudioFileReady {
                path,
                duration_secs,
                fallback,
            } => {
                self.sessions.remove(&run_id);
                let actions = self.state_machine.on_audio_file_ready(
                    run_id,
                    path.clone(),
                    duration_secs,
                    fallback,
                );
                // If the run was already cancelled/timed out before `AudioFileReady` arrived,
                // delete the orphaned temp WAV immediately instead of leaking it on disk.
                let delivered = actions
                    .iter()
                    .any(|a| matches!(a, DaemonAction::DeliverAudioFile { .. }));
                if !delivered {
                    if let Some(orphan) = path {
                        let handle = tokio::task::spawn_blocking(move || {
                            remove_clipboard_audio_file(&orphan);
                        });
                        self.track_delivery_task(handle);
                    }
                }
                actions
            }
            PipelineEvent::Failed(err) => {
                // Keep the session registered until `on_run_failed`'s `CancelCapture` action runs
                // so the backend receives an explicit cancellation signal.
                stale_failed_run = Some(run_id);
                self.state_machine.on_run_failed(run_id, err)
            }
        };

        self.execute_actions(actions).await;
        if let Some(failed_id) = stale_failed_run {
            if let Some(mut session) = self.sessions.remove(&failed_id) {
                session.cancel();
            }
        }
    }

    async fn execute_actions(&mut self, actions: Vec<DaemonAction>) {
        let _ = self.state_tx.send_if_modified(|current| {
            let next = self.state_machine.state();
            if *current != next {
                *current = next;
                true
            } else {
                false
            }
        });

        for action in actions {
            match action {
                DaemonAction::PublishEvent(event) => {
                    if let DaemonEvent::StateChanged {
                        state,
                        detail,
                        error,
                        ..
                    } = &event
                    {
                        let next = (*state, detail.clone(), error.clone());
                        let _ = self.status_tx.send_if_modified(|current| {
                            if *current != next {
                                *current = next;
                                true
                            } else {
                                false
                            }
                        });
                    }
                    self.event_bus.publish(event);
                }
                DaemonAction::PlaySound(sound) => {
                    if self.config.sound_enabled {
                        if let Some(tx) = &self.sound_tx {
                            let _ = tx.send(sound);
                        }
                    }
                }
                DaemonAction::StartCapture {
                    run_id,
                    is_test,
                    recording_mode,
                } => {
                    let mut run_config = self.config.clone();
                    run_config.recording_mode = recording_mode;
                    let session = self.backend.start_session(
                        run_id,
                        run_config,
                        is_test,
                        Arc::clone(&self.platform.app_detector),
                        self.pipeline_tx.clone(),
                    );
                    self.sessions.insert(run_id, session);
                }
                DaemonAction::StopCapture { run_id } => {
                    if let Some(session) = self.sessions.get_mut(&run_id) {
                        session.stop();
                    }
                }
                DaemonAction::CancelCapture { run_id } => {
                    if let Some(cancel) = self.delivery_cancels.remove(&run_id) {
                        cancel.store(true, Ordering::Release);
                    }
                    if let Some(mut session) = self.sessions.remove(&run_id) {
                        session.cancel();
                    }
                }
                DaemonAction::DeliverTranscript {
                    run_id,
                    text,
                    target_app,
                    duration_secs,
                    interrupted,
                } => {
                    let cancel_flag = Arc::new(AtomicBool::new(false));
                    self.delivery_cancels
                        .insert(run_id, Arc::clone(&cancel_flag));
                    let delivery = Arc::clone(&self.delivery);
                    let clipboard = Arc::clone(&self.platform.clipboard);
                    let app_detector = Arc::clone(&self.platform.app_detector);
                    // Never paste after an interruption: the recording ended without user action.
                    let auto_paste = self.config.auto_paste && !interrupted;
                    let cmd_tx = self.cmd_tx.clone();
                    let handle = tokio::task::spawn_blocking(move || {
                        if cancel_flag.load(Ordering::Acquire) {
                            return;
                        }
                        // Resolve human-readable target app label off the Tokio worker thread
                        // right at delivery time (matching Python `_done_status`).
                        let display_app = target_app.or_else(|| app_detector.frontmost_app_label());
                        let mut outcome = {
                            let mut d = lock_unpoisoned(&delivery);
                            let mut c = lock_unpoisoned(clipboard.as_ref());
                            // Re-check after acquiring both locks so a cancellation that raced
                            // while queued never overwrites the clipboard or pastes.
                            if cancel_flag.load(Ordering::Acquire) {
                                return;
                            }
                            let mut backend_ref = DynClipboardRef(&mut *c);
                            d.deliver(&text, auto_paste, &mut backend_ref)
                        };
                        if interrupted && outcome.ok {
                            outcome = DeliveryOutcome {
                                ok: false,
                                feedback: TRANSCRIPT_INTERRUPTED.to_owned(),
                            };
                        }
                        let _ = cmd_tx.send(RuntimeCommand::DeliveryFinished {
                            run_id,
                            text,
                            outcome,
                            target_app: display_app,
                            duration_secs,
                        });
                    });
                    self.track_delivery_task(handle);
                }
                DaemonAction::DeliverAudioFile {
                    run_id,
                    path,
                    target_app,
                    duration_secs,
                    fallback,
                } => {
                    let cancel_flag = Arc::new(AtomicBool::new(false));
                    self.delivery_cancels
                        .insert(run_id, Arc::clone(&cancel_flag));
                    let clipboard = Arc::clone(&self.platform.clipboard);
                    let app_detector = Arc::clone(&self.platform.app_detector);
                    // Never paste a fallback file: an interrupted recording ends without user action,
                    // and after a failed refinement the user expects text.
                    let audio_auto_paste = self.config.audio_auto_paste && fallback.is_none();
                    let is_macos = self.platform.platform_kind.is_macos();
                    let cmd_tx = self.cmd_tx.clone();
                    let handle = tokio::task::spawn_blocking(move || {
                        if cancel_flag.load(Ordering::Acquire) {
                            remove_clipboard_audio_file(&path);
                            return;
                        }
                        let display_app = if audio_auto_paste {
                            target_app.or_else(|| app_detector.frontmost_app_label())
                        } else {
                            None
                        };
                        let (outcome, file_on_clipboard, change_token) = if audio_auto_paste {
                            let paste_result = {
                                let mut c = lock_unpoisoned(clipboard.as_ref());
                                // Re-check after acquiring the clipboard mutex so a cancellation that
                                // raced while queued never overwrites the clipboard.
                                if cancel_flag.load(Ordering::Acquire) {
                                    drop(c);
                                    remove_clipboard_audio_file(&path);
                                    return;
                                }
                                c.paste_file(&path, Some(cancel_flag.as_ref()))
                            };
                            match paste_result {
                                Ok(FilePasteResult::Pasted { change_token }) => (
                                    DeliveryOutcome {
                                        ok: true,
                                        feedback: AUDIO_PASTED.to_owned(),
                                    },
                                    true,
                                    change_token,
                                ),
                                Ok(FilePasteResult::CopiedOnly {
                                    change_token,
                                    error,
                                }) => {
                                    tracing::warn!(
                                        path = %path.display(),
                                        error = %error,
                                        "audio file copied to clipboard, but auto-paste shortcut failed"
                                    );
                                    (
                                        DeliveryOutcome {
                                            ok: false,
                                            feedback: audio_paste_failed_message(is_macos)
                                                .to_owned(),
                                        },
                                        true,
                                        change_token,
                                    )
                                }
                                Ok(FilePasteResult::Cancelled { change_token }) => (
                                    DeliveryOutcome {
                                        ok: false,
                                        feedback: audio_paste_failed_message(is_macos).to_owned(),
                                    },
                                    true,
                                    change_token,
                                ),
                                Err(err) => {
                                    tracing::warn!(
                                        path = %path.display(),
                                        error = %err,
                                        "failed to copy recorded audio file to clipboard; preserving recording on disk"
                                    );
                                    (
                                        DeliveryOutcome {
                                            ok: false,
                                            feedback: AUDIO_COPY_FAILED.to_owned(),
                                        },
                                        false,
                                        None,
                                    )
                                }
                            }
                        } else {
                            let copy_result = {
                                let mut c = lock_unpoisoned(clipboard.as_ref());
                                // Re-check after acquiring the clipboard mutex so a cancellation that
                                // raced while queued never overwrites the clipboard.
                                if cancel_flag.load(Ordering::Acquire) {
                                    drop(c);
                                    remove_clipboard_audio_file(&path);
                                    return;
                                }
                                c.copy_file(&path)
                            };
                            match copy_result {
                                Ok(token) => (
                                    DeliveryOutcome {
                                        ok: fallback.is_none(),
                                        feedback: fallback.map_or_else(
                                            || AUDIO_COPIED.to_owned(),
                                            AudioFallback::feedback,
                                        ),
                                    },
                                    true,
                                    token,
                                ),
                                Err(err) => {
                                    tracing::warn!(
                                        path = %path.display(),
                                        error = %err,
                                        "failed to copy recorded audio file to clipboard; preserving recording on disk"
                                    );
                                    (
                                        DeliveryOutcome {
                                            ok: false,
                                            feedback: AUDIO_COPY_FAILED.to_owned(),
                                        },
                                        false,
                                        None,
                                    )
                                }
                            }
                        };
                        let _ = cmd_tx.send(RuntimeCommand::AudioDeliveryFinished {
                            run_id,
                            path,
                            outcome,
                            file_on_clipboard,
                            change_token,
                            target_app: display_app,
                            duration_secs,
                        });
                    });
                    self.track_delivery_task(handle);
                }
                DaemonAction::SaveHistory { text, target_app } => {
                    if let Some(tx) = &self.history_tx {
                        // Text from an audio-clipboard run comes straight from the refine model,
                        // unless that failed and the configured provider transcribed instead.
                        let run = self.state_machine.active_run();
                        let refine_failed = run.is_some_and(|run| run.refine_failure.is_some());
                        let text_unrefined = run.is_some_and(|run| run.text_refinement_failed);
                        let audio_mode = run
                            .map(|run| run.recording_mode)
                            .filter(|mode| mode.is_audio_clipboard() && !refine_failed);
                        let _ = tx.send(PendingHistoryEntry {
                            text,
                            mode: Some(
                                audio_mode
                                    .map_or(self.config.mode.as_str(), RecordingMode::as_str)
                                    .to_owned(),
                            ),
                            language: self.config.language.clone(),
                            refined: !refine_failed
                                && !text_unrefined
                                && (self.config.refine || audio_mode.is_some()),
                            target_app,
                        });
                    }
                }
                DaemonAction::ScheduleWatchdog {
                    run_id,
                    token,
                    timeout,
                } => {
                    if let Some(prev) = self.watchdog_task.take() {
                        prev.abort();
                    }
                    let cmd_tx = self.cmd_tx.clone();
                    self.watchdog_task = Some(tokio::spawn(async move {
                        tokio::time::sleep(timeout).await;
                        let _ = cmd_tx.send(RuntimeCommand::WatchdogTimeout { run_id, token });
                    }));
                }
                DaemonAction::CancelWatchdog => {
                    if let Some(prev) = self.watchdog_task.take() {
                        prev.abort();
                    }
                }
                DaemonAction::ScheduleIdleReset { generation, delay } => {
                    if let Some(prev) = self.idle_reset_task.take() {
                        prev.abort();
                    }
                    let cmd_tx = self.cmd_tx.clone();
                    self.idle_reset_task = Some(tokio::spawn(async move {
                        tokio::time::sleep(delay).await;
                        let _ = cmd_tx.send(RuntimeCommand::IdleReset(generation));
                    }));
                }
                DaemonAction::ApplyPendingConfigReload => {
                    if self.shutting_down {
                        continue;
                    }
                    if self.reload_in_flight {
                        self.reload_pending_after_flight = true;
                    } else {
                        self.spawn_config_reload();
                    }
                }
            }
        }
    }

    fn fail_reload_waiters(&mut self) {
        for waiter in self
            .reload_waiters
            .drain(..)
            .chain(self.next_reload_waiters.drain(..))
        {
            let _ = waiter.send(None);
        }
    }

    fn spawn_config_reload(&mut self) {
        self.reload_in_flight = true;
        let store = Arc::clone(&self.store);
        let cmd_tx = self.cmd_tx.clone();
        tokio::task::spawn_blocking(move || {
            let reloaded = DaemonConfig::from_store_reload(&store);
            let _ = cmd_tx.send(RuntimeCommand::ConfigReloadLoaded(Box::new(reloaded)));
        });
    }

    fn needs_hotkey_registration(&self) -> bool {
        !self.config.hotkeys.is_empty()
            && !self
                .hotkey_registration
                .as_ref()
                .is_some_and(|reg| reg.is_complete())
    }

    async fn apply_reloaded_config(&mut self, new_cfg: DaemonConfig) {
        let hotkeys_changed = new_cfg.hotkeys != self.config.hotkeys;
        self.state_machine.update_timings(new_cfg.timings);
        self.state_machine
            .set_recording_mode(new_cfg.recording_mode);
        self.config = new_cfg.clone();
        let _ = self.config_tx.send(new_cfg);

        if !self.hotkeys_deferred
            && (hotkeys_changed || (!self.capturing_hotkey && self.needs_hotkey_registration()))
        {
            self.register_hotkeys().await;
        }
        self.event_bus.publish(DaemonEvent::ConfigReloaded);
    }

    async fn adopt_existing_clipboard_audio(&mut self) {
        let clip_dir = clipboard_audio_dir_for_config(self.store.paths().config_dir());
        let clipboard = Arc::clone(&self.platform.clipboard);
        let existing = tokio::task::spawn_blocking(move || {
            let guard = lock_unpoisoned(clipboard.as_ref());
            let path = guard.read_file().ok()??;
            let token = guard.clipboard_change_token();
            Some((path, token))
        })
        .await
        .ok()
        .flatten();

        if let Some((path, token)) = existing {
            if is_clipboard_audio_file_in_dir(&clip_dir, &path) {
                self.track_clipboard_audio(path, token);
            }
        }
    }

    fn track_clipboard_audio(&mut self, path: PathBuf, change_token: Option<u64>) {
        if let Some(prev) = self.tracked_clipboard_audio.take() {
            if prev.path != path {
                self.retire_clipboard_audio(prev.path);
            }
        }
        if let Some(prev_watch) = self.clipboard_watch_task.take() {
            prev_watch.abort();
        }

        self.tracked_clipboard_audio = Some(TrackedClipboardAudio {
            path: path.clone(),
            change_token,
        });

        let Some(expected_token) = change_token else {
            return;
        };
        let clipboard = Arc::clone(&self.platform.clipboard);
        let cmd_tx = self.cmd_tx.clone();
        let interval = self.clipboard_watch_interval.max(Duration::from_millis(10));
        self.clipboard_watch_task = Some(tokio::spawn(async move {
            let mut ticker = tokio::time::interval(interval);
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            // Consume initial immediate tick before polling for external clipboard changes.
            ticker.tick().await;
            loop {
                ticker.tick().await;
                let cb = Arc::clone(&clipboard);
                let current = tokio::task::spawn_blocking(move || {
                    lock_unpoisoned(cb.as_ref()).clipboard_change_token()
                })
                .await;
                match current {
                    Ok(Some(token)) if token == expected_token => continue,
                    Ok(_) => {
                        let _ = cmd_tx.send(RuntimeCommand::ClipboardAudioSuperseded {
                            expected_path: path,
                        });
                        break;
                    }
                    Err(_) => break,
                }
            }
        }));
    }

    fn clear_tracked_clipboard_audio(&mut self) {
        if let Some(prev_watch) = self.clipboard_watch_task.take() {
            prev_watch.abort();
        }
        if let Some(prev) = self.tracked_clipboard_audio.take() {
            self.retire_clipboard_audio(prev.path);
        }
    }

    /// Delete `path` after the configured delay so apps can finish reading an already pasted file.
    fn retire_clipboard_audio(&mut self, path: PathBuf) {
        self.retired_clipboard_audio
            .retain(|(_, task)| !task.is_finished());
        let delay = self.clipboard_audio_delete_delay;
        let target = path.clone();
        let task = tokio::spawn(async move {
            tokio::time::sleep(delay).await;
            let _ = tokio::task::spawn_blocking(move || remove_clipboard_audio_file(&target)).await;
        });
        self.retired_clipboard_audio.push((path, task));
    }

    /// Binding used while the settings record a hotkey: nothing but Fn on macOS, the only key the
    /// WebView does not see itself.
    fn fn_key_capture(&self) -> (HotkeyBinding, HotkeyCallback) {
        let fn_key = self.platform.platform_kind.is_macos().then(|| "fn".into());
        let event_bus = self.event_bus.clone();
        let callback = Arc::new(move |event| {
            let pressed = matches!(event, HotkeyEvent::HoldDown { .. });
            event_bus.publish(DaemonEvent::CapturedFnKey { pressed });
        });
        let binding = HotkeyBinding {
            ignore_extra_modifiers: true,
            ..HotkeyBinding::new(None, fn_key)
        };
        (binding, callback)
    }

    async fn register_hotkeys(&mut self) {
        if let Some(mut existing) = self.hotkey_registration.take() {
            let _ = tokio::task::spawn_blocking(move || {
                if let Err(err) = existing.unregister() {
                    tracing::warn!(error = %err, "failed to unregister previous hotkey");
                }
            })
            .await;
        }
        let (binding, callback) = if self.capturing_hotkey {
            self.fn_key_capture()
        } else {
            let cmd_tx = self.cmd_tx.clone();
            let callback: HotkeyCallback = Arc::new(move |event| {
                let _ = cmd_tx.send(RuntimeCommand::Hotkey(event));
            });
            (self.config.hotkeys.clone(), callback)
        };
        if binding.is_empty() {
            return;
        }
        let hotkeys = Arc::clone(&self.platform.hotkeys);
        match tokio::task::spawn_blocking(move || hotkeys.register(&binding, callback)).await {
            Ok(Ok(reg)) => {
                self.hotkey_registration = Some(reg);
            }
            Ok(Err(err)) => {
                tracing::error!(error = %err, "failed to register global hotkeys");
            }
            Err(err) => {
                tracing::error!(error = %err, "hotkey registration task panicked");
            }
        }
    }

    fn track_delivery_task(&mut self, handle: JoinHandle<()>) {
        self.prune_finished_delivery_tasks();
        self.delivery_tasks.push(handle);
    }

    fn prune_finished_delivery_tasks(&mut self) {
        self.delivery_tasks.retain(|handle| !handle.is_finished());
    }

    async fn cleanup_on_shutdown(&mut self) -> Option<Box<dyn HotkeyRegistration>> {
        self.shutting_down = true;
        self.reload_pending_after_flight = false;
        self.fail_reload_waiters();

        let actions = self.state_machine.on_cancel();
        self.execute_actions(actions).await;

        for (_, cancel) in self.delivery_cancels.drain() {
            cancel.store(true, Ordering::Release);
        }
        for (_, mut session) in self.sessions.drain() {
            session.cancel();
        }
        if let Some(task) = self.watchdog_task.take() {
            task.abort();
        }
        if let Some(task) = self.idle_reset_task.take() {
            task.abort();
        }

        // Stop and await reload watcher cleanly so no blocking poll touches config dir after exit.
        let _ = self.reload_shutdown_tx.send(true);
        if let Some(task) = self.reload_task.take() {
            let _ = task.await;
        }

        // Drain outstanding clipboard delivery, history persistence, and sound tasks.
        if let Some(task) = self.clipboard_watch_task.take() {
            task.abort();
            let _ = task.await;
        }
        for task in self.delivery_tasks.drain(..) {
            let _ = task.await;
        }
        let retired: Vec<PathBuf> = self
            .retired_clipboard_audio
            .drain(..)
            .map(|(path, task)| {
                task.abort();
                path
            })
            .collect();
        if !retired.is_empty() {
            let _ = tokio::task::spawn_blocking(move || {
                for path in &retired {
                    remove_clipboard_audio_file(path);
                }
            })
            .await;
        }
        if let Some(tracked) = self.tracked_clipboard_audio.take() {
            let clipboard = Arc::clone(&self.platform.clipboard);
            let _ = tokio::task::spawn_blocking(move || {
                let still_active = tracked.change_token.is_some_and(|expected| {
                    lock_unpoisoned(clipboard.as_ref()).clipboard_change_token() == Some(expected)
                });
                if !still_active {
                    remove_clipboard_audio_file(&tracked.path);
                }
            })
            .await;
        }
        self.history_tx.take();
        if let Some(task) = self.history_writer_task.take() {
            let _ = task.await;
        }
        self.sound_tx.take();
        if let Some(task) = self.sound_task.take() {
            let _ = task.await;
        }
        // Return the active hotkey registration to `DaemonRuntime::shutdown` so it unregisters
        // directly on the caller's thread (avoiding a macOS main-queue deadlock during `RunEvent::Exit`).
        self.hotkey_registration.take()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pulsescribe_platform::{
        DefaultPermissionsChecker, HotkeyBackend, NoopAppDetector, NoopSoundPlayer, PermissionKind,
        PlatformError, PlatformKind,
    };
    use std::sync::atomic::AtomicUsize;

    #[derive(Default)]
    struct NoopClipboard;

    impl TranscriptClipboardBackend for NoopClipboard {
        fn paste_transcript(&mut self, _text: &str) -> bool {
            true
        }

        fn copy_transcript(&mut self, _text: &str) -> bool {
            true
        }
    }

    struct NoopBackend;

    impl DictationBackend for NoopBackend {
        fn start_session(
            &self,
            _run_id: u64,
            _config: DaemonConfig,
            _is_test: bool,
            _app_detector: Arc<dyn AppDetector>,
            _event_tx: mpsc::UnboundedSender<(u64, PipelineEvent)>,
        ) -> ActiveSession {
            ActiveSession::default()
        }
    }

    #[derive(Clone, Copy)]
    enum StubRegisterMode {
        FailInputMonitoring,
        Partial,
        Complete,
    }

    struct StubRegistration {
        complete: bool,
        unregistered_on: Arc<Mutex<Vec<std::thread::ThreadId>>>,
    }

    impl HotkeyRegistration for StubRegistration {
        fn unregister(&mut self) -> Result<(), PlatformError> {
            lock_unpoisoned(&self.unregistered_on).push(std::thread::current().id());
            Ok(())
        }

        fn is_complete(&self) -> bool {
            self.complete
        }
    }

    struct RetryingHotkeyBackend {
        mode: Mutex<StubRegisterMode>,
        attempts: AtomicUsize,
        unregistered_on: Arc<Mutex<Vec<std::thread::ThreadId>>>,
    }

    impl RetryingHotkeyBackend {
        fn new(mode: StubRegisterMode) -> Self {
            Self {
                mode: Mutex::new(mode),
                attempts: AtomicUsize::new(0),
                unregistered_on: Arc::new(Mutex::new(Vec::new())),
            }
        }

        fn set_mode(&self, mode: StubRegisterMode) {
            *lock_unpoisoned(&self.mode) = mode;
        }

        fn attempts(&self) -> usize {
            self.attempts.load(Ordering::Acquire)
        }

        fn unregistered_threads(&self) -> Vec<std::thread::ThreadId> {
            lock_unpoisoned(&self.unregistered_on).clone()
        }
    }

    impl HotkeyBackend for RetryingHotkeyBackend {
        fn register(
            &self,
            _binding: &HotkeyBinding,
            _on_event: HotkeyCallback,
        ) -> Result<Box<dyn HotkeyRegistration>, PlatformError> {
            self.attempts.fetch_add(1, Ordering::AcqRel);
            match *lock_unpoisoned(&self.mode) {
                StubRegisterMode::FailInputMonitoring => Err(PlatformError::PermissionDenied(
                    PermissionKind::InputMonitoring,
                )),
                StubRegisterMode::Partial => Ok(Box::new(StubRegistration {
                    complete: false,
                    unregistered_on: Arc::clone(&self.unregistered_on),
                })),
                StubRegisterMode::Complete => Ok(Box::new(StubRegistration {
                    complete: true,
                    unregistered_on: Arc::clone(&self.unregistered_on),
                })),
            }
        }
    }

    async fn spawn_test_runtime_with_defer(
        hotkeys: Arc<RetryingHotkeyBackend>,
        defer_hotkey_registration: bool,
    ) -> (DaemonRuntime, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(PreferencesStore::new(dir.path()));
        let config = DaemonConfig::from_store_reload(&store);
        assert!(
            !config.hotkeys.is_empty(),
            "default config should configure at least one hotkey"
        );
        let platform = DaemonPlatform {
            app_detector: Arc::new(NoopAppDetector),
            sound: Arc::new(NoopSoundPlayer),
            hotkeys,
            permissions: Arc::new(DefaultPermissionsChecker),
            clipboard: Arc::new(Mutex::new(NoopClipboard)),
            platform_kind: PlatformKind::MacOs,
        };
        let runtime = DaemonRuntime::spawn(
            store,
            config,
            platform,
            Arc::new(NoopBackend),
            DaemonRuntimeOptions {
                enable_reload_watcher: false,
                defer_hotkey_registration,
                ..DaemonRuntimeOptions::default()
            },
        )
        .await;
        (runtime, dir)
    }

    async fn spawn_test_runtime(
        hotkeys: Arc<RetryingHotkeyBackend>,
    ) -> (DaemonRuntime, tempfile::TempDir) {
        spawn_test_runtime_with_defer(hotkeys, false).await
    }

    #[tokio::test]
    async fn defer_hotkey_registration_waits_for_ensure_and_unregisters_on_caller_thread() {
        let hotkeys = Arc::new(RetryingHotkeyBackend::new(StubRegisterMode::Complete));
        let (runtime, dir) = spawn_test_runtime_with_defer(Arc::clone(&hotkeys), true).await;
        let handle = runtime.handle();
        let mut events = handle.subscribe();

        // Spawn must not register while deferred.
        assert_eq!(hotkeys.attempts(), 0);

        // Even a config reload changing hotkeys while deferred must not register early.
        std::fs::write(
            dir.path().join(".env"),
            "PULSESCRIBE_TOGGLE_HOTKEY=cmd+shift+r\n",
        )
        .unwrap();
        handle.reload_config();
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if matches!(events.recv().await, Ok(DaemonEvent::ConfigReloaded)) {
                    break;
                }
            }
        })
        .await
        .expect("ConfigReloaded event should arrive");
        assert_eq!(hotkeys.attempts(), 0);

        // Calling `ensure_hotkeys_registered` clears deferral and registers hotkeys.
        handle.ensure_hotkeys_registered();
        tokio::time::timeout(Duration::from_secs(2), async {
            while hotkeys.attempts() < 1 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("ensure_hotkeys_registered should register deferred hotkeys");
        assert_eq!(hotkeys.attempts(), 1);
        assert!(hotkeys.unregistered_threads().is_empty());

        // Shutdown must unregister the active registration directly on the caller's thread.
        let caller_thread = std::thread::current().id();
        runtime.shutdown().await;
        assert_eq!(hotkeys.unregistered_threads(), vec![caller_thread]);
    }

    #[tokio::test]
    async fn ensure_hotkeys_registered_retries_partial_registration_until_complete() {
        let hotkeys = Arc::new(RetryingHotkeyBackend::new(StubRegisterMode::Partial));
        let (runtime, _dir) = spawn_test_runtime(Arc::clone(&hotkeys)).await;
        let handle = runtime.handle();
        assert_eq!(hotkeys.attempts(), 1);

        // Partial registration retries when `ensure_hotkeys_registered` is called.
        hotkeys.set_mode(StubRegisterMode::Complete);
        handle.ensure_hotkeys_registered();
        tokio::time::timeout(Duration::from_secs(2), async {
            while hotkeys.attempts() < 2 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("partial registration should retry");

        // Once complete, further calls must be no-ops.
        handle.ensure_hotkeys_registered();
        let _ = handle.copy_last_transcript().await;
        assert_eq!(hotkeys.attempts(), 2);

        runtime.shutdown().await;
    }

    #[tokio::test]
    async fn reload_config_retries_failed_registration_even_when_hotkeys_unchanged() {
        let hotkeys = Arc::new(RetryingHotkeyBackend::new(
            StubRegisterMode::FailInputMonitoring,
        ));
        let (runtime, _dir) = spawn_test_runtime(Arc::clone(&hotkeys)).await;
        let handle = runtime.handle();
        let mut events = handle.subscribe();
        assert_eq!(hotkeys.attempts(), 1);

        // Unchanged config reload still retries because prior registration failed (`None`).
        hotkeys.set_mode(StubRegisterMode::Complete);
        handle.reload_config();
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if matches!(events.recv().await, Ok(DaemonEvent::ConfigReloaded)) {
                    break;
                }
            }
        })
        .await
        .expect("ConfigReloaded event should arrive");
        assert_eq!(hotkeys.attempts(), 2);

        // While capturing hotkeys (even if fn-capture registration failed -> `None`),
        // `ensure_hotkeys_registered` must not disturb capture.
        hotkeys.set_mode(StubRegisterMode::FailInputMonitoring);
        let capture = handle.start_hotkey_capture().await;
        assert_eq!(capture, HotkeyCaptureStart::ReadyWithoutFn);
        assert_eq!(hotkeys.attempts(), 3);
        hotkeys.set_mode(StubRegisterMode::Complete);
        handle.ensure_hotkeys_registered();
        let _ = handle.copy_last_transcript().await;
        assert_eq!(hotkeys.attempts(), 3);

        runtime.shutdown().await;
    }

    #[tokio::test]
    async fn reload_config_and_wait_updates_config_synchronously_and_defers_during_dictation() {
        let hotkeys = Arc::new(RetryingHotkeyBackend::new(StubRegisterMode::Complete));
        let (runtime, dir) = spawn_test_runtime(Arc::clone(&hotkeys)).await;
        let handle = runtime.handle();

        // Update `.env` and await synchronous reload: `handle.config()` must already reflect it.
        std::fs::write(
            dir.path().join(".env"),
            "PULSESCRIBE_MODE=local\nPULSESCRIBE_LOCAL_MODEL=large-v3-turbo\n",
        )
        .unwrap();
        let reloaded =
            tokio::time::timeout(Duration::from_secs(2), handle.reload_config_and_wait())
                .await
                .expect("reload_config_and_wait should resolve promptly")
                .expect("reload_config_and_wait should return updated config when idle");
        assert_eq!(reloaded.mode, crate::config::DaemonMode::Local);
        assert_eq!(reloaded.model.as_deref(), Some("large-v3-turbo"));
        assert_eq!(handle.config(), reloaded);

        // Status snapshot tracks loading detail and clears back to Idle.
        handle.set_loading(Some("Downloading canary-1b-v2 (42%)".into()));
        let mut events = handle.subscribe();
        let _ = tokio::time::timeout(Duration::from_secs(2), async {
            while handle.status_snapshot().0 != AppState::Loading {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await;
        let (st, detail, err) = handle.status_snapshot();
        assert_eq!(st, AppState::Loading);
        assert_eq!(detail.as_deref(), Some("Downloading canary-1b-v2 (42%)"));
        assert_eq!(err, None);
        handle.finish_loading();
        let _ = tokio::time::timeout(Duration::from_secs(2), async {
            while handle.state() != AppState::Idle {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await;

        // During an active dictation, `reload_config_and_wait` returns `None` immediately without
        // blocking, and cancelling the dictation flushes the deferred reload.
        handle.start_recording();
        tokio::time::timeout(Duration::from_secs(2), async {
            while handle.state() != AppState::Listening {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("should enter Listening");

        std::fs::write(dir.path().join(".env"), "PULSESCRIBE_MODE=groq\n").unwrap();
        let deferred =
            tokio::time::timeout(Duration::from_secs(2), handle.reload_config_and_wait())
                .await
                .expect("deferred reload_config_and_wait must not block");
        assert_eq!(deferred, None);
        assert_eq!(handle.config().mode, crate::config::DaemonMode::Local);

        handle.cancel();
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if matches!(events.recv().await, Ok(DaemonEvent::ConfigReloaded)) {
                    break;
                }
            }
        })
        .await
        .expect("deferred reload should flush on cancel");
        assert_eq!(handle.config().mode, crate::config::DaemonMode::Groq);

        runtime.shutdown().await;
    }
}
