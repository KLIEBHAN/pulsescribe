use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use pulsescribe_audio::TARGET_SAMPLE_RATE;
use pulsescribe_core::env::keys as env_keys;
use pulsescribe_core::{lock_unpoisoned, DaemonErrorCode, DaemonStatusError};
use pulsescribe_local_asr::LocalAsrError;
use pulsescribe_providers::{
    CloudProvider, DeepgramRestProvider, GroqProvider, OpenAiCompatibleProvider, OpenAiProvider,
    TranscriptionRequest,
};
use tokio::sync::{mpsc, watch};

use crate::config::{DaemonConfig, DaemonMode, LocalPreviewMode};
use crate::local_preview::{
    run_active_model_preview_worker, ActiveModelPreviewParams, PreviewCadence, SettledPreviewStore,
};
use crate::runtime::PipelineEvent;

use super::audio_io::{
    capture_batch_loop, write_private_temp_recording, BatchCapture, CaptureControl,
};
use super::local::{
    map_local_asr_error, run_local_preview_worker, stop_preview_worker, LocalTranscriber,
    LocalTranscriptionRequest,
};
use super::local_preload::{
    finish_dictation_download, format_model_download_status, notify_dictation_download_progress,
    start_dictation_download,
};
use super::refine::{
    map_audio_error, map_openai_compatible_config_error, map_provider_error,
    map_transcription_error,
};
use super::session::{emit_if_active, is_cancelled, wait_cancelled};
use super::LiveBackendState;

const LOCAL_PREVIEW_CHANNEL_CAPACITY: usize = 64;

pub(super) enum BatchBackend {
    Cloud(CloudProvider),
    Local(Arc<dyn LocalTranscriber>),
}

pub(super) fn prepare_batch_backend(
    state: &LiveBackendState,
    config: &DaemonConfig,
) -> Result<BatchBackend, DaemonStatusError> {
    match config.mode {
        DaemonMode::Local => {
            let local = state.local_transcriber.clone().ok_or_else(|| {
                DaemonStatusError::new(
                    DaemonErrorCode::MissingDependency,
                    Some("Local ASR engine is not configured in this build".to_owned()),
                )
            })?;
            Ok(BatchBackend::Local(local))
        }
        DaemonMode::OpenAi => {
            let api_key = config
                .provider_env
                .get(env_keys::OPENAI_API_KEY)
                .ok_or_else(|| {
                    DaemonStatusError::new(
                        DaemonErrorCode::MissingApiKey,
                        Some("OPENAI_API_KEY nicht gesetzt".to_owned()),
                    )
                })?;
            let provider = OpenAiProvider::with_base_url(
                state.http_client.clone(),
                state.endpoints.openai_url(),
                api_key,
            )
            .map_err(|err| map_provider_error(&err))?;
            Ok(BatchBackend::Cloud(CloudProvider::OpenAi(provider)))
        }
        DaemonMode::Groq => {
            let api_key = config
                .provider_env
                .get(env_keys::GROQ_API_KEY)
                .ok_or_else(|| {
                    DaemonStatusError::new(
                        DaemonErrorCode::MissingApiKey,
                        Some("GROQ_API_KEY nicht gesetzt".to_owned()),
                    )
                })?;
            let provider = GroqProvider::with_base_url(
                state.http_client.clone(),
                state.endpoints.groq_url(),
                api_key,
            )
            .map_err(|err| map_provider_error(&err))?;
            Ok(BatchBackend::Cloud(CloudProvider::Groq(provider)))
        }
        DaemonMode::Deepgram => {
            let api_key = config
                .provider_env
                .get(env_keys::DEEPGRAM_API_KEY)
                .ok_or_else(|| {
                    DaemonStatusError::new(
                        DaemonErrorCode::MissingApiKey,
                        Some("DEEPGRAM_API_KEY nicht gesetzt".to_owned()),
                    )
                })?;
            let provider = DeepgramRestProvider::with_base_url(
                state.http_client.clone(),
                state.endpoints.deepgram_rest_url(),
                api_key,
            )
            .map_err(|err| map_provider_error(&err))?;
            Ok(BatchBackend::Cloud(CloudProvider::Deepgram(provider)))
        }
        DaemonMode::OpenAiCompatible => {
            let base_url = config
                .provider_env
                .get(env_keys::OPENAI_COMPATIBLE_BASE_URL)
                .ok_or_else(|| {
                    DaemonStatusError::new(
                        DaemonErrorCode::MissingApiKey,
                        Some("OPENAI_COMPATIBLE_BASE_URL nicht gesetzt".to_owned()),
                    )
                })?;
            let api_key = config
                .provider_env
                .get(env_keys::OPENAI_COMPATIBLE_API_KEY)
                .map(ToOwned::to_owned);
            let default_model = config
                .provider_env
                .get(env_keys::OPENAI_COMPATIBLE_MODEL)
                .map(ToOwned::to_owned);
            let provider = OpenAiCompatibleProvider::new(
                state.http_client.clone(),
                base_url,
                api_key,
                default_model,
            )
            .map_err(|err| map_openai_compatible_config_error(&err))?;
            Ok(BatchBackend::Cloud(CloudProvider::OpenAiCompatible(
                provider,
            )))
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn run_batch_session(
    state: &Arc<LiveBackendState>,
    run_id: u64,
    config: &DaemonConfig,
    backend: BatchBackend,
    keywords: Vec<String>,
    control: &Arc<CaptureControl>,
    cancelled_rx: &mut watch::Receiver<bool>,
    event_tx: &mpsc::UnboundedSender<(u64, PipelineEvent)>,
) -> Result<(String, Instant), DaemonStatusError> {
    let factory = Arc::clone(&state.audio_factory);
    let device_name = config.input_device.clone();
    let capture_control = Arc::clone(control);
    let capture_events = event_tx.clone();

    let (preview_tx, mut preview_session, settled_preview) = match &backend {
        BatchBackend::Local(local) => match config.local_preview {
            LocalPreviewMode::Streaming => {
                let (tx, rx) =
                    std::sync::mpsc::sync_channel::<Vec<f32>>(LOCAL_PREVIEW_CHANNEL_CAPACITY);
                let cancel = Arc::new(AtomicBool::new(false));
                let local_clone = Arc::clone(local);
                let language = config.language.clone();
                let preview_events = event_tx.clone();
                let cancel_worker = Arc::clone(&cancel);
                let handle = tokio::task::spawn_blocking(move || {
                    run_local_preview_worker(
                        local_clone.as_ref(),
                        language.as_deref(),
                        rx,
                        run_id,
                        &cancel_worker,
                        &preview_events,
                    );
                });
                (Some(tx), Some((cancel, handle)), None)
            }
            LocalPreviewMode::ActiveModel
                if local.supports_active_model_preview(config.model.as_deref()) =>
            {
                let (tx, rx) =
                    std::sync::mpsc::sync_channel::<Vec<f32>>(LOCAL_PREVIEW_CHANNEL_CAPACITY);
                let cancel = Arc::new(AtomicBool::new(false));
                let local_clone = Arc::clone(local);
                let model = config.model.clone();
                let language = config.language.clone();
                let preview_keywords = keywords.clone();
                let cadence = if local.prefers_fast_preview_cadence(model.as_deref()) {
                    PreviewCadence::FAST_ANE
                } else {
                    PreviewCadence::STANDARD
                };
                let settled = local
                    .trims_silence_before_inference(model.as_deref())
                    .then(|| Arc::new(SettledPreviewStore::default()));
                let settled_for_worker = settled.clone();
                let preview_events = event_tx.clone();
                let cancel_worker = Arc::clone(&cancel);
                let handle = tokio::task::spawn_blocking(move || {
                    run_active_model_preview_worker(ActiveModelPreviewParams {
                        local: local_clone.as_ref(),
                        model,
                        language,
                        keywords: preview_keywords,
                        cadence,
                        settled: settled_for_worker,
                        rx,
                        run_id,
                        cancel_flag: cancel_worker,
                        event_tx: &preview_events,
                    });
                });
                (Some(tx), Some((cancel, handle)), settled)
            }
            LocalPreviewMode::ActiveModel | LocalPreviewMode::Off => (None, None, None),
        },
        _ => (None, None, None),
    };

    let settled_for_capture = settled_preview.clone();
    let mut capture_handle = tokio::task::spawn_blocking(move || {
        capture_batch_loop(
            factory.as_ref(),
            device_name.as_deref(),
            &capture_control,
            run_id,
            &capture_events,
            preview_tx,
            settled_for_capture.as_deref(),
        )
    });

    let captured = tokio::select! {
        biased;
        _ = wait_cancelled(cancelled_rx) => {
            if let Some((ref cancel, _)) = preview_session {
                cancel.store(true, Ordering::Release);
            }
            control.signal_cancel();
            let _ = capture_handle.await;
            stop_preview_worker(state, preview_session.take());
            return Ok((String::new(), Instant::now()));
        }
        res = &mut capture_handle => res,
    };

    stop_preview_worker(state, preview_session.take());

    let BatchCapture {
        samples_16k,
        had_speech,
        stopped_at: post_stop_started,
        reached_limit,
        interruption,
    } = match captured {
        Ok(Ok(batch)) => batch,
        Ok(Err(audio_err)) => return Err(map_audio_error(&audio_err)),
        Err(join_err) => {
            return Err(DaemonStatusError::new(
                DaemonErrorCode::MicrophoneUnavailable,
                Some(format!("audio capture task panicked: {join_err}")),
            ));
        }
    };

    if is_cancelled(cancelled_rx) {
        return Ok((String::new(), post_stop_started));
    }

    if reached_limit {
        emit_if_active(
            event_tx,
            cancelled_rx,
            run_id,
            PipelineEvent::CaptureLimitReached,
        );
    }
    if let Some(audio_err) = interruption {
        emit_if_active(
            event_tx,
            cancelled_rx,
            run_id,
            PipelineEvent::CaptureInterrupted(map_audio_error(&audio_err)),
        );
    }

    if samples_16k.is_empty() || !had_speech {
        return Ok((String::new(), post_stop_started));
    }

    let transcription_started = PipelineEvent::TranscriptionStarted {
        audio: Duration::from_secs_f64(samples_16k.len() as f64 / f64::from(TARGET_SAMPLE_RATE)),
    };

    match backend {
        BatchBackend::Local(local) => {
            if let Some(reused) = settled_preview
                .as_ref()
                .and_then(|store| store.take_reusable(&samples_16k))
            {
                tracing::debug!(
                    chars = reused.len(),
                    "reused settled active-model preview as final transcript"
                );
                return Ok((reused, post_stop_started));
            }
            let cancel_flag = Arc::new(AtomicBool::new(false));
            // If the configured curated local model is not yet cached (for example, dictation
            // triggered before background download completed or after an offline start), download
            // it on demand sharing `ModelDownloader`'s per-model lock.
            if let Some((cache, downloader)) = local.auto_downloader() {
                let local_probe = Arc::clone(&local);
                let model_probe = config.model.clone();
                let missing = tokio::task::spawn_blocking(move || {
                    local_probe.missing_download_spec(model_probe.as_deref())
                })
                .await
                .map_err(|err| {
                    DaemonStatusError::new(
                        DaemonErrorCode::Unknown,
                        Some(format!("local model cache probe panicked: {err}")),
                    )
                })??;

                if let Some(spec) = missing {
                    tracing::info!(
                        model = spec.id,
                        "local ASR model missing during dictation; downloading automatically"
                    );
                    let initial_label = format!("Downloading {}", spec.id);
                    let _ = event_tx.send((
                        run_id,
                        PipelineEvent::ModelDownloadProgress {
                            detail: Some(initial_label.clone()),
                            update_detail: true,
                        },
                    ));
                    let dl_cancel = Arc::clone(&cancel_flag);
                    let cancel_for_reg = Arc::clone(&cancel_flag);
                    let progress_tx = event_tx.clone();
                    let state_start = Arc::clone(state);
                    let state_cb = Arc::clone(state);
                    let owned_transfer = Arc::new(AtomicBool::new(false));
                    let owned_start = Arc::clone(&owned_transfer);
                    let mut last_label = initial_label;
                    let mut last_watchdog_bump = Instant::now();
                    let dl_fut = downloader.ensure_downloaded_observing(
                        &cache,
                        spec,
                        &dl_cancel,
                        move || {
                            owned_start.store(true, Ordering::Release);
                            start_dictation_download(&state_start, run_id, spec.id, cancel_for_reg);
                        },
                        move |progress, from_peer| {
                            let label = format_model_download_status(spec.id, &progress);
                            let label_changed = label != last_label;
                            // Refresh the stall watchdog at most once per second (or whenever the
                            // visible download label changes) while bytes flow—including peer
                            // transfer progress forwarded while awaiting the per-model slot.
                            if label_changed
                                || last_watchdog_bump.elapsed() >= Duration::from_secs(1)
                            {
                                last_watchdog_bump = Instant::now();
                                let detail = if label_changed {
                                    last_label = label.clone();
                                    Some(label)
                                } else {
                                    None
                                };
                                let _ = progress_tx.send((
                                    run_id,
                                    PipelineEvent::ModelDownloadProgress {
                                        detail,
                                        update_detail: label_changed,
                                    },
                                ));
                            }
                            if !from_peer {
                                notify_dictation_download_progress(&state_cb, run_id, progress);
                            }
                        },
                    );
                    tokio::pin!(dl_fut);
                    let dl_res = tokio::select! {
                        biased;
                        _ = wait_cancelled(cancelled_rx) => {
                            cancel_flag.store(true, Ordering::Release);
                            // Await cooperative exit (<=50 ms via `race_with_cancel`) so
                            // `download_single_file` closes and unlinks `.part` files cleanly.
                            let _ = dl_fut.await;
                            if owned_transfer.load(Ordering::Acquire) {
                                finish_dictation_download(state, run_id, spec.id, Err(""));
                            }
                            return Ok((String::new(), post_stop_started));
                        }
                        res = &mut dl_fut => res,
                    };
                    if owned_transfer.load(Ordering::Acquire) {
                        match &dl_res {
                            Ok(_) => finish_dictation_download(state, run_id, spec.id, Ok(())),
                            Err(LocalAsrError::Cancelled) => {
                                finish_dictation_download(state, run_id, spec.id, Err(""));
                            }
                            Err(err) => {
                                let msg = err.to_string();
                                finish_dictation_download(state, run_id, spec.id, Err(&msg));
                            }
                        }
                    }
                    match dl_res {
                        Ok(_) => {
                            // Restore the standard `"Transcribing…"` overlay text and grant offline
                            // inference a fresh watchdog window.
                            let _ = event_tx.send((
                                run_id,
                                PipelineEvent::ModelDownloadProgress {
                                    detail: None,
                                    update_detail: true,
                                },
                            ));
                        }
                        Err(LocalAsrError::Cancelled) => {
                            return Ok((String::new(), post_stop_started));
                        }
                        Err(err) => return Err(map_local_asr_error(&err)),
                    }
                }
            }
            // After a download, whose progress events reset the watchdog to the plain timeout.
            emit_if_active(event_tx, cancelled_rx, run_id, transcription_started);
            let request = LocalTranscriptionRequest {
                samples_16k,
                model: config.model.clone(),
                language: config.language.clone(),
                keywords,
                cancel_flag: Arc::clone(&cancel_flag),
            };
            let mut local_handle = tokio::task::spawn_blocking(move || local.transcribe(request));
            let res = tokio::select! {
                biased;
                _ = wait_cancelled(cancelled_rx) => {
                    cancel_flag.store(true, Ordering::Release);
                    // Retain the blocking task handle so `shutdown()` awaits local inference teardown.
                    let tracker = tokio::spawn(async move {
                        let _ = local_handle.await;
                    });
                    let mut reg = lock_unpoisoned(&state.registry);
                    reg.detached_blocking.retain(|h| !h.is_finished());
                    reg.detached_blocking.push(tracker);
                    return Ok((String::new(), post_stop_started));
                }
                res = &mut local_handle => res,
            };
            match res {
                Ok(Ok(text)) => Ok((text, post_stop_started)),
                Ok(Err(err)) => Err(err),
                Err(join_err) => Err(DaemonStatusError::new(
                    DaemonErrorCode::Unknown,
                    Some(format!("local transcription task panicked: {join_err}")),
                )),
            }
        }
        BatchBackend::Cloud(provider) => {
            emit_if_active(event_tx, cancelled_rx, run_id, transcription_started);
            let ogg_opus = provider.accepts_ogg_opus();
            let upload_guard = tokio::task::spawn_blocking(move || {
                write_private_temp_recording(&samples_16k, ogg_opus)
            })
            .await
            .map_err(|err| {
                DaemonStatusError::new(
                    DaemonErrorCode::Unknown,
                    Some(format!("temp audio task panicked: {err}")),
                )
            })?
            .map_err(|err| map_audio_error(&err))?;

            if is_cancelled(cancelled_rx) {
                upload_guard.remove_async().await;
                return Ok((String::new(), post_stop_started));
            }

            let mut request =
                TranscriptionRequest::new(upload_guard.path()).with_keywords(keywords);
            if let Some(model) = config.model.as_deref() {
                request = request.with_model(model);
            }
            if let Some(language) = config.language.as_deref() {
                request = request.with_language(language);
            }

            let transcribe_res = {
                let fut = provider.transcribe(&request);
                tokio::pin!(fut);
                tokio::select! {
                    biased;
                    _ = wait_cancelled(cancelled_rx) => None,
                    res = &mut fut => Some(res),
                }
            };
            // Drop `fut` above first so any open streaming file handle closes before unlinking.
            upload_guard.remove_async().await;

            match transcribe_res {
                None => Ok((String::new(), post_stop_started)),
                Some(res) => res
                    .map(|text| (text, post_stop_started))
                    .map_err(|err| map_transcription_error(&provider, &err)),
            }
        }
    }
}
