//! Core orchestration for the `pulsescribe` CLI (`crates/cli`).
//!
//! Wires `pulsescribe-core` (`.env`, vocabulary, prompts), `pulsescribe-audio` (`--record`),
//! `pulsescribe-providers` (cloud transcription + LLM refinement), and `arboard` (`--copy`).

pub mod args;
pub mod clipboard;
pub mod record;

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Instant;

use pulsescribe_audio::{
    decode_file_to_mono_16k, write_wav_i16, AudioError, TARGET_CHANNELS, TARGET_SAMPLE_RATE,
};
use pulsescribe_core::apply_vocabulary_corrections;
use pulsescribe_core::paths::AppPaths;
use pulsescribe_core::prompts::{PromptsConfig, PromptsStore};
use pulsescribe_core::vocabulary::VocabularyStore;
use pulsescribe_local_asr::{LocalAsrError, LocalAsrManager, LocalAsrRequest};
use pulsescribe_providers::{
    build_http_client, maybe_refine, CloudProvider, LlmRefineProvider, ProviderError,
    RefineRequest, TranscriptionRequest,
};
use thiserror::Error;

use crate::args::{
    resolve_cli_options, validate_audio_source, CliArgs, CliContext, CliRefineProvider,
    CliResponseFormat, ResolvedCliOptions, TranscriptionMode,
};
use crate::record::{record_interactive_wav, TempRecordingGuard};

/// Errors surfaced by the CLI orchestration layer.
#[derive(Debug, Error)]
pub enum CliError {
    #[error("{0}")]
    InvalidArguments(String),

    #[error("Datei nicht gefunden: {0}")]
    FileNotFound(PathBuf),

    #[error("{0}")]
    UnsupportedMode(String),

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error(transparent)]
    Audio(#[from] AudioError),

    #[error(transparent)]
    Provider(#[from] ProviderError),

    #[error(transparent)]
    LocalAsr(#[from] LocalAsrError),
}

impl CliError {
    /// Exit status code matching `transcribe.py` conventions (2 for CLI arg errors, 1 for runtime).
    pub const fn exit_code(&self) -> i32 {
        match self {
            Self::InvalidArguments(_) => 2,
            Self::FileNotFound(_)
            | Self::UnsupportedMode(_)
            | Self::Io(_)
            | Self::Audio(_)
            | Self::Provider(_)
            | Self::LocalAsr(_) => 1,
        }
    }
}

/// Execute the complete CLI transcription + optional refinement + optional clipboard pipeline.
///
/// Writes only the final transcript to `stdout`; warnings and status updates go to `stderr`.
pub async fn run_cli(
    args: &CliArgs,
    env_map: &BTreeMap<String, String>,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> Result<String, CliError> {
    let started = Instant::now();
    validate_audio_source(args)?;
    let resolved = resolve_cli_options(args, env_map)?;

    tracing::debug!(
        mode = resolved.mode.as_str(),
        model = resolved.model.as_deref().unwrap_or("<default>"),
        record = args.record,
        refine = resolved.refine,
        "resolved CLI options"
    );

    let (audio_path, _temp_guard) = resolve_audio_source(args).await?;
    let transcript =
        transcribe_and_maybe_refine(audio_path, _temp_guard, args, &resolved, stderr).await?;

    writeln!(stdout, "{transcript}")?;
    stdout.flush()?;

    if args.copy {
        match clipboard::copy_to_clipboard(&transcript) {
            Ok(()) => {
                let _ = writeln!(stderr, "In Zwischenablage kopiert!");
            }
            Err(err) => {
                tracing::warn!(error = %err, "clipboard copy unavailable");
                let _ = writeln!(stderr, "Hinweis: Zwischenablage nicht verfügbar ({err})");
            }
        }
    }

    tracing::info!(
        elapsed_ms = started.elapsed().as_millis(),
        chars = transcript.chars().count(),
        "CLI pipeline completed"
    );
    Ok(transcript)
}

async fn resolve_audio_source(
    args: &CliArgs,
) -> Result<(PathBuf, Option<TempRecordingGuard>), CliError> {
    if args.record {
        let guard = tokio::task::spawn_blocking(record_interactive_wav)
            .await
            .map_err(|err| CliError::Io(std::io::Error::other(err.to_string())))??;
        let path = guard.path().to_path_buf();
        return Ok((path, Some(guard)));
    }

    let path = args.audio.clone().ok_or_else(|| {
        CliError::InvalidArguments("Entweder Audiodatei oder --record verwenden".to_string())
    })?;
    if !path.is_file() {
        return Err(CliError::FileNotFound(path));
    }
    Ok((path, None))
}

async fn transcribe_and_maybe_refine(
    audio_path: PathBuf,
    temp_guard: Option<TempRecordingGuard>,
    args: &CliArgs,
    resolved: &ResolvedCliOptions,
    stderr: &mut dyn Write,
) -> Result<String, CliError> {
    if resolved.mode != TranscriptionMode::Openai && args.response_format != CliResponseFormat::Text
    {
        let _ = writeln!(
            stderr,
            "Hinweis: --format wird im {}-Modus ignoriert",
            resolved.mode.as_str()
        );
    }

    let keywords = VocabularyStore::default_user()
        .map(|store| store.load_keywords())
        .unwrap_or_default();

    let (transcript, existing_http_client) = if resolved.mode == TranscriptionMode::Local {
        let decode_result =
            tokio::task::spawn_blocking(move || decode_file_to_mono_16k(&audio_path))
                .await
                .map_err(|err| CliError::Io(std::io::Error::other(err.to_string())))?;
        // Drop temporary recording immediately after decoding into memory.
        drop(temp_guard);
        let samples_16k = decode_result?;

        let paths = AppPaths::default_user().ok_or_else(|| {
            CliError::Io(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "Home-Verzeichnis konnte nicht ermittelt werden",
            ))
        })?;
        let manager = LocalAsrManager::from_config_dir(paths.config_dir());
        let model = resolved.model.clone();
        let request = LocalAsrRequest::new(samples_16k)
            .with_language(resolved.language.clone())
            .with_keywords(keywords.clone());

        let local_text =
            tokio::task::spawn_blocking(move || manager.transcribe(model.as_deref(), &request))
                .await
                .map_err(|err| CliError::Io(std::io::Error::other(err.to_string())))??;
        (local_text, None)
    } else {
        let http_client = build_http_client()?;
        let provider = CloudProvider::from_mode_env(resolved.mode.as_str(), http_client.clone())?;

        let ext = audio_path.extension().and_then(|e| e.to_str());
        let (upload_path, transcoded_guard) = if provider.accepts_extension_directly(ext) {
            (audio_path, None)
        } else {
            tracing::debug!(
                provider = provider.name(),
                ext = ext.unwrap_or("<none>"),
                "transcoding audio locally to 16 kHz mono WAV before cloud upload"
            );
            let decode_path = audio_path;
            let guard = tokio::task::spawn_blocking(move || transcode_to_private_wav(&decode_path))
                .await
                .map_err(|err| CliError::Io(std::io::Error::other(err.to_string())))??;
            let path = guard.path().to_path_buf();
            (path, Some(guard))
        };

        let mut request = TranscriptionRequest::new(upload_path)
            .with_response_format(args.response_format.into_provider_format())
            .with_keywords(keywords.clone());
        if let Some(model) = &resolved.model {
            request = request.with_model(model.clone());
        }
        if let Some(language) = &resolved.language {
            request = request.with_language(language.clone());
        }

        let transcription_result = provider.transcribe(&request).await;
        // Drop temporary files immediately after transcription, preserving the primary error.
        drop(transcoded_guard);
        drop(temp_guard);
        (transcription_result?, Some(http_client))
    };

    if should_skip_refine_for_format(resolved.mode, args.response_format) {
        if resolved.refine {
            let _ = writeln!(
                stderr,
                "Hinweis: LLM-Nachbearbeitung wird für --format {} übersprungen",
                args.response_format.as_str()
            );
        }
        return Ok(transcript);
    }

    let transcript = apply_vocabulary_corrections(&transcript, &keywords);

    if !resolved.refine || transcript.trim().is_empty() {
        return Ok(transcript);
    }

    let http_client = match existing_http_client {
        Some(client) => client,
        None => build_http_client()?,
    };

    let prompts = PromptsStore::default_user()
        .map(|store| store.load())
        .unwrap_or_else(PromptsConfig::defaults);

    let refine_provider = match LlmRefineProvider::from_env(
        http_client,
        resolved.refine_provider.map(CliRefineProvider::as_str),
        resolved.refine_model.as_deref(),
    ) {
        Ok(provider) => Some(provider),
        Err(err) => {
            tracing::warn!(error = %err, "LLM-Nachbearbeitung übersprungen");
            let _ = writeln!(stderr, "Hinweis: LLM-Nachbearbeitung übersprungen: {err}");
            None
        }
    };

    let mut refine_req = RefineRequest::new(transcript);
    if let Some(context) = args.context.map(CliContext::as_str) {
        refine_req = refine_req.with_context(context);
    }
    if let Some(model) = &resolved.refine_model {
        refine_req = refine_req.with_model(model.clone());
    }

    Ok(maybe_refine(refine_provider.as_ref(), &refine_req, &prompts, true).await)
}

/// Decode any supported audio container into a 16 kHz mono PCM16 WAV inside an owner-only
/// temporary directory so cloud providers without native container support can transcribe it.
fn transcode_to_private_wav(source_path: &Path) -> Result<TempRecordingGuard, CliError> {
    let samples_16k = decode_file_to_mono_16k(source_path)?;
    let guard = TempRecordingGuard::create_private()?;
    write_wav_i16(
        guard.path(),
        &samples_16k,
        TARGET_SAMPLE_RATE,
        TARGET_CHANNELS,
    )?;
    Ok(guard)
}

/// Only OpenAI produces structured output (`json`, `srt`, `vtt`); all other providers ignore
/// `--format` and return plain text, so refinement stays active for them.
pub const fn should_skip_refine_for_format(
    mode: TranscriptionMode,
    response_format: CliResponseFormat,
) -> bool {
    matches!(mode, TranscriptionMode::Openai) && !matches!(response_format, CliResponseFormat::Text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refine_skips_only_when_effective_provider_output_is_structured() {
        assert!(should_skip_refine_for_format(
            TranscriptionMode::Openai,
            CliResponseFormat::Json
        ));
        assert!(should_skip_refine_for_format(
            TranscriptionMode::Openai,
            CliResponseFormat::Srt
        ));
        assert!(!should_skip_refine_for_format(
            TranscriptionMode::Openai,
            CliResponseFormat::Text
        ));
        assert!(!should_skip_refine_for_format(
            TranscriptionMode::OpenaiCompatible,
            CliResponseFormat::Json
        ));
        assert!(!should_skip_refine_for_format(
            TranscriptionMode::Deepgram,
            CliResponseFormat::Srt
        ));
        assert!(!should_skip_refine_for_format(
            TranscriptionMode::Groq,
            CliResponseFormat::Vtt
        ));
    }

    #[test]
    fn transcode_to_private_wav_resamples_stereo_24khz_and_cleans_up_on_drop() {
        let tmp_dir = std::env::temp_dir().join(format!(
            "pulsescribe_cli_unit_transcode_{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&tmp_dir).unwrap();
        let src_path = tmp_dir.join("stereo_24k.wav");
        // 0.1 s stereo 24 kHz WAV (4800 interleaved samples) -> should become ~1600 mono 16 kHz samples.
        let stereo: Vec<f32> = (0..2400).flat_map(|_| [0.25_f32, 0.75_f32]).collect();
        write_wav_i16(&src_path, &stereo, 24_000, 2).unwrap();

        let temp_wav_path;
        let temp_wav_dir;
        {
            let guard = transcode_to_private_wav(&src_path).unwrap();
            temp_wav_path = guard.path().to_path_buf();
            temp_wav_dir = temp_wav_path.parent().unwrap().to_path_buf();
            let decoded = pulsescribe_audio::decode_file(&temp_wav_path).unwrap();
            assert_eq!(decoded.sample_rate(), TARGET_SAMPLE_RATE);
            assert_eq!(decoded.channels(), TARGET_CHANNELS);
            assert!(
                decoded.samples().len() >= 1_400 && decoded.samples().len() <= 1_800,
                "unexpected 16 kHz sample count: {}",
                decoded.samples().len()
            );
        }
        assert!(!temp_wav_path.exists());
        assert!(!temp_wav_dir.exists());

        // Corrupt input fails with CliError::Audio.
        let bad_path = tmp_dir.join("bad.m4a");
        std::fs::write(&bad_path, b"not-an-audio-file").unwrap();
        assert!(matches!(
            transcode_to_private_wav(&bad_path),
            Err(CliError::Audio(_))
        ));

        let _ = std::fs::remove_dir_all(&tmp_dir);
    }
}
