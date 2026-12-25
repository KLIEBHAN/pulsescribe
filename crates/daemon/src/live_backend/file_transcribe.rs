use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Instant;

use pulsescribe_audio::{
    decode_file_to_mono_16k_cancellable, AudioError, MAX_DECODED_AUDIO_SAMPLES_16K,
};
use pulsescribe_core::env::keys as env_keys;
use pulsescribe_core::{apply_vocabulary_corrections, DaemonErrorCode, DaemonStatusError};
use pulsescribe_local_asr::{resolve_model_spec, LocalAsrError, DEFAULT_LOCAL_MODEL_ID};
use pulsescribe_providers::{
    TranscriptionRequest, DEFAULT_DEEPGRAM_MODEL, DEFAULT_GROQ_MODEL,
    DEFAULT_OPENAI_COMPATIBLE_MODEL, DEFAULT_OPENAI_MODEL,
};
use serde::Serialize;
use thiserror::Error;
use tokio::sync::{mpsc, watch};

use crate::config::{DaemonConfig, DaemonMode};

use super::audio_io::write_private_temp_wav;
use super::batch::{prepare_batch_backend, BatchBackend};
use super::local::{map_local_asr_error, LocalTranscriptionRequest};
use super::local_preload::format_model_download_status;
use super::refine::{map_audio_error, map_transcription_error, refine_transcript};
use super::session::{is_cancelled, spawn_tracked_blocking, wait_either_cancelled};
use super::LiveDictationBackend;

/// Progress stage emitted while transcribing a standalone audio file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "stage", rename_all = "snake_case")]
pub enum FileTranscriptionProgress {
    Decoding,
    DownloadingModel {
        model_id: String,
        detail: String,
        percent: Option<u8>,
    },
    Transcribing,
    Refining,
}

/// Completed transcription result returned by [`LiveDictationBackend::transcribe_audio_file`].
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FileTranscriptionResult {
    pub text: String,
    pub provider: String,
    pub model: String,
    pub language: Option<String>,
    pub refined: bool,
    pub elapsed_secs: f64,
}

/// Errors returned by [`LiveDictationBackend::transcribe_audio_file`].
#[derive(Debug, Error)]
pub enum FileTranscriptionError {
    #[error("file transcription cancelled")]
    Cancelled,
    #[error("{}", .0.detail.as_deref().unwrap_or(.0.code.as_str()))]
    Failed(DaemonStatusError),
}

/// Resolve the effective transcription model name for `config`'s currently active provider.
pub fn effective_model_name(config: &DaemonConfig) -> String {
    let configured = config
        .model
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    match config.mode {
        DaemonMode::Local => {
            if let Some(spec) = resolve_model_spec(configured) {
                spec.id.to_owned()
            } else {
                configured.unwrap_or(DEFAULT_LOCAL_MODEL_ID).to_owned()
            }
        }
        DaemonMode::Deepgram => configured.unwrap_or(DEFAULT_DEEPGRAM_MODEL).to_owned(),
        DaemonMode::OpenAi => configured.unwrap_or(DEFAULT_OPENAI_MODEL).to_owned(),
        DaemonMode::Groq => configured.unwrap_or(DEFAULT_GROQ_MODEL).to_owned(),
        DaemonMode::OpenAiCompatible => configured
            .or_else(|| {
                config
                    .provider_env
                    .get(env_keys::OPENAI_COMPATIBLE_MODEL)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            })
            .unwrap_or(DEFAULT_OPENAI_COMPATIBLE_MODEL)
            .to_owned(),
    }
}

impl LiveDictationBackend {
    /// Transcribe a standalone audio file on disk using the active provider/model from `config`.
    ///
    /// Supports local offline ASR (decoding to 16 kHz mono PCM and auto-downloading the curated
    /// model if missing) as well as all cloud REST providers (automatically transcoding formats
    /// like `.opus`, `.caf`, `.aiff`, or `.ogg` to 16 kHz mono WAV when the provider does not
    /// accept the original container directly). Applies custom vocabulary corrections and optional
    /// LLM refinement without biasing against the frontmost application.
    pub async fn transcribe_audio_file<F>(
        &self,
        audio_path: &Path,
        config: &DaemonConfig,
        mut cancelled_rx: watch::Receiver<bool>,
        mut on_progress: F,
    ) -> Result<FileTranscriptionResult, FileTranscriptionError>
    where
        F: FnMut(FileTranscriptionProgress) + Send + 'static,
    {
        let started = Instant::now();
        let mut shutdown_rx = self.inner.shutdown_tx.subscribe();
        let check_cancelled = |c: &watch::Receiver<bool>, s: &watch::Receiver<bool>| {
            is_cancelled(c) || is_cancelled(s)
        };

        if check_cancelled(&cancelled_rx, &shutdown_rx) {
            return Err(FileTranscriptionError::Cancelled);
        }

        if let Some(bad_mode) = &config.invalid_mode {
            return Err(FileTranscriptionError::Failed(DaemonStatusError::new(
                DaemonErrorCode::InvalidProvider,
                Some(format!("Unbekannter Transkriptionsmodus: '{bad_mode}'")),
            )));
        }

        let meta = tokio::fs::metadata(audio_path).await.map_err(|err| {
            FileTranscriptionError::Failed(DaemonStatusError::new(
                DaemonErrorCode::Unknown,
                Some(format!(
                    "Audiodatei konnte nicht gelesen werden ({}): {err}",
                    audio_path.display()
                )),
            ))
        })?;
        if !meta.is_file() {
            return Err(FileTranscriptionError::Failed(DaemonStatusError::new(
                DaemonErrorCode::Unknown,
                Some(format!(
                    "Pfad ist keine reguläre Datei: {}",
                    audio_path.display()
                )),
            )));
        }

        let backend =
            prepare_batch_backend(&self.inner, config).map_err(FileTranscriptionError::Failed)?;

        let vocab_store = Arc::clone(&self.inner.vocabulary_store);
        let keywords = tokio::task::spawn_blocking(move || vocab_store.load_keywords())
            .await
            .unwrap_or_default();

        if check_cancelled(&cancelled_rx, &shutdown_rx) {
            return Err(FileTranscriptionError::Cancelled);
        }

        let raw_transcript = match backend {
            BatchBackend::Local(local) => {
                on_progress(FileTranscriptionProgress::Decoding);
                let decode_cancel = Arc::new(AtomicBool::new(false));
                let decode_cancel_worker = Arc::clone(&decode_cancel);
                let decode_path = audio_path.to_path_buf();
                let mut decode_rx = spawn_tracked_blocking(&self.inner, move || {
                    decode_file_to_mono_16k_cancellable(
                        &decode_path,
                        &decode_cancel_worker,
                        MAX_DECODED_AUDIO_SAMPLES_16K,
                    )
                })?;
                let decoded = tokio::select! {
                    biased;
                    _ = wait_either_cancelled(&mut cancelled_rx, &mut shutdown_rx) => {
                        decode_cancel.store(true, Ordering::Release);
                        return Err(FileTranscriptionError::Cancelled);
                    }
                    res = &mut decode_rx => res,
                };
                let samples_16k = match decoded {
                    Ok(Ok(samples)) => samples,
                    Ok(Err(AudioError::Cancelled)) => {
                        return Err(FileTranscriptionError::Cancelled);
                    }
                    Ok(Err(err)) => {
                        return Err(FileTranscriptionError::Failed(map_audio_error(&err)));
                    }
                    Err(_) => {
                        return Err(FileTranscriptionError::Failed(DaemonStatusError::new(
                            DaemonErrorCode::Unknown,
                            Some("audio decode task terminated unexpectedly".to_owned()),
                        )));
                    }
                };

                let cancel_flag = Arc::new(AtomicBool::new(false));
                if let Some((cache, downloader)) = local.auto_downloader() {
                    let local_probe = Arc::clone(&local);
                    let model_probe = config.model.clone();
                    let missing = tokio::task::spawn_blocking(move || {
                        local_probe.missing_download_spec(model_probe.as_deref())
                    })
                    .await
                    .map_err(|err| {
                        FileTranscriptionError::Failed(DaemonStatusError::new(
                            DaemonErrorCode::Unknown,
                            Some(format!("local model cache probe panicked: {err}")),
                        ))
                    })?
                    .map_err(FileTranscriptionError::Failed)?;

                    if let Some(spec) = missing {
                        let initial_detail = format!("Downloading {}", spec.id);
                        on_progress(FileTranscriptionProgress::DownloadingModel {
                            model_id: spec.id.to_owned(),
                            detail: initial_detail,
                            percent: Some(0),
                        });
                        let dl_cancel = Arc::clone(&cancel_flag);
                        let (dl_tx, mut dl_rx) =
                            mpsc::unbounded_channel::<FileTranscriptionProgress>();
                        let dl_fut = downloader.ensure_downloaded_observing(
                            &cache,
                            spec,
                            &dl_cancel,
                            || {},
                            move |progress, _from_peer| {
                                let detail = format_model_download_status(spec.id, &progress);
                                let percent = progress.total_bytes.filter(|&t| t > 0).map(|t| {
                                    ((progress.bytes_downloaded.saturating_mul(100)) / t).min(100)
                                        as u8
                                });
                                let _ = dl_tx.send(FileTranscriptionProgress::DownloadingModel {
                                    model_id: spec.id.to_owned(),
                                    detail,
                                    percent,
                                });
                            },
                        );
                        tokio::pin!(dl_fut);
                        let dl_res = loop {
                            tokio::select! {
                                biased;
                                _ = wait_either_cancelled(&mut cancelled_rx, &mut shutdown_rx) => {
                                    cancel_flag.store(true, Ordering::Release);
                                    let _ = dl_fut.await;
                                    return Err(FileTranscriptionError::Cancelled);
                                }
                                Some(update) = dl_rx.recv() => {
                                    on_progress(update);
                                }
                                res = &mut dl_fut => break res,
                            }
                        };
                        match dl_res {
                            Ok(_) => {}
                            Err(LocalAsrError::Cancelled) => {
                                return Err(FileTranscriptionError::Cancelled);
                            }
                            Err(err) => {
                                return Err(FileTranscriptionError::Failed(map_local_asr_error(
                                    &err,
                                )));
                            }
                        }
                    }
                }

                if check_cancelled(&cancelled_rx, &shutdown_rx) {
                    return Err(FileTranscriptionError::Cancelled);
                }

                on_progress(FileTranscriptionProgress::Transcribing);
                let request = LocalTranscriptionRequest {
                    samples_16k,
                    model: config.model.clone(),
                    language: config.language.clone(),
                    keywords: keywords.clone(),
                    cancel_flag: Arc::clone(&cancel_flag),
                };
                let mut local_rx =
                    spawn_tracked_blocking(&self.inner, move || local.transcribe(request))?;
                let res = tokio::select! {
                    biased;
                    _ = wait_either_cancelled(&mut cancelled_rx, &mut shutdown_rx) => {
                        cancel_flag.store(true, Ordering::Release);
                        return Err(FileTranscriptionError::Cancelled);
                    }
                    res = &mut local_rx => res,
                };
                match res {
                    Ok(Ok(text)) => text,
                    Ok(Err(err)) => return Err(FileTranscriptionError::Failed(err)),
                    Err(_) => {
                        return Err(FileTranscriptionError::Failed(DaemonStatusError::new(
                            DaemonErrorCode::Unknown,
                            Some("local transcription task terminated unexpectedly".to_owned()),
                        )));
                    }
                }
            }
            BatchBackend::Cloud(provider) => {
                let ext = audio_path.extension().and_then(|e| e.to_str());
                let temp_wav = if pulsescribe_providers::cloud_mode_accepts_extension_directly(
                    config.mode.as_str(),
                    ext,
                ) {
                    None
                } else {
                    on_progress(FileTranscriptionProgress::Decoding);
                    let transcode_cancel = Arc::new(AtomicBool::new(false));
                    let transcode_cancel_worker = Arc::clone(&transcode_cancel);
                    let decode_path = audio_path.to_path_buf();
                    let mut transcode_rx = spawn_tracked_blocking(&self.inner, move || {
                        let samples_16k = decode_file_to_mono_16k_cancellable(
                            &decode_path,
                            &transcode_cancel_worker,
                            MAX_DECODED_AUDIO_SAMPLES_16K,
                        )?;
                        if transcode_cancel_worker.load(Ordering::Acquire) {
                            return Err(AudioError::Cancelled);
                        }
                        write_private_temp_wav(&samples_16k)
                    })?;
                    let res = tokio::select! {
                        biased;
                        _ = wait_either_cancelled(&mut cancelled_rx, &mut shutdown_rx) => {
                            transcode_cancel.store(true, Ordering::Release);
                            return Err(FileTranscriptionError::Cancelled);
                        }
                        res = &mut transcode_rx => res,
                    };
                    let guard = match res {
                        Ok(Ok(guard)) => guard,
                        Ok(Err(AudioError::Cancelled)) => {
                            return Err(FileTranscriptionError::Cancelled);
                        }
                        Ok(Err(err)) => {
                            return Err(FileTranscriptionError::Failed(map_audio_error(&err)));
                        }
                        Err(_) => {
                            return Err(FileTranscriptionError::Failed(DaemonStatusError::new(
                                DaemonErrorCode::Unknown,
                                Some("audio transcode task terminated unexpectedly".to_owned()),
                            )));
                        }
                    };
                    Some(guard)
                };

                if check_cancelled(&cancelled_rx, &shutdown_rx) {
                    if let Some(guard) = temp_wav {
                        guard.remove_async().await;
                    }
                    return Err(FileTranscriptionError::Cancelled);
                }

                on_progress(FileTranscriptionProgress::Transcribing);
                let upload_path = temp_wav
                    .as_ref()
                    .map(|g| g.path().to_path_buf())
                    .unwrap_or_else(|| audio_path.to_path_buf());
                let mut request =
                    TranscriptionRequest::new(upload_path).with_keywords(keywords.clone());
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
                        _ = wait_either_cancelled(&mut cancelled_rx, &mut shutdown_rx) => None,
                        res = &mut fut => Some(res),
                    }
                };
                if let Some(guard) = temp_wav {
                    guard.remove_async().await;
                }

                match transcribe_res {
                    None => return Err(FileTranscriptionError::Cancelled),
                    Some(Ok(text)) => text,
                    Some(Err(err)) => {
                        return Err(FileTranscriptionError::Failed(map_transcription_error(
                            &provider, &err,
                        )));
                    }
                }
            }
        };

        if check_cancelled(&cancelled_rx, &shutdown_rx) {
            return Err(FileTranscriptionError::Cancelled);
        }

        let corrected = apply_vocabulary_corrections(&raw_transcript, &keywords);
        let (final_text, refined) = if config.refine && !corrected.trim().is_empty() {
            on_progress(FileTranscriptionProgress::Refining);
            if check_cancelled(&cancelled_rx, &shutdown_rx) {
                return Err(FileTranscriptionError::Cancelled);
            }
            let mut refine_cancel_rx = cancelled_rx.clone();
            let refined_opt = tokio::select! {
                biased;
                _ = wait_either_cancelled(&mut cancelled_rx, &mut shutdown_rx) => None,
                res = refine_transcript(&self.inner, config, &corrected, None, &mut refine_cancel_rx) => res,
            };
            match refined_opt {
                Some(pair) => pair,
                None => return Err(FileTranscriptionError::Cancelled),
            }
        } else {
            (corrected, false)
        };

        if check_cancelled(&cancelled_rx, &shutdown_rx) {
            return Err(FileTranscriptionError::Cancelled);
        }

        Ok(FileTranscriptionResult {
            text: final_text,
            provider: config.mode.as_str().to_owned(),
            model: effective_model_name(config),
            language: config.language.clone(),
            refined,
            elapsed_secs: started.elapsed().as_secs_f64(),
        })
    }
}
