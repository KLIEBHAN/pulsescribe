//! CLI argument definitions and post-`.env` option resolution.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::str::FromStr;

use clap::builder::{PossibleValuesParser, TypedValueParser};
use clap::{Parser, ValueEnum};
use pulsescribe_core::env::keys::{
    OPENAI_COMPATIBLE_MODEL, PULSESCRIBE_LANGUAGE, PULSESCRIBE_LOCAL_MODEL, PULSESCRIBE_MODE,
    PULSESCRIBE_MODEL, PULSESCRIBE_REFINE, PULSESCRIBE_REFINE_MODEL, PULSESCRIBE_REFINE_PROVIDER,
};
use pulsescribe_core::env::parse_bool;
use pulsescribe_providers::{RefineProviderKind, ResponseFormat};

use crate::CliError;

const DEBUG_ENV_VAR: &str = "PULSESCRIBE_DEBUG";

const RESPONSE_FORMAT_VALUES: [&str; 4] = ["text", "json", "srt", "vtt"];
const REFINE_PROVIDER_VALUES: [&str; 5] = [
    "openai",
    "openrouter",
    "groq",
    "gemini",
    "openai_compatible",
];

/// Transcription backend mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum TranscriptionMode {
    Openai,
    Local,
    Deepgram,
    Groq,
    #[value(name = "openai_compatible")]
    OpenaiCompatible,
}

impl TranscriptionMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Openai => "openai",
            Self::Local => "local",
            Self::Deepgram => "deepgram",
            Self::Groq => "groq",
            Self::OpenaiCompatible => "openai_compatible",
        }
    }
}

impl FromStr for TranscriptionMode {
    type Err = ();

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "openai" => Ok(Self::Openai),
            "local" => Ok(Self::Local),
            "deepgram" => Ok(Self::Deepgram),
            "groq" => Ok(Self::Groq),
            "openai_compatible" => Ok(Self::OpenaiCompatible),
            _ => Err(()),
        }
    }
}

/// Context override for LLM refinement.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum CliContext {
    Email,
    Chat,
    Code,
    Default,
}

impl CliContext {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Email => "email",
            Self::Chat => "chat",
            Self::Code => "code",
            Self::Default => "default",
        }
    }
}

/// Audio transkribieren mit Whisper, Deepgram oder Groq.
///
/// Transkripte werden auf stdout ausgegeben, Status und Logs auf stderr.
#[derive(Debug, Clone, Parser)]
#[command(
    name = "pulsescribe",
    version,
    about = "Audio transkribieren mit Whisper, Deepgram oder Groq"
)]
pub struct CliArgs {
    /// Pfad zur Audiodatei
    pub audio: Option<PathBuf>,

    /// Vom Mikrofon aufnehmen
    #[arg(short = 'r', long)]
    pub record: bool,

    /// Ergebnis in Zwischenablage kopieren
    #[arg(short = 'c', long)]
    pub copy: bool,

    /// Transkriptions-Modus [env: PULSESCRIBE_MODE]
    #[arg(long, value_enum)]
    pub mode: Option<TranscriptionMode>,

    /// Modellname (CLI > ENV > Provider-Default) [env: PULSESCRIBE_MODEL]
    #[arg(long)]
    pub model: Option<String>,

    /// Sprachcode z.B. 'de', 'en' [env: PULSESCRIBE_LANGUAGE]
    #[arg(long)]
    pub language: Option<String>,

    /// Ausgabeformat (nur OpenAI)
    #[arg(
        long = "format",
        default_value = "text",
        value_parser = PossibleValuesParser::new(RESPONSE_FORMAT_VALUES)
            .try_map(|s| s.parse::<ResponseFormat>())
    )]
    pub response_format: ResponseFormat,

    /// Debug-Logging aktivieren [env: PULSESCRIBE_DEBUG]
    #[arg(long)]
    pub debug: bool,

    /// LLM-Nachbearbeitung aktivieren [env: PULSESCRIBE_REFINE]
    #[arg(long)]
    pub refine: bool,

    /// LLM-Nachbearbeitung deaktivieren
    #[arg(long)]
    pub no_refine: bool,

    /// Modell fuer LLM-Nachbearbeitung (provider-abhaengiger Default) [env: PULSESCRIBE_REFINE_MODEL]
    #[arg(long)]
    pub refine_model: Option<String>,

    /// LLM-Provider fuer Nachbearbeitung [env: PULSESCRIBE_REFINE_PROVIDER]
    #[arg(
        long,
        value_parser = PossibleValuesParser::new(REFINE_PROVIDER_VALUES)
            .try_map(|s| s.parse::<RefineProviderKind>())
    )]
    pub refine_provider: Option<RefineProviderKind>,

    /// Kontext fuer LLM-Nachbearbeitung
    #[arg(long, value_enum)]
    pub context: Option<CliContext>,
}

/// Validated CLI audio input selection (`--record` vs file path).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum AudioSource {
    Record,
    File(PathBuf),
}

/// Fully resolved runtime options after `.env` loading and precedence merging.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedCliOptions {
    pub mode: TranscriptionMode,
    pub model: Option<String>,
    pub language: Option<String>,
    pub debug: bool,
    pub refine: bool,
    pub refine_model: Option<String>,
    pub refine_provider: Option<RefineProviderKind>,
}

/// Validate audio source selection (`audio` file vs `--record`).
pub(crate) fn validate_audio_source(args: &CliArgs) -> Result<AudioSource, CliError> {
    match (args.record, &args.audio) {
        (true, Some(_)) => Err(CliError::InvalidArguments(
            "Audiodatei und --record schliessen sich aus".to_string(),
        )),
        (false, None) => Err(CliError::InvalidArguments(
            "Entweder Audiodatei oder --record verwenden".to_string(),
        )),
        (true, None) => Ok(AudioSource::Record),
        (false, Some(path)) => Ok(AudioSource::File(path.clone())),
    }
}

/// Resolve CLI arguments against the merged process + `.env` map (`CLI > ENV > default`).
pub fn resolve_cli_options(
    args: &CliArgs,
    env_map: &BTreeMap<String, String>,
) -> Result<ResolvedCliOptions, CliError> {
    let mode = match args.mode {
        Some(explicit) => explicit,
        None => match non_empty_env(env_map, PULSESCRIBE_MODE) {
            Some(raw) => raw.parse::<TranscriptionMode>().map_err(|_| {
                CliError::InvalidArguments(format!(
                    "Ungültiger Wert in {PULSESCRIBE_MODE}: '{raw}'. Unterstützt: openai, local, deepgram, groq, openai_compatible"
                ))
            })?,
            None => TranscriptionMode::Deepgram,
        },
    };

    let refine_provider = match args.refine_provider {
        Some(explicit) => Some(explicit),
        None => match non_empty_env(env_map, PULSESCRIBE_REFINE_PROVIDER) {
            Some(raw) => Some(raw.parse::<RefineProviderKind>().map_err(|_| {
                CliError::InvalidArguments(format!(
                    "Ungültiger Wert in {PULSESCRIBE_REFINE_PROVIDER}: '{raw}'. Unterstützt: openai, openrouter, groq, gemini, openai_compatible"
                ))
            })?),
            None => None,
        },
    };

    // The mode-specific variable wins over the general `PULSESCRIBE_MODEL`.
    let model_env_key = match mode {
        TranscriptionMode::Local => PULSESCRIBE_LOCAL_MODEL,
        TranscriptionMode::OpenaiCompatible => OPENAI_COMPATIBLE_MODEL,
        TranscriptionMode::Openai | TranscriptionMode::Deepgram | TranscriptionMode::Groq => {
            PULSESCRIBE_MODEL
        }
    };
    let model = resolve_string_opt(args.model.as_deref(), env_map, model_env_key)
        .or_else(|| resolve_string_opt(None, env_map, PULSESCRIBE_MODEL));
    let language = resolve_string_opt(args.language.as_deref(), env_map, PULSESCRIBE_LANGUAGE);
    let refine_model = resolve_string_opt(
        args.refine_model.as_deref(),
        env_map,
        PULSESCRIBE_REFINE_MODEL,
    );

    // `--no-refine` always disables refinement; otherwise `--refine` or `PULSESCRIBE_REFINE` enables it.
    let refine = if args.no_refine {
        false
    } else if args.refine {
        true
    } else {
        parse_bool(env_map.get(PULSESCRIBE_REFINE).map(String::as_str)).unwrap_or(false)
    };

    let debug =
        args.debug || parse_bool(env_map.get(DEBUG_ENV_VAR).map(String::as_str)) == Some(true);

    Ok(ResolvedCliOptions {
        mode,
        model,
        language,
        debug,
        refine,
        refine_model,
        refine_provider,
    })
}

fn non_empty_env<'a>(env_map: &'a BTreeMap<String, String>, key: &str) -> Option<&'a str> {
    env_map
        .get(key)
        .map(String::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

fn resolve_string_opt(
    cli_value: Option<&str>,
    env_map: &BTreeMap<String, String>,
    env_key: &str,
) -> Option<String> {
    if let Some(value) = cli_value {
        let trimmed = value.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_string());
        }
    }
    non_empty_env(env_map, env_key).map(ToOwned::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(argv: &[&str]) -> CliArgs {
        CliArgs::try_parse_from(argv).unwrap()
    }

    #[test]
    fn resolves_default_mode_and_env_precedence() {
        let args = parse(&["pulsescribe", "sample.wav"]);
        let empty = BTreeMap::new();
        let resolved = resolve_cli_options(&args, &empty).unwrap();
        assert!(!resolved.refine);
        assert!(!resolved.debug);
        assert_eq!(args.response_format, ResponseFormat::Text);

        let mut env = BTreeMap::new();
        env.insert(PULSESCRIBE_MODE.to_string(), "groq".to_string());
        env.insert(
            PULSESCRIBE_MODEL.to_string(),
            "whisper-large-v3".to_string(),
        );
        env.insert(PULSESCRIBE_REFINE.to_string(), "true".to_string());
        env.insert(
            PULSESCRIBE_REFINE_PROVIDER.to_string(),
            "openrouter".to_string(),
        );
        env.insert(DEBUG_ENV_VAR.to_string(), "1".to_string());

        let from_env = resolve_cli_options(&args, &env).unwrap();
        assert_eq!(from_env.mode, TranscriptionMode::Groq);
        assert_eq!(from_env.model.as_deref(), Some("whisper-large-v3"));
        assert!(from_env.refine);
        assert_eq!(
            from_env.refine_provider,
            Some(RefineProviderKind::OpenRouter)
        );
        assert!(from_env.debug);

        // CLI --no-refine overrides PULSESCRIBE_REFINE=true, CLI --mode overrides PULSESCRIBE_MODE.
        let override_args = parse(&[
            "pulsescribe",
            "sample.wav",
            "--mode",
            "openai",
            "--format",
            "srt",
            "--refine-provider",
            "openai_compatible",
            "--no-refine",
        ]);
        assert_eq!(override_args.response_format, ResponseFormat::Srt);
        let overridden = resolve_cli_options(&override_args, &env).unwrap();
        assert_eq!(overridden.mode, TranscriptionMode::Openai);
        assert_eq!(
            overridden.refine_provider,
            Some(RefineProviderKind::OpenAiCompatible)
        );
        assert!(!overridden.refine);

        // Local mode prioritizes PULSESCRIBE_LOCAL_MODEL over PULSESCRIBE_MODEL, with CLI highest.
        env.insert(
            PULSESCRIBE_LOCAL_MODEL.to_string(),
            "parakeet-v3".to_string(),
        );
        let local_args = parse(&["pulsescribe", "sample.wav", "--mode", "local"]);
        let local_resolved = resolve_cli_options(&local_args, &env).unwrap();
        assert_eq!(local_resolved.model.as_deref(), Some("parakeet-v3"));

        let local_cli_override = parse(&[
            "pulsescribe",
            "sample.wav",
            "--mode",
            "local",
            "--model",
            "canary-1b-v2",
        ]);
        let local_overridden = resolve_cli_options(&local_cli_override, &env).unwrap();
        assert_eq!(local_overridden.model.as_deref(), Some("canary-1b-v2"));

        // Own servers prioritize OPENAI_COMPATIBLE_MODEL over PULSESCRIBE_MODEL the same way.
        env.insert(
            OPENAI_COMPATIBLE_MODEL.to_string(),
            "parakeet-ultra".to_string(),
        );
        let own_server = parse(&["pulsescribe", "sample.wav", "--mode", "openai_compatible"]);
        let own_resolved = resolve_cli_options(&own_server, &env).unwrap();
        assert_eq!(own_resolved.model.as_deref(), Some("parakeet-ultra"));
    }

    #[test]
    fn rejects_invalid_env_mode_and_cli_enum_values() {
        let args = parse(&["pulsescribe", "sample.wav"]);
        let mut env = BTreeMap::new();
        env.insert(PULSESCRIBE_MODE.to_string(), "invalid".to_string());
        let err = resolve_cli_options(&args, &env).unwrap_err().to_string();
        assert!(err.contains(PULSESCRIBE_MODE));
        assert!(err.contains("invalid"));

        assert!(CliArgs::try_parse_from(["pulsescribe", "sample.wav", "--format", "xml"]).is_err());
        assert!(CliArgs::try_parse_from([
            "pulsescribe",
            "sample.wav",
            "--refine-provider",
            "unknown"
        ])
        .is_err());
    }
}
