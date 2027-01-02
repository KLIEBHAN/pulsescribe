use std::sync::Arc;
use std::time::{Duration, Instant};

use bytes::Bytes;
use pulsescribe_audio::{AudioError, TARGET_CHANNELS, TARGET_SAMPLE_RATE};
use pulsescribe_core::env::keys as env_keys;
use pulsescribe_core::{DaemonErrorCode, DaemonStatusError};
use pulsescribe_providers::{
    DeepgramStreamClient, DeepgramStreamConfig, DeepgramStreamEvent, DeepgramStreamTimeouts,
    DeepgramWarmConnectionManager, ProviderError, DEFAULT_DEEPGRAM_MODEL,
};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::JoinHandle;

use crate::config::DaemonConfig;
use crate::runtime::PipelineEvent;

use super::audio_io::{capture_streaming_loop, CaptureControl};
use super::refine::{map_audio_error, map_provider_error, safe_provider_error_summary};
use super::session::{emit_if_active, is_cancelled, wait_cancelled, AbortOnDrop};
use super::{LiveBackendState, LiveDictationBackend};

/// PCM chunks (about 20 ms each, so about 20 s) buffered while Deepgram connects or a send stalls.
/// Together with the 5 s capture ring this must outlast the 10 s connect and send timeouts;
/// otherwise the ring overflows and speech goes missing from the transcript without an error.
pub(super) const STREAM_AUDIO_CHANNEL_CAPACITY: usize = 1024;
const STREAM_EVENT_CHANNEL_CAPACITY: usize = 32;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct DeepgramMaintenanceKey {
    keepalive_interval: Duration,
    keepalive_send: Duration,
    close: Duration,
}

impl DeepgramMaintenanceKey {
    pub(super) fn from_timeouts(timeouts: &DeepgramStreamTimeouts) -> Self {
        Self {
            keepalive_interval: timeouts.keepalive_interval,
            keepalive_send: timeouts.keepalive_send,
            close: timeouts.close,
        }
    }
}

pub(super) struct WarmDeepgramSlot {
    generation: u64,
    ws_url: String,
    api_key: String,
    maintenance: DeepgramMaintenanceKey,
    manager: DeepgramWarmConnectionManager,
}

#[derive(Default)]
pub(super) struct WarmDeepgramState {
    generation: u64,
    slot: Option<WarmDeepgramSlot>,
}

#[derive(Default)]
pub(super) struct RewarmState {
    pub(super) shutting_down: bool,
    pub(super) task: Option<JoinHandle<()>>,
}

impl LiveDictationBackend {
    /// Preconnect a warm Deepgram WebSocket if streaming + warm WebSocket are enabled and
    /// `DEEPGRAM_API_KEY` is configured; invalidates any existing warm slot otherwise.
    pub async fn warm_up_deepgram(&self, config: &DaemonConfig) -> Result<(), DaemonStatusError> {
        if *self.inner.shutdown_tx.borrow() {
            return Ok(());
        }
        if !config.uses_live_streaming() || !config.deepgram_warm_websocket {
            invalidate_warm_slot(&self.inner).await;
            return Ok(());
        }
        let Some(api_key) = config.provider_env.get(env_keys::DEEPGRAM_API_KEY) else {
            invalidate_warm_slot(&self.inner).await;
            return Ok(());
        };
        let vocab_store = Arc::clone(&self.inner.vocabulary_store);
        let keywords = tokio::task::spawn_blocking(move || vocab_store.load_keywords())
            .await
            .unwrap_or_default();
        if *self.inner.shutdown_tx.borrow() {
            return Ok(());
        }
        let stream_cfg = build_deepgram_stream_config(config, keywords);
        let maintenance = DeepgramMaintenanceKey::from_timeouts(&stream_cfg.timeouts);
        let (manager, gen) = match get_or_create_deepgram_manager(
            &self.inner,
            self.inner.endpoints.deepgram_ws_url(),
            api_key,
            maintenance,
        )
        .await
        {
            Ok(pair) => pair,
            Err(err) => {
                invalidate_warm_slot(&self.inner).await;
                return Err(map_provider_error(&err));
            }
        };
        warm_up_and_guard_generation(&self.inner, &manager, gen, &stream_cfg)
            .await
            .map_err(|err| map_provider_error(&err))
    }

    /// Synchronize the background Deepgram warm-connection slot with `config`:
    /// spawns a tracked warm-up when live streaming + warm WebSocket + API key are active, or
    /// tears down any previously warmed socket otherwise.
    pub async fn sync_deepgram_warm_state(&self, config: &DaemonConfig) {
        let should_warm = config.uses_live_streaming()
            && config.deepgram_warm_websocket
            && config
                .provider_env
                .get(env_keys::DEEPGRAM_API_KEY)
                .is_some();

        let mut rewarm = self.inner.rewarm_state.lock().await;
        if rewarm.shutting_down {
            return;
        }
        if let Some(prev) = rewarm.task.take() {
            prev.abort();
            let _ = prev.await;
        }

        if should_warm {
            let backend = self.clone();
            let cfg = config.clone();
            rewarm.task = Some(tokio::spawn(async move {
                if let Err(err) = backend.warm_up_deepgram(&cfg).await {
                    tracing::debug!(error = ?err, "Deepgram WebSocket warm-up skipped");
                }
            }));
        } else {
            drop(rewarm);
            invalidate_warm_slot(&self.inner).await;
        }
    }
}

pub(super) async fn invalidate_warm_slot(state: &LiveBackendState) {
    let previous = {
        let mut warm = state.warm_deepgram.lock().await;
        warm.generation = warm.generation.wrapping_add(1);
        warm.slot.take()
    };
    if let Some(old_slot) = previous {
        old_slot.manager.invalidate().await;
    }
}

async fn warm_up_and_guard_generation(
    state: &LiveBackendState,
    manager: &DeepgramWarmConnectionManager,
    expected_gen: u64,
    stream_cfg: &DeepgramStreamConfig,
) -> Result<(), ProviderError> {
    manager.warm_up(stream_cfg).await?;
    let still_current = {
        let warm = state.warm_deepgram.lock().await;
        !*state.shutdown_tx.borrow()
            && warm
                .slot
                .as_ref()
                .is_some_and(|slot| slot.generation == expected_gen)
    };
    if !still_current {
        manager.invalidate().await;
    }
    Ok(())
}

pub(super) async fn get_or_create_deepgram_manager(
    state: &LiveBackendState,
    ws_url: &str,
    api_key: &str,
    maintenance: DeepgramMaintenanceKey,
) -> Result<(DeepgramWarmConnectionManager, u64), ProviderError> {
    let (manager, gen, previous) = {
        let mut warm = state.warm_deepgram.lock().await;
        if let Some(existing) = warm.slot.as_ref() {
            if existing.ws_url == ws_url
                && existing.api_key == api_key
                && existing.maintenance == maintenance
            {
                return Ok((existing.manager.clone(), existing.generation));
            }
        }
        let client = DeepgramStreamClient::with_ws_url(ws_url, api_key)?;
        let manager = DeepgramWarmConnectionManager::new(client);
        warm.generation = warm.generation.wrapping_add(1);
        let gen = warm.generation;
        let old = warm.slot.replace(WarmDeepgramSlot {
            generation: gen,
            ws_url: ws_url.to_owned(),
            api_key: api_key.to_owned(),
            maintenance,
            manager: manager.clone(),
        });
        (manager, gen, old)
    };

    if let Some(old_slot) = previous {
        old_slot.manager.invalidate().await;
    }
    Ok((manager, gen))
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn run_streaming_session(
    state: &Arc<LiveBackendState>,
    run_id: u64,
    config: &DaemonConfig,
    manager: DeepgramWarmConnectionManager,
    warm_gen: u64,
    keywords: Vec<String>,
    control: &Arc<CaptureControl>,
    cancelled_rx: &mut watch::Receiver<bool>,
    event_tx: &mpsc::UnboundedSender<(u64, PipelineEvent)>,
) -> Result<(String, Instant), DaemonStatusError> {
    let stream_cfg = build_deepgram_stream_config(config, keywords);
    let (audio_tx, audio_rx) = mpsc::channel::<Bytes>(STREAM_AUDIO_CHANNEL_CAPACITY);
    let (ready_tx, ready_rx) = oneshot::channel::<Result<(), AudioError>>();

    let factory = Arc::clone(&state.audio_factory);
    let device_name = config.input_device.clone();
    let capture_control = Arc::clone(control);
    let capture_events = event_tx.clone();

    let mut capture_handle = tokio::task::spawn_blocking(move || {
        capture_streaming_loop(
            factory.as_ref(),
            device_name.as_deref(),
            &capture_control,
            run_id,
            &capture_events,
            ready_tx,
            audio_tx,
        )
    });

    // Wait for audio device open before touching Deepgram so mic failures never burn a socket.
    let open_result = tokio::select! {
        biased;
        _ = wait_cancelled(cancelled_rx) => {
            control.signal_cancel();
            let _ = capture_handle.await;
            return Ok((String::new(), Instant::now()));
        }
        res = ready_rx => res,
    };

    match open_result {
        Ok(Ok(())) => {}
        Ok(Err(audio_err)) => {
            let _ = capture_handle.await;
            return Err(map_audio_error(&audio_err));
        }
        Err(_) => {
            let _ = capture_handle.await;
            return Err(DaemonStatusError::new(
                DaemonErrorCode::MicrophoneUnavailable,
                Some("Audio capture worker exited before startup".to_owned()),
            ));
        }
    }

    let (dg_event_tx, mut dg_event_rx) =
        mpsc::channel::<DeepgramStreamEvent>(STREAM_EVENT_CHANNEL_CAPACITY);
    let forward_events = event_tx.clone();
    let forward_cancel = cancelled_rx.clone();
    let _interim_guard = AbortOnDrop(tokio::spawn(async move {
        while let Some(ev) = dg_event_rx.recv().await {
            if *forward_cancel.borrow() {
                break;
            }
            if let DeepgramStreamEvent::Interim(text) = ev {
                let _ = forward_events.send((run_id, PipelineEvent::InterimText(text)));
            }
        }
    }));

    let stream_manager = manager.clone();
    let stream_cfg_for_run = stream_cfg.clone();
    let mut stream_task = tokio::spawn(async move {
        stream_manager
            .transcribe_stream(&stream_cfg_for_run, audio_rx, Some(dg_event_tx))
            .await
    });

    let mut capture_done = false;
    let mut capture_result: Option<Result<Instant, AudioError>> = None;
    let mut interrupted = false;

    let stream_result = loop {
        tokio::select! {
            biased;
            _ = wait_cancelled(cancelled_rx) => {
                control.signal_cancel();
                stream_task.abort();
                let _ = stream_task.await;
                if !capture_done {
                    let _ = capture_handle.await;
                }
                return Ok((String::new(), Instant::now()));
            }
            res = &mut capture_handle, if !capture_done => {
                capture_done = true;
                match res {
                    Ok(Ok((stopped_at, interruption))) => {
                        capture_result = Some(Ok(stopped_at));
                        if let Some(audio_err) = interruption {
                            interrupted = true;
                            emit_if_active(
                                event_tx,
                                cancelled_rx,
                                run_id,
                                PipelineEvent::CaptureInterrupted(map_audio_error(&audio_err)),
                            );
                        }
                    }
                    Ok(Err(audio_err)) => {
                        capture_result = Some(Err(audio_err));
                    }
                    Err(join_err) => {
                        stream_task.abort();
                        let _ = stream_task.await;
                        return Err(DaemonStatusError::new(
                            DaemonErrorCode::MicrophoneUnavailable,
                            Some(format!("audio capture task panicked: {join_err}")),
                        ));
                    }
                }
            }
            res = &mut stream_task => {
                break res;
            }
        }
    };

    let was_cancelled = control.is_cancelled() || is_cancelled(cancelled_rx);
    let ended_before_stop = !control.is_stopped() && !was_cancelled && !interrupted;
    if !capture_done {
        // Stream ended before user stopped capture (e.g., server closed or auth failure).
        control.signal_cancel();
        let _ = capture_handle.await;
    }

    if was_cancelled {
        return Ok((String::new(), Instant::now()));
    }

    let post_stop_started = match capture_result {
        Some(Ok(ts)) => ts,
        Some(Err(audio_err)) => return Err(map_audio_error(&audio_err)),
        None => Instant::now(),
    };

    let result = match stream_result {
        Ok(Ok(res)) => res,
        Ok(Err(provider_err)) => return Err(map_provider_error(&provider_err)),
        Err(join_err) => {
            return Err(DaemonStatusError::new(
                DaemonErrorCode::Connection,
                Some(format!("Deepgram stream task failed: {join_err}")),
            ));
        }
    };

    // A clean server close before user stop would otherwise emit `TranscriptReady` while the
    // state machine is still `Listening`/`Recording` (which drops it and wedges the run).
    if ended_before_stop {
        return Err(DaemonStatusError::new(
            DaemonErrorCode::Connection,
            Some("Deepgram stream closed unexpectedly before recording stopped".to_owned()),
        ));
    }

    // Re-warm the next Deepgram WebSocket asynchronously so the next dictation starts instantly.
    if config.deepgram_warm_websocket && !is_cancelled(cancelled_rx) {
        schedule_deepgram_rewarm(Arc::clone(state), manager, warm_gen, stream_cfg).await;
    }

    Ok((result.transcript, post_stop_started))
}

async fn schedule_deepgram_rewarm(
    state: Arc<LiveBackendState>,
    manager: DeepgramWarmConnectionManager,
    warm_gen: u64,
    stream_cfg: DeepgramStreamConfig,
) {
    let mut rewarm = state.rewarm_state.lock().await;
    if rewarm.shutting_down {
        return;
    }
    if let Some(prev) = rewarm.task.take() {
        prev.abort();
        let _ = prev.await;
    }
    let state_for_task = Arc::clone(&state);
    rewarm.task = Some(tokio::spawn(async move {
        if let Err(err) =
            warm_up_and_guard_generation(&state_for_task, &manager, warm_gen, &stream_cfg).await
        {
            tracing::debug!(
                reason = %safe_provider_error_summary(&err),
                "background Deepgram WebSocket re-warm failed"
            );
        }
    }));
}

fn build_deepgram_stream_config(
    config: &DaemonConfig,
    keywords: Vec<String>,
) -> DeepgramStreamConfig {
    let mut stream_cfg = DeepgramStreamConfig::default()
        .with_model(config.model.as_deref().unwrap_or(DEFAULT_DEEPGRAM_MODEL))
        .with_sample_rate(TARGET_SAMPLE_RATE)
        .with_channels(TARGET_CHANNELS)
        .with_keywords(keywords)
        .with_timeouts(DeepgramStreamTimeouts::from_lookup(|k| {
            config.provider_env.get(k)
        }));

    if let Some(lang) = config.language.as_deref() {
        stream_cfg = stream_cfg.with_language(lang);
    }
    stream_cfg
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum WsErrorKind {
    Auth,
    Timeout,
    Connection,
}

pub(super) fn classify_ws_error(detail: &str) -> WsErrorKind {
    let lower = detail.to_ascii_lowercase();
    if lower.contains("401")
        || lower.contains("403")
        || lower.contains("unauthorized")
        || lower.contains("forbidden")
        || lower.contains("invalid_auth")
        || lower.contains("invalid credentials")
    {
        WsErrorKind::Auth
    } else if lower.contains("timed out") || lower.contains("timeout") {
        WsErrorKind::Timeout
    } else {
        WsErrorKind::Connection
    }
}
