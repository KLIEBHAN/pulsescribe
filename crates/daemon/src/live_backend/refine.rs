use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use pulsescribe_audio::{encode_ogg_opus_16k_mono, AudioError};
use pulsescribe_core::daemon_status_feedback::{PRO_LICENSE_INVALID, PRO_QUOTA_EXHAUSTED};
use pulsescribe_core::env::{keys as env_keys, parse_bool};
use pulsescribe_core::transcript_delivery::RefineFailure;
use pulsescribe_core::{apply_vocabulary_corrections, DaemonErrorCode, DaemonStatusError};
use pulsescribe_platform::{is_permission_related_message, AppDetector};
use pulsescribe_providers::{
    detect_context_with, format_vocabulary_prompt, parse_app_contexts_json, CloudProvider,
    LlmRefineProvider, OpenRouterRouting, ProviderError, RefineProviderKind,
    DEFAULT_REFINE_PROVIDER, DEFAULT_REFINE_TIMEOUT,
};
use tokio::sync::{mpsc, watch};

use crate::config::{DaemonConfig, DaemonMode};
use crate::runtime::PipelineEvent;

use super::deepgram::{classify_ws_error, WsErrorKind};
use super::session::{emit_if_active, is_cancelled, spawn_tracked_blocking, wait_cancelled};
use super::{LiveBackendState, LiveDictationBackend};

/// Upper bound for one audio refinement request, whatever the recording length.
const MAX_AUDIO_REFINE_TIMEOUT: Duration = Duration::from_secs(300);
/// Extra time before the stall watchdog fires, so a request timeout still copies the recording.
const AUDIO_REFINE_WATCHDOG_MARGIN: Duration = Duration::from_secs(30);

pub(super) async fn refine_transcript(
    state: &LiveBackendState,
    config: &DaemonConfig,
    transcript: &str,
    app_detector: Option<Arc<dyn AppDetector>>,
    cancelled_rx: &mut watch::Receiver<bool>,
) -> Option<(String, bool)> {
    let provider = match build_refine_provider(state, config) {
        Ok(p) => p,
        Err(err) => {
            tracing::warn!(
                reason = %safe_provider_error_summary(&err),
                "LLM refinement skipped; keeping original transcript"
            );
            return Some((transcript.to_owned(), false));
        }
    };

    let instruction = tokio::select! {
        biased;
        _ = wait_cancelled(cancelled_rx) => return None,
        res = load_refine_instruction(state, config, app_detector) => match res {
            Ok(instruction) => instruction,
            Err(err) => {
                tracing::warn!(error = %err, "failed to load refinement context; keeping original");
                return Some((transcript.to_owned(), false));
            }
        }
    };

    let refine_res = tokio::select! {
        biased;
        _ = wait_cancelled(cancelled_rx) => return None,
        res = provider.refine_with_prompt(
            transcript,
            &instruction,
            config.refine_model.as_deref(),
        ) => res,
    };

    match refine_res {
        Ok(refined) if !refined.trim().is_empty() => Some((refined, true)),
        Ok(_) => {
            tracing::warn!("LLM refinement returned empty text; keeping original transcript");
            Some((transcript.to_owned(), false))
        }
        Err(err) => {
            tracing::warn!(
                provider = provider.kind().as_str(),
                reason = %safe_provider_error_summary(&err),
                "LLM refinement failed; keeping original transcript"
            );
            Some((transcript.to_owned(), false))
        }
    }
}

/// Resolve the refine prompt for the frontmost app from `prompts.toml` and context settings.
async fn load_refine_instruction(
    state: &LiveBackendState,
    config: &DaemonConfig,
    app_detector: Option<Arc<dyn AppDetector>>,
) -> Result<String, tokio::task::JoinError> {
    let prompts_store = Arc::clone(&state.prompts_store);
    let (frontmost_app, prompts) = tokio::task::spawn_blocking(move || {
        let frontmost = app_detector.and_then(|d| d.frontmost_app());
        (frontmost, prompts_store.load())
    })
    .await?;

    let env_app_contexts = config
        .provider_env
        .get(env_keys::PULSESCRIBE_APP_CONTEXTS)
        .map(parse_app_contexts_json)
        .unwrap_or_default();
    let voice_commands = config
        .provider_env
        .get(env_keys::PULSESCRIBE_VOICE_COMMANDS)
        .and_then(|v| parse_bool(Some(v)))
        .unwrap_or(true);

    let detected = detect_context_with(
        None,
        config.context.as_deref(),
        frontmost_app.as_deref(),
        &env_app_contexts,
        &prompts,
    );
    Ok(prompts.refine_prompt_for_context(detected.context, voice_commands))
}

/// Request timeout for refining a recording of `duration`.
///
/// Audio models answer in roughly 0.15x real time (7 minutes took about a minute), so half the
/// duration on top of the text timeout leaves ample headroom.
fn audio_refine_timeout(duration: Duration) -> Duration {
    (DEFAULT_REFINE_TIMEOUT + duration / 2).min(MAX_AUDIO_REFINE_TIMEOUT)
}

/// Turn the recording at `path` into text: with the refine model or, if that fails, with the
/// configured transcription provider.
///
/// Returns `Ok(None)` when cancelled, and an error when both fail and the file should be kept.
#[allow(clippy::too_many_arguments)]
pub(super) async fn recording_to_text(
    state: &Arc<LiveBackendState>,
    run_id: u64,
    config: &DaemonConfig,
    path: &Path,
    duration: Duration,
    app_detector: Arc<dyn AppDetector>,
    cancelled_rx: &mut watch::Receiver<bool>,
    event_tx: &mpsc::UnboundedSender<(u64, PipelineEvent)>,
) -> Result<Option<String>, RefineFailure> {
    if is_cancelled(cancelled_rx) {
        return Ok(None);
    }
    let timeout = audio_refine_timeout(duration);
    // The watchdog discards the recording, so it must never fire before the steps below end.
    let watchdog_timeout = timeout + AUDIO_REFINE_WATCHDOG_MARGIN;
    emit_if_active(
        event_tx,
        cancelled_rx,
        run_id,
        PipelineEvent::RefiningStarted {
            watchdog_timeout: Some(watchdog_timeout),
        },
    );
    let started = Instant::now();
    let refine_cancel = cancelled_rx.clone();
    // Bound encoding and request together.
    let refine = tokio::time::timeout(
        timeout,
        refine_audio(state, config, path, timeout, app_detector, refine_cancel),
    );
    let refined = tokio::select! {
        biased;
        _ = wait_cancelled(cancelled_rx) => return Ok(None),
        res = refine => res.unwrap_or_else(|_| {
            Err(std::io::Error::from(std::io::ErrorKind::TimedOut).into())
        }),
    };
    if is_cancelled(cancelled_rx) {
        return Ok(None);
    }
    let err = match refined {
        Ok(text) => {
            tracing::info!(
                audio_secs = duration.as_secs_f64(),
                elapsed_secs = started.elapsed().as_secs_f64(),
                chars = text.chars().count(),
                "audio refinement finished"
            );
            return Ok(Some(text));
        }
        Err(err) => err,
    };

    let failure = classify_refine_failure(&err);
    tracing::warn!(
        reason = %safe_provider_error_summary(&err),
        failure = failure.reason(),
        audio_secs = duration.as_secs_f64(),
        elapsed_secs = started.elapsed().as_secs_f64(),
        "audio refinement failed; transcribing the recording instead"
    );
    emit_if_active(
        event_tx,
        cancelled_rx,
        run_id,
        PipelineEvent::RefineFallbackStarted {
            failure,
            watchdog_timeout,
        },
    );
    let started = Instant::now();
    let transcribed = transcribe_unrefined(state, config, path, timeout, cancelled_rx).await;
    if is_cancelled(cancelled_rx) {
        return Ok(None);
    }
    match transcribed {
        Ok(text) => {
            tracing::info!(
                provider = config.mode.as_str(),
                elapsed_secs = started.elapsed().as_secs_f64(),
                chars = text.chars().count(),
                "recording transcribed without the refine model"
            );
            Ok(Some(text))
        }
        Err(reason) => {
            tracing::warn!(%reason, "fallback transcription failed; copying the recording instead");
            Err(failure)
        }
    }
}

/// Transcribe the recording at `path` with the configured provider, without text refinement.
///
/// Never downloads a missing local model: that could take minutes, and the network may be down.
async fn transcribe_unrefined(
    state: &Arc<LiveBackendState>,
    config: &DaemonConfig,
    path: &Path,
    timeout: Duration,
    cancelled_rx: &mut watch::Receiver<bool>,
) -> Result<String, String> {
    if config.mode == DaemonMode::Local {
        if let Some(local) = state.local_transcriber.clone() {
            let model = config.model.clone();
            let missing =
                tokio::task::spawn_blocking(move || local.missing_download_spec(model.as_deref()))
                    .await
                    .map_err(|err| err.to_string())?
                    .map_err(|err| err.to_string())?;
            if let Some(spec) = missing {
                return Err(format!("local model {} is not downloaded", spec.id));
            }
        }
    }

    let config = DaemonConfig {
        refine: false,
        ..config.clone()
    };
    let backend = LiveDictationBackend {
        inner: Arc::clone(state),
    };
    let (stop_tx, stop_rx) = watch::channel(false);
    let transcribe = backend.transcribe_audio_file(path, &config, stop_rx, |_| {});
    tokio::pin!(transcribe);
    let result = tokio::select! {
        biased;
        _ = wait_cancelled(cancelled_rx) => None,
        _ = tokio::time::sleep(timeout) => None,
        res = &mut transcribe => Some(res),
    };
    let Some(result) = result else {
        // Let the worker release the file before the caller deletes or copies it.
        stop_tx.send_replace(true);
        let _ = transcribe.await;
        return Err("timed out or cancelled".to_owned());
    };
    match result {
        Ok(done) if done.text.trim().is_empty() => Err("no speech recognized".to_owned()),
        Ok(done) => Ok(done.text),
        Err(err) => Err(err.to_string()),
    }
}

pub(super) fn classify_refine_failure(err: &ProviderError) -> RefineFailure {
    match err {
        ProviderError::MissingConfig(_) | ProviderError::InvalidInput(_) => {
            RefineFailure::NotConfigured
        }
        ProviderError::ApiStatus { status, .. } => match status {
            401 | 403 => RefineFailure::KeyRejected,
            402 | 429 => RefineFailure::LimitReached,
            408 | 504 => RefineFailure::TimedOut,
            400 | 404 | 413 | 415 | 422 => RefineFailure::RecordingRejected,
            _ => RefineFailure::Unexpected,
        },
        // A connect timeout counts as unreachable, so check it before `is_timeout`.
        ProviderError::Http(err) if err.is_connect() => RefineFailure::Unreachable,
        ProviderError::Http(err) if err.is_timeout() => RefineFailure::TimedOut,
        ProviderError::Io(err) if err.kind() == std::io::ErrorKind::TimedOut => {
            RefineFailure::TimedOut
        }
        ProviderError::InvalidResponse { .. } => RefineFailure::NoAnswer,
        ProviderError::Http(_) | ProviderError::Io(_) | ProviderError::WebSocket { .. } => {
            RefineFailure::Unexpected
        }
    }
}

/// Send the recording at `path` with the resolved refine prompt to the refine model.
///
/// Returns the finished text, or an empty string when the model heard no speech.
async fn refine_audio(
    state: &LiveBackendState,
    config: &DaemonConfig,
    path: &Path,
    timeout: Duration,
    app_detector: Arc<dyn AppDetector>,
    cancelled_rx: watch::Receiver<bool>,
) -> Result<String, ProviderError> {
    let cancelled_err = || ProviderError::Io(std::io::Error::from(std::io::ErrorKind::Interrupted));
    if is_cancelled(&cancelled_rx) {
        return Err(cancelled_err());
    }
    let task_failed = |err: tokio::task::JoinError| ProviderError::Io(std::io::Error::other(err));
    let provider = build_refine_provider(state, config)?.with_timeout(timeout);

    let wav_path = path.to_owned();
    let vocab_store = Arc::clone(&state.vocabulary_store);
    let blocking_cancel = cancelled_rx.clone();
    let load_audio = spawn_tracked_blocking(state, move || {
        if is_cancelled(&blocking_cancel) {
            return None;
        }
        let ogg = pulsescribe_audio::read_wav(&wav_path).and_then(|wav| {
            if is_cancelled(&blocking_cancel) {
                return Err(AudioError::Io(std::io::Error::from(
                    std::io::ErrorKind::Interrupted,
                )));
            }
            encode_ogg_opus_16k_mono(wav.samples())
        });
        if is_cancelled(&blocking_cancel) {
            return None;
        }
        Some((ogg, vocab_store.load_keywords()))
    })
    .map_err(|_| cancelled_err())?;

    let mut prompt = load_refine_instruction(state, config, Some(app_detector))
        .await
        .map_err(task_failed)?;
    let Some((ogg, keywords)) = load_audio.await.map_err(|_| cancelled_err())? else {
        return Err(cancelled_err());
    };
    let ogg = ogg.map_err(|err| std::io::Error::other(err.to_string()))?;

    if is_cancelled(&cancelled_rx) {
        return Err(cancelled_err());
    }
    if let Some(terms) = format_vocabulary_prompt(&keywords) {
        prompt.push_str("\n\nMögliche Eigennamen und Fachbegriffe in der Aufnahme: ");
        prompt.push_str(&terms);
    }
    let text = provider.refine_audio(&ogg, &prompt).await?;
    Ok(apply_vocabulary_corrections(&text, &keywords))
}

fn build_refine_provider(
    state: &LiveBackendState,
    config: &DaemonConfig,
) -> Result<LlmRefineProvider, ProviderError> {
    let raw_provider = config
        .refine_provider
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_REFINE_PROVIDER.as_str());
    let kind: RefineProviderKind = raw_provider.parse()?;
    // `with_base_url` reports a missing key or server URL.
    let api_key = config
        .provider_env
        .get(kind.api_key_env_var())
        .unwrap_or_default();
    let (client, base_url) = if kind == RefineProviderKind::OpenAiCompatible {
        let base_url = config
            .provider_env
            .get(env_keys::PULSESCRIBE_REFINE_BASE_URL);
        (&state.refine_server_client, base_url.unwrap_or_default())
    } else {
        (&state.http_client, state.endpoints.refine_url(kind))
    };

    let mut provider = LlmRefineProvider::with_base_url(client.clone(), kind, base_url, api_key)?;

    if let Some(model) = config.refine_model.as_deref() {
        provider = provider.with_default_model(model)?;
    }

    if kind == RefineProviderKind::OpenAiCompatible {
        let effort = config
            .provider_env
            .get(env_keys::PULSESCRIBE_REFINE_REASONING_EFFORT);
        provider = provider.with_reasoning_effort(effort);
    }
    if kind == RefineProviderKind::OpenRouter {
        if let Some(raw_order) = config.provider_env.get(env_keys::OPENROUTER_PROVIDER_ORDER) {
            let allow_fallbacks = config
                .provider_env
                .get(env_keys::OPENROUTER_ALLOW_FALLBACKS)
                .and_then(|v| parse_bool(Some(v)))
                .unwrap_or(true);
            provider = provider
                .with_openrouter_routing(OpenRouterRouting::parse(raw_order, allow_fallbacks));
        }
    }

    Ok(provider)
}

pub(super) fn safe_provider_error_summary(err: &ProviderError) -> String {
    match err {
        ProviderError::MissingConfig(msg) => msg.clone(),
        ProviderError::InvalidInput(_) => "Invalid provider configuration".to_owned(),
        ProviderError::ApiStatus {
            provider, status, ..
        } => format!("{provider} API returned HTTP {status}"),
        ProviderError::Http(http_err) if http_err.is_timeout() => {
            "HTTP request timed out".to_owned()
        }
        ProviderError::Http(_) => "HTTP request failed".to_owned(),
        ProviderError::WebSocket {
            provider, detail, ..
        } => match classify_ws_error(detail) {
            WsErrorKind::Auth => format!("{provider} WebSocket authentication failed"),
            WsErrorKind::Timeout => format!("{provider} WebSocket connection timed out"),
            WsErrorKind::Connection => format!("{provider} WebSocket connection failed"),
        },
        ProviderError::InvalidResponse { provider, .. } => {
            format!("{provider} returned an invalid response")
        }
        ProviderError::Io(io_err) => format!("I/O error ({:?})", io_err.kind()),
    }
}

pub(super) fn map_openai_compatible_config_error(err: &ProviderError) -> DaemonStatusError {
    match err {
        ProviderError::InvalidInput(_) => DaemonStatusError::new(
            DaemonErrorCode::InvalidProvider,
            Some(
                "Invalid OPENAI_COMPATIBLE_BASE_URL or OpenAI-compatible provider configuration"
                    .to_owned(),
            ),
        ),
        other => map_provider_error(other),
    }
}

/// Map a cloud transcription error. PulseScribe Pro answers 401 for a missing, invalid, or
/// inactive license key and 429 for a used-up monthly quota, so those get their own message
/// (code `Unknown`, whose label is the detail) instead of "missing API key" or "connection".
pub(super) fn map_transcription_error(
    provider: &CloudProvider,
    err: &ProviderError,
) -> DaemonStatusError {
    let pro_detail = match err {
        ProviderError::ApiStatus { status: 401, .. } if provider.is_pulsescribe_pro() => {
            PRO_LICENSE_INVALID
        }
        ProviderError::ApiStatus { status: 429, .. } if provider.is_pulsescribe_pro() => {
            PRO_QUOTA_EXHAUSTED
        }
        _ => return map_provider_error(err),
    };
    DaemonStatusError::new(DaemonErrorCode::Unknown, Some(pro_detail.to_owned()))
}

pub(super) fn map_provider_error(err: &ProviderError) -> DaemonStatusError {
    let summary = safe_provider_error_summary(err);
    match err {
        ProviderError::MissingConfig(_) => {
            DaemonStatusError::new(DaemonErrorCode::MissingApiKey, Some(summary))
        }
        ProviderError::InvalidInput(_) => {
            DaemonStatusError::new(DaemonErrorCode::InvalidProvider, Some(summary))
        }
        ProviderError::ApiStatus { status, .. } if matches!(*status, 401 | 403) => {
            DaemonStatusError::new(DaemonErrorCode::MissingApiKey, Some(summary))
        }
        ProviderError::Http(http_err) if http_err.is_timeout() => {
            DaemonStatusError::new(DaemonErrorCode::Timeout, Some(summary))
        }
        ProviderError::WebSocket { detail, .. } => {
            let code = match classify_ws_error(detail) {
                WsErrorKind::Auth => DaemonErrorCode::MissingApiKey,
                WsErrorKind::Timeout => DaemonErrorCode::Timeout,
                WsErrorKind::Connection => DaemonErrorCode::Connection,
            };
            DaemonStatusError::new(code, Some(summary))
        }
        ProviderError::Http(_)
        | ProviderError::ApiStatus { .. }
        | ProviderError::InvalidResponse { .. } => {
            DaemonStatusError::new(DaemonErrorCode::Connection, Some(summary))
        }
        ProviderError::Io(_) => DaemonStatusError::new(DaemonErrorCode::Unknown, Some(summary)),
    }
}

pub(super) fn map_audio_error(err: &AudioError) -> DaemonStatusError {
    let msg = err.to_string();
    match err {
        AudioError::DeviceNotFound(_) => {
            DaemonStatusError::new(DaemonErrorCode::MicrophoneUnavailable, Some(msg))
        }
        AudioError::Capture(detail) if is_permission_related_message(detail) => {
            DaemonStatusError::new(DaemonErrorCode::MicrophonePermission, Some(msg))
        }
        AudioError::Capture(_) => {
            DaemonStatusError::new(DaemonErrorCode::MicrophoneUnavailable, Some(msg))
        }
        _ => DaemonStatusError::new(DaemonErrorCode::Unknown, Some(msg)),
    }
}
