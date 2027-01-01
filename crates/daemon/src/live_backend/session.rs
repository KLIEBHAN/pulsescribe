use std::sync::Arc;
use std::time::Duration;

use pulsescribe_core::env::keys as env_keys;
use pulsescribe_core::{
    apply_vocabulary_corrections, lock_unpoisoned, DaemonErrorCode, DaemonStatusError,
};
use pulsescribe_platform::{AppDetector, MicrophonePermissionStatus};
use pulsescribe_providers::{
    DeepgramStreamTimeouts, DeepgramWarmConnectionManager, DEFAULT_REFINE_TIMEOUT,
};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::JoinHandle;

use crate::clipboard_audio::remove_clipboard_audio_file;
use crate::config::DaemonConfig;
use crate::runtime::PipelineEvent;
use crate::state_machine::AudioFallback;

use super::audio_io::{capture_audio_clipboard_loop, CaptureControl, ClipboardCapture};
use super::batch::{prepare_batch_backend, run_batch_session, BatchBackend};
use super::deepgram::{
    get_or_create_deepgram_manager, run_streaming_session, DeepgramMaintenanceKey,
};
use super::file_transcribe::FileTranscriptionError;
use super::refine::{map_audio_error, map_provider_error, recording_to_text, refine_transcript};
use super::LiveBackendState;

/// Extra margin on top of `DEFAULT_REFINE_TIMEOUT` so prompt loading and normal LLM text
/// refinement never race with the stall watchdog.
const TEXT_REFINE_WATCHDOG_MARGIN: Duration = Duration::from_secs(15);

pub(super) struct AbortOnDrop(pub(super) JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn run_session(
    state: Arc<LiveBackendState>,
    run_id: u64,
    config: DaemonConfig,
    is_test: bool,
    app_detector: Arc<dyn AppDetector>,
    event_tx: mpsc::UnboundedSender<(u64, PipelineEvent)>,
    stop_rx: oneshot::Receiver<()>,
    cancel_rx: oneshot::Receiver<()>,
    mut shutdown_rx: watch::Receiver<bool>,
) {
    let control = Arc::new(CaptureControl::new());
    let (cancelled_tx, mut cancelled_rx) = watch::channel(*shutdown_rx.borrow());
    if *shutdown_rx.borrow() {
        return;
    }

    // Bridge runtime oneshot control channels and backend shutdown onto both the blocking capture
    // Condvar and async watch channel.
    let bridge_control = Arc::clone(&control);
    let _bridge_guard = AbortOnDrop(tokio::spawn(async move {
        let mut stop_rx = stop_rx;
        let mut cancel_rx = cancel_rx;
        let mut stop_done = false;
        loop {
            tokio::select! {
                biased;
                res = shutdown_rx.changed() => {
                    if res.is_err() || *shutdown_rx.borrow() {
                        bridge_control.signal_cancel();
                        let _ = cancelled_tx.send(true);
                        break;
                    }
                }
                res = &mut cancel_rx => {
                    if res.is_ok() {
                        bridge_control.signal_cancel();
                        let _ = cancelled_tx.send(true);
                    }
                    break;
                }
                res = &mut stop_rx, if !stop_done => {
                    stop_done = true;
                    if res.is_ok() {
                        bridge_control.signal_stop();
                    }
                }
            }
        }
    }));

    let audio_clipboard_only = config.recording_mode.is_audio_clipboard() && !is_test;

    if !audio_clipboard_only {
        if let Err(err) = config.validate() {
            emit_if_active(&event_tx, &cancelled_rx, run_id, PipelineEvent::Failed(err));
            return;
        }
    }

    // Fast-fail missing API keys / invalid provider config / missing local engine before opening mic.
    let prepared_backend = if audio_clipboard_only {
        None
    } else {
        match prepare_transcription_backend(&state, &config).await {
            Ok(backend) => Some(backend),
            Err(err) => {
                emit_if_active(&event_tx, &cancelled_rx, run_id, PipelineEvent::Failed(err));
                return;
            }
        }
    };

    // Check microphone permission off the Tokio worker thread.
    let perms = Arc::clone(&state.permissions);
    let mic_status = tokio::task::spawn_blocking(move || perms.microphone_status()).await;
    if is_cancelled(&cancelled_rx) {
        return;
    }
    match mic_status {
        Ok(MicrophonePermissionStatus::Denied | MicrophonePermissionStatus::Restricted) => {
            emit_if_active(
                &event_tx,
                &cancelled_rx,
                run_id,
                PipelineEvent::Failed(DaemonStatusError::new(
                    DaemonErrorCode::MicrophonePermission,
                    Some("Microphone permission denied".to_owned()),
                )),
            );
            return;
        }
        Ok(_) => {}
        Err(err) => {
            emit_if_active(
                &event_tx,
                &cancelled_rx,
                run_id,
                PipelineEvent::Failed(DaemonStatusError::new(
                    DaemonErrorCode::Unknown,
                    Some(format!("microphone permission task failed: {err}")),
                )),
            );
            return;
        }
    }

    if audio_clipboard_only {
        match run_audio_clipboard_session(
            &state,
            run_id,
            &config,
            &control,
            &mut cancelled_rx,
            &event_tx,
        )
        .await
        {
            Ok(Some(ClipboardCapture {
                path,
                stopped_at,
                duration,
                interrupted,
            })) => {
                if is_cancelled(&cancelled_rx) {
                    let _ = tokio::task::spawn_blocking(move || {
                        remove_clipboard_audio_file(&path);
                    })
                    .await;
                    return;
                }
                let mut fallback = interrupted.then_some(AudioFallback::Interrupted);
                if config.audio_refine && !interrupted {
                    let text = recording_to_text(
                        &state,
                        run_id,
                        &config,
                        &path,
                        duration,
                        app_detector,
                        &mut cancelled_rx,
                        &event_tx,
                    )
                    .await;
                    match text {
                        Err(failure) => fallback = Some(AudioFallback::RefineFailed(failure)),
                        // Cancelled, or the text replaces the recording.
                        Ok(done) => {
                            let _ = tokio::task::spawn_blocking(move || {
                                remove_clipboard_audio_file(&path);
                            })
                            .await;
                            if let Some(text) = done {
                                let duration_secs = Some(stopped_at.elapsed().as_secs_f64());
                                let _ = event_tx.send((
                                    run_id,
                                    PipelineEvent::TranscriptReady {
                                        text,
                                        duration_secs,
                                    },
                                ));
                            }
                            return;
                        }
                    }
                }
                let duration_secs = Some(stopped_at.elapsed().as_secs_f64());
                let _ = event_tx.send((
                    run_id,
                    PipelineEvent::AudioFileReady {
                        path: Some(path),
                        duration_secs,
                        fallback,
                    },
                ));
            }
            Ok(None) => {
                if !is_cancelled(&cancelled_rx) {
                    let _ = event_tx.send((
                        run_id,
                        PipelineEvent::AudioFileReady {
                            path: None,
                            duration_secs: None,
                            fallback: None,
                        },
                    ));
                }
            }
            Err(err) => {
                emit_if_active(&event_tx, &cancelled_rx, run_id, PipelineEvent::Failed(err));
            }
        }
        return;
    }

    let prepared_backend = prepared_backend.expect("prepared backend present for transcription");

    let vocab_store = Arc::clone(&state.vocabulary_store);
    let keywords = tokio::task::spawn_blocking(move || vocab_store.load_keywords())
        .await
        .unwrap_or_default();
    if is_cancelled(&cancelled_rx) {
        return;
    }

    let outcome = match prepared_backend {
        PreparedBackend::DeepgramStream(manager, warm_gen) => {
            run_streaming_session(
                &state,
                run_id,
                &config,
                manager,
                warm_gen,
                keywords.clone(),
                &control,
                &mut cancelled_rx,
                &event_tx,
            )
            .await
        }
        PreparedBackend::Batch(batch_backend) => {
            run_batch_session(
                &state,
                run_id,
                &config,
                batch_backend,
                keywords.clone(),
                &control,
                &mut cancelled_rx,
                &event_tx,
            )
            .await
        }
    };

    if is_cancelled(&cancelled_rx) {
        return;
    }

    let (raw_transcript, post_stop_started) = match outcome {
        Ok(result) => result,
        Err(err) => {
            emit_if_active(&event_tx, &cancelled_rx, run_id, PipelineEvent::Failed(err));
            return;
        }
    };

    let raw_transcript = apply_vocabulary_corrections(&raw_transcript, &keywords);

    let final_transcript = if config.refine && !is_test && !raw_transcript.trim().is_empty() {
        emit_if_active(
            &event_tx,
            &cancelled_rx,
            run_id,
            PipelineEvent::RefiningStarted {
                watchdog_timeout: Some(DEFAULT_REFINE_TIMEOUT + TEXT_REFINE_WATCHDOG_MARGIN),
            },
        );
        match refine_transcript(
            &state,
            &config,
            &raw_transcript,
            Some(app_detector),
            &mut cancelled_rx,
        )
        .await
        {
            Some((text, refined)) => {
                if !refined {
                    emit_if_active(
                        &event_tx,
                        &cancelled_rx,
                        run_id,
                        PipelineEvent::TextRefinementFailed,
                    );
                }
                text
            }
            None => return, // Cancelled mid-refinement.
        }
    } else {
        raw_transcript
    };

    if is_cancelled(&cancelled_rx) {
        return;
    }

    let duration_secs = Some(post_stop_started.elapsed().as_secs_f64());
    let _ = event_tx.send((
        run_id,
        PipelineEvent::TranscriptReady {
            text: final_transcript,
            duration_secs,
        },
    ));
}

enum PreparedBackend {
    DeepgramStream(DeepgramWarmConnectionManager, u64),
    Batch(BatchBackend),
}

async fn prepare_transcription_backend(
    state: &LiveBackendState,
    config: &DaemonConfig,
) -> Result<PreparedBackend, DaemonStatusError> {
    if config.uses_live_streaming() {
        let api_key = config
            .provider_env
            .get(env_keys::DEEPGRAM_API_KEY)
            .ok_or_else(|| {
                DaemonStatusError::new(
                    DaemonErrorCode::MissingApiKey,
                    Some("DEEPGRAM_API_KEY nicht gesetzt".to_owned()),
                )
            })?;
        let maintenance =
            DeepgramMaintenanceKey::from_timeouts(&DeepgramStreamTimeouts::from_lookup(|k| {
                config.provider_env.get(k)
            }));
        let (manager, warm_gen) = get_or_create_deepgram_manager(
            state,
            state.endpoints.deepgram_ws_url(),
            api_key,
            maintenance,
        )
        .await
        .map_err(|err| map_provider_error(&err))?;
        return Ok(PreparedBackend::DeepgramStream(manager, warm_gen));
    }

    prepare_batch_backend(state, config).map(PreparedBackend::Batch)
}

pub(super) fn track_detached_task(state: &LiveBackendState, handle: Option<JoinHandle<()>>) {
    let Some(handle) = handle else {
        return;
    };
    if handle.is_finished() {
        return;
    }
    let mut reg = lock_unpoisoned(&state.registry);
    reg.detached_blocking.retain(|h| !h.is_finished());
    reg.detached_blocking.push(handle);
}

async fn run_audio_clipboard_session(
    state: &Arc<LiveBackendState>,
    run_id: u64,
    config: &DaemonConfig,
    control: &Arc<CaptureControl>,
    cancelled_rx: &mut watch::Receiver<bool>,
    event_tx: &mpsc::UnboundedSender<(u64, PipelineEvent)>,
) -> Result<Option<ClipboardCapture>, DaemonStatusError> {
    let factory = Arc::clone(&state.audio_factory);
    let device_name = config.input_device.clone();
    let capture_control = Arc::clone(control);
    let capture_events = event_tx.clone();
    let output_dir = lock_unpoisoned(&state.clipboard_audio_dir).clone();

    let mut capture_handle = tokio::task::spawn_blocking(move || {
        capture_audio_clipboard_loop(
            factory.as_ref(),
            device_name.as_deref(),
            &capture_control,
            run_id,
            &capture_events,
            &output_dir,
        )
    });

    let captured = tokio::select! {
        biased;
        _ = wait_cancelled(cancelled_rx) => {
            control.signal_cancel();
            if let Ok(Ok(Some(capture))) = capture_handle.await {
                let _ = tokio::task::spawn_blocking(move || {
                    remove_clipboard_audio_file(&capture.path);
                })
                .await;
            }
            return Ok(None);
        }
        res = &mut capture_handle => res,
    };

    let result = match captured {
        Ok(Ok(res)) => res,
        Ok(Err(audio_err)) => return Err(map_audio_error(&audio_err)),
        Err(join_err) => {
            return Err(DaemonStatusError::new(
                DaemonErrorCode::MicrophoneUnavailable,
                Some(format!("audio capture task panicked: {join_err}")),
            ));
        }
    };

    let Some(capture) = result else {
        return Ok(None);
    };

    if is_cancelled(cancelled_rx) {
        let _ = tokio::task::spawn_blocking(move || {
            remove_clipboard_audio_file(&capture.path);
        })
        .await;
        return Ok(None);
    }

    Ok(Some(capture))
}

pub(super) fn is_cancelled(cancelled_rx: &watch::Receiver<bool>) -> bool {
    *cancelled_rx.borrow()
}

pub(super) async fn wait_cancelled(cancelled_rx: &mut watch::Receiver<bool>) {
    if *cancelled_rx.borrow() {
        return;
    }
    while cancelled_rx.changed().await.is_ok() {
        if *cancelled_rx.borrow() {
            return;
        }
    }
    // Bridge exited without sending `true`; stay pending forever so sibling futures win.
    std::future::pending::<()>().await;
}

/// Spawn a blocking task and register its teardown handle in `state.registry.detached_blocking`
/// *before* releasing the lock so [`LiveDictationBackend::shutdown`] reliably awaits it.
pub(super) fn spawn_tracked_blocking<T, F>(
    state: &LiveBackendState,
    work: F,
) -> Result<oneshot::Receiver<T>, FileTranscriptionError>
where
    T: Send + 'static,
    F: FnOnce() -> T + Send + 'static,
{
    let mut reg = lock_unpoisoned(&state.registry);
    if reg.shutting_down {
        return Err(FileTranscriptionError::Cancelled);
    }
    let (tx, rx) = oneshot::channel();
    let tracker = tokio::spawn(async move {
        if let Ok(value) = tokio::task::spawn_blocking(work).await {
            let _ = tx.send(value);
        }
    });
    reg.detached_blocking.retain(|h| !h.is_finished());
    reg.detached_blocking.push(tracker);
    Ok(rx)
}

pub(super) async fn wait_either_cancelled(
    cancelled_rx: &mut watch::Receiver<bool>,
    shutdown_rx: &mut watch::Receiver<bool>,
) {
    tokio::select! {
        _ = wait_cancelled(cancelled_rx) => {}
        _ = wait_cancelled(shutdown_rx) => {}
    }
}

pub(super) fn emit_if_active(
    event_tx: &mpsc::UnboundedSender<(u64, PipelineEvent)>,
    cancelled_rx: &watch::Receiver<bool>,
    run_id: u64,
    event: PipelineEvent,
) {
    if !*cancelled_rx.borrow() {
        let _ = event_tx.send((run_id, event));
    }
}
