//! Core orchestration for the `pulsescribe` CLI (`crates/cli`).
//!
//! Wires `pulsescribe-core` (`.env`, vocabulary, prompts), `pulsescribe-audio` (`--record`),
//! `pulsescribe-providers` (cloud transcription + LLM refinement), and `arboard` (`--copy`).

mod args;
mod clipboard;
mod record;

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Instant;

use pulsescribe_audio::{
    decode_file_to_mono_16k, write_wav_i16, AudioError, TARGET_CHANNELS, TARGET_SAMPLE_RATE,
};
use pulsescribe_core::apply_vocabulary_corrections;
use pulsescribe_core::paths::AppPaths;
use pulsescribe_core::prompts::{PromptsConfig, PromptsStore};
use pulsescribe_core::recordings;
use pulsescribe_core::vocabulary::VocabularyStore;
use pulsescribe_local_asr::{LocalAsrError, LocalAsrManager, LocalAsrRequest};
use pulsescribe_providers::{
    build_http_client, maybe_refine, CloudProvider, LlmRefineProvider, ProviderError,
    RefineProviderKind, RefineRequest, ResponseFormat, TranscriptionRequest,
};
use thiserror::Error;

pub use crate::args::{resolve_cli_options, CliArgs};
pub use crate::clipboard::maybe_run_clipboard_daemon;

use crate::args::{
    validate_audio_source, AudioSource, CliContext, ResolvedCliOptions, TranscriptionMode,
};
use crate::record::{record_interactive_wav, TempRecordingGuard};

/// Errors surfaced by the CLI orchestration layer.
#[derive(Debug, Error)]
pub enum CliError {
    #[error("{0}")]
    InvalidArguments(String),

    #[error("Datei nicht gefunden: {0}")]
    FileNotFound(PathBuf),

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error(transparent)]
    Audio(#[from] AudioError),

    #[error(transparent)]
    Provider(#[from] ProviderError),

    #[error(transparent)]
    LocalAsr(#[from] LocalAsrError),

    #[error("Abgebrochen")]
    Interrupted,
}

impl CliError {
    /// Exit status code (2 for CLI argument errors, 130 for Ctrl+C, 1 for runtime failures).
    pub const fn exit_code(&self) -> i32 {
        match self {
            Self::InvalidArguments(_) => 2,
            Self::Interrupted => 130,
            Self::FileNotFound(_)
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
    let source = validate_audio_source(args)?;
    let resolved = resolve_cli_options(args, env_map)?;

    tracing::debug!(
        mode = resolved.mode.as_str(),
        model = resolved.model.as_deref().unwrap_or("<default>"),
        record = args.record,
        refine = resolved.refine,
        "resolved CLI options"
    );

    if source == AudioSource::Record {
        if let Some(paths) = AppPaths::default_user() {
            recordings::delete_expired_recordings(&paths.kept_recordings_dir());
        }
        check_transcription_backend(&resolved, args.response_format)?;
    }

    let (audio_path, temp_guard) = resolve_audio_source(source).await?;
    // Dropping the pipeline on Ctrl+C removes temporary audio (recordings and converted files),
    // which the default signal handler would leave behind. Without any, it stays in place.
    let has_temp_audio = temp_guard.is_some() || resolved.mode != TranscriptionMode::Local;
    let transcript = tokio::select! {
        res = transcribe_and_maybe_refine(audio_path, temp_guard, args, resolved, stderr) => res?,
        Ok(()) = tokio::signal::ctrl_c(), if has_temp_audio => return Err(CliError::Interrupted),
    };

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

/// Report missing keys, models, or unsupported formats before the user starts speaking.
fn check_transcription_backend(
    resolved: &ResolvedCliOptions,
    response_format: ResponseFormat,
) -> Result<(), CliError> {
    if resolved.mode == TranscriptionMode::Local {
        local_asr_manager()?.check_available(resolved.model.as_deref())?;
    } else {
        CloudProvider::from_mode_env(resolved.mode.as_str(), build_http_client()?)?
            .check_response_format(resolved.model.as_deref(), response_format)?;
    }
    Ok(())
}

fn local_asr_manager() -> Result<LocalAsrManager, CliError> {
    let paths = AppPaths::default_user().ok_or_else(|| {
        CliError::Io(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "Home-Verzeichnis konnte nicht ermittelt werden",
        ))
    })?;
    Ok(LocalAsrManager::from_config_dir(paths.config_dir()))
}

async fn run_blocking<F, T>(f: F) -> Result<T, CliError>
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|err| CliError::Io(std::io::Error::other(err.to_string())))
}

async fn resolve_audio_source(
    source: AudioSource,
) -> Result<(PathBuf, Option<TempRecordingGuard>), CliError> {
    match source {
        AudioSource::Record => {
            let guard = run_blocking(record_interactive_wav).await??;
            let path = guard.path().to_path_buf();
            Ok((path, Some(guard)))
        }
        AudioSource::File(path) => {
            if !path.is_file() {
                return Err(CliError::FileNotFound(path));
            }
            Ok((path, None))
        }
    }
}

async fn transcribe_and_maybe_refine(
    audio_path: PathBuf,
    temp_guard: Option<TempRecordingGuard>,
    args: &CliArgs,
    resolved: ResolvedCliOptions,
    stderr: &mut dyn Write,
) -> Result<String, CliError> {
    if resolved.mode != TranscriptionMode::Openai && args.response_format != ResponseFormat::Text {
        let _ = writeln!(
            stderr,
            "Hinweis: --format wird im {}-Modus ignoriert",
            resolved.mode.as_str()
        );
    }

    let keywords = VocabularyStore::default_user()
        .map(|store| store.load_keywords())
        .unwrap_or_default();

    let (result, existing_http_client) = if resolved.mode == TranscriptionMode::Local {
        let result = transcribe_locally(audio_path, &resolved, keywords.clone()).await;
        (result, None)
    } else {
        let http_client = build_http_client()?;
        let provider = CloudProvider::from_mode_env(resolved.mode.as_str(), http_client.clone())?;
        let result = transcribe_in_cloud(
            provider,
            audio_path,
            &resolved,
            args.response_format,
            keywords.clone(),
        )
        .await;
        (result, Some(http_client))
    };
    // Drop a temporary recording immediately after transcription.
    match temp_guard {
        Some(recording) if result.is_err() => keep_recording(recording, stderr),
        _ => drop(temp_guard),
    }
    let transcript = result?;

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
        resolved.refine_provider.map(RefineProviderKind::as_str),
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
    if let Some(model) = resolved.refine_model {
        refine_req = refine_req.with_model(model);
    }

    Ok(maybe_refine(refine_provider.as_ref(), &refine_req, &prompts, true).await)
}

async fn transcribe_locally(
    audio_path: PathBuf,
    resolved: &ResolvedCliOptions,
    keywords: Vec<String>,
) -> Result<String, CliError> {
    /// Ends the transcription when Ctrl+C drops the pipeline.
    struct CancelOnDrop(Arc<AtomicBool>);

    impl Drop for CancelOnDrop {
        fn drop(&mut self) {
            self.0.store(true, Ordering::Release);
        }
    }

    let samples_16k = run_blocking(move || decode_file_to_mono_16k(&audio_path)).await??;
    let manager = local_asr_manager()?;
    let model = resolved.model.clone();
    let request = LocalAsrRequest::new(samples_16k)
        .with_language(resolved.language.clone())
        .with_keywords(keywords);

    let _cancel = CancelOnDrop(Arc::clone(&request.cancel_flag));
    Ok(run_blocking(move || manager.transcribe(model.as_deref(), &request)).await??)
}

async fn transcribe_in_cloud(
    provider: CloudProvider,
    audio_path: PathBuf,
    resolved: &ResolvedCliOptions,
    response_format: ResponseFormat,
    keywords: Vec<String>,
) -> Result<String, CliError> {
    let ext = audio_path.extension().and_then(|e| e.to_str());
    // The guard removes the converted file after the upload.
    let (upload_path, _transcoded_guard) = if provider.accepts_extension_directly(ext) {
        (audio_path, None)
    } else {
        tracing::debug!(
            provider = provider.name(),
            ext = ext.unwrap_or("<none>"),
            "transcoding audio locally to 16 kHz mono WAV before cloud upload"
        );
        let guard = run_blocking(move || transcode_to_private_wav(&audio_path)).await??;
        let path = guard.path().to_path_buf();
        (path, Some(guard))
    };

    let mut request = TranscriptionRequest::new(upload_path)
        .with_response_format(response_format)
        .with_keywords(keywords);
    if let Some(model) = &resolved.model {
        request = request.with_model(model.clone());
    }
    if let Some(language) = &resolved.language {
        request = request.with_language(language.clone());
    }
    Ok(provider.transcribe(&request).await?)
}

/// Keep a `--record` recording whose transcription failed for 7 days, so nothing has to be said
/// twice.
fn keep_recording(recording: TempRecordingGuard, stderr: &mut dyn Write) {
    let kept = AppPaths::default_user()
        .ok_or_else(|| std::io::Error::other("home directory not found"))
        .and_then(|paths| {
            recordings::keep_recording(recording.path(), &paths.kept_recordings_dir())
        });
    let _ = match kept {
        Ok(path) => writeln!(
            stderr,
            "Die Aufnahme bleibt 7 Tage erhalten: {}",
            path.display()
        ),
        Err(err) => writeln!(
            stderr,
            "Die Aufnahme ließ sich nicht verschieben ({err}) und liegt noch hier: {}",
            recording.into_path().display()
        ),
    };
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
const fn should_skip_refine_for_format(
    mode: TranscriptionMode,
    response_format: ResponseFormat,
) -> bool {
    matches!(mode, TranscriptionMode::Openai) && !matches!(response_format, ResponseFormat::Text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    /// The only test in this binary that changes or depends on the process environment.
    #[tokio::test]
    async fn a_recording_is_kept_only_if_its_transcription_fails() {
        let home = tempfile::tempdir().unwrap();
        for key in ["HOME", "USERPROFILE"] {
            std::env::set_var(key, home.path());
        }
        let kept_dir = AppPaths::default_user().unwrap().kept_recordings_dir();
        let kept = || -> Vec<PathBuf> {
            std::fs::read_dir(&kept_dir)
                .map(|entries| entries.map(|entry| entry.unwrap().path()).collect())
                .unwrap_or_default()
        };
        let transcribe = |mode: &'static str, is_recording: bool| async move {
            let args = CliArgs::parse_from([
                "pulsescribe",
                "--record",
                "--mode",
                mode,
                "--model",
                "no-such-model",
            ]);
            let resolved = resolve_cli_options(&args, &BTreeMap::new()).unwrap();
            let recording = TempRecordingGuard::create_private().unwrap();
            write_wav_i16(recording.path(), &vec![0.1; 1_600], 16_000, 1).unwrap();
            let path = recording.path().to_path_buf();
            let (guard, _file) = if is_recording {
                (Some(recording), None)
            } else {
                (None, Some(recording))
            };
            let mut stderr = Vec::new();
            let result =
                transcribe_and_maybe_refine(path, guard, &args, resolved, &mut stderr).await;
            (result, String::from_utf8(stderr).unwrap())
        };

        // Nothing listens on the port that the closed listener had.
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        std::env::set_var(
            "OPENAI_COMPATIBLE_BASE_URL",
            format!("http://127.0.0.1:{port}/v1"),
        );
        for mode in ["openai_compatible", "local"] {
            let (result, _) = transcribe(mode, false).await;
            assert!(result.is_err());
            assert!(
                kept().is_empty(),
                "{mode}: audio files of the user stay put"
            );

            let (result, stderr) = transcribe(mode, true).await;
            assert!(result.is_err());
            let files = kept();
            assert_eq!(files.len(), 1, "{mode}");
            assert!(stderr.contains(&files[0].display().to_string()), "{stderr}");
            assert_eq!(decode_file_to_mono_16k(&files[0]).unwrap().len(), 1_600);
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let mode = std::fs::metadata(&files[0]).unwrap().permissions().mode();
                assert_eq!(mode & 0o777, 0o600, "{mode:o}");
            }
            std::fs::remove_file(&files[0]).unwrap();
        }

        // Not even the folder for kept recordings is usable: the temporary file stays.
        std::fs::remove_dir(&kept_dir).unwrap();
        std::fs::write(&kept_dir, "not a directory").unwrap();
        let (_, stderr) = transcribe("local", true).await;
        let (_, path) = stderr.trim_end().rsplit_once("hier: ").expect(&stderr);
        assert_eq!(
            decode_file_to_mono_16k(Path::new(path)).unwrap().len(),
            1_600
        );
        std::fs::remove_dir_all(Path::new(path).parent().unwrap()).unwrap();
        std::fs::remove_file(&kept_dir).unwrap();

        let (base_url, _request) = pulsescribe_providers::test_support::spawn_http_mock(
            pulsescribe_providers::test_support::MockHttpResponse::ok_json(r#"{"text":"Hallo"}"#),
        )
        .await;
        std::env::set_var("OPENAI_COMPATIBLE_BASE_URL", base_url);
        let (result, _) = transcribe("openai_compatible", true).await;
        assert_eq!(result.unwrap(), "Hallo");
        assert!(kept().is_empty());
    }
}
