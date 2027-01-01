//! OpenAI Audio Transcriptions REST provider (`gpt-4o-transcribe`, `gpt-4o-mini-transcribe`, `whisper-1`),
//! including JSON-only response-format mapping for `gpt-4o-*` models.

use std::fmt;

use pulsescribe_core::env::keys::OPENAI_API_KEY;
use reqwest::Client;

use crate::http::{
    format_vocabulary_prompt_with_budget, parse_json_text_field, post_multipart_transcription,
    resolve_model, MultipartTranscriptionParams, PromptBudget, RestEndpointConfig,
    AUDIO_TRANSCRIPTIONS_PATH, WHISPER_PROMPT_MAX_UTF8_BYTES,
};
use crate::openai_compatible::MAX_PROMPT_CHARS;
use crate::{
    normalize_auto_language, ProviderError, ResponseFormat, TranscriptionRequest,
    DEFAULT_OPENAI_MODEL, OPENAI_API_BASE_URL,
};

const MISSING_API_KEY_MSG: &str =
    "OPENAI_API_KEY nicht gesetzt. Bitte `export OPENAI_API_KEY='sk-...'` ausführen.";

const GPT_TRANSCRIBE_MODEL_PREFIX: &str = "gpt-transcribe";
const JSON_ONLY_MODEL_PREFIXES: &[&str] = &[
    GPT_TRANSCRIBE_MODEL_PREFIX,
    "gpt-4o-transcribe",
    "gpt-4o-mini-transcribe",
];
const UNSUPPORTED_PROMPT_MODEL_PREFIXES: &[&str] = &["gpt-4o-transcribe-diarize"];

/// Returns `true` when the OpenAI transcription model accepts the `prompt` field.
///
/// `gpt-4o-transcribe-diarize` does not support `prompt`; `gpt-4o-transcribe`,
/// `gpt-4o-mini-transcribe`, `whisper-1`, and `gpt-transcribe` all accept it.
fn supports_prompt(model: &str) -> bool {
    let normalized = model.trim().to_ascii_lowercase();
    !UNSUPPORTED_PROMPT_MODEL_PREFIXES
        .iter()
        .any(|prefix| normalized.starts_with(prefix))
}

fn prompt_budget_for_model(model: &str) -> PromptBudget {
    if model.trim().to_ascii_lowercase().starts_with("whisper") {
        PromptBudget::Utf8Bytes(WHISPER_PROMPT_MAX_UTF8_BYTES)
    } else {
        PromptBudget::Chars(MAX_PROMPT_CHARS)
    }
}

/// Returns `true` for OpenAI transcription models that only accept `response_format=json`.
fn uses_json_only_response_format(model: &str) -> bool {
    let normalized = model.trim().to_ascii_lowercase();
    JSON_ONLY_MODEL_PREFIXES
        .iter()
        .any(|prefix| normalized.starts_with(prefix))
}

/// `gpt-transcribe` takes a `languages` array instead of the single `language` field.
fn language_field_for_model(model: &str) -> &'static str {
    if model
        .trim()
        .to_ascii_lowercase()
        .starts_with(GPT_TRANSCRIBE_MODEL_PREFIX)
    {
        "languages[]"
    } else {
        "language"
    }
}

/// Map the requested CLI format to the OpenAI API `response_format` for `model`.
fn resolve_api_response_format(
    model: &str,
    requested: ResponseFormat,
) -> Result<&'static str, ProviderError> {
    if !uses_json_only_response_format(model) {
        return Ok(requested.as_str());
    }

    match requested {
        ResponseFormat::Text | ResponseFormat::Json => Ok("json"),
        ResponseFormat::Srt | ResponseFormat::Vtt => Err(ProviderError::InvalidInput(format!(
            "OpenAI-Modell '{model}' unterstützt kein Ausgabeformat '{}'. \
             Für SRT/VTT bitte '--model whisper-1' verwenden.",
            requested.as_str()
        ))),
    }
}

/// OpenAI `/v1/audio/transcriptions` provider.
#[derive(Clone)]
pub struct OpenAiProvider {
    endpoint: RestEndpointConfig,
}

impl fmt::Debug for OpenAiProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.endpoint.debug_fmt("OpenAiProvider", f)
    }
}

impl OpenAiProvider {
    pub const NAME: &'static str = "openai";

    /// Create an OpenAI provider targeting `https://api.openai.com/v1`.
    pub fn new(client: Client, api_key: impl Into<String>) -> Result<Self, ProviderError> {
        Self::with_base_url(client, OPENAI_API_BASE_URL, api_key)
    }

    /// Create an OpenAI provider with a custom base URL (useful for tests or gateways).
    pub fn with_base_url(
        client: Client,
        base_url: impl Into<String>,
        api_key: impl Into<String>,
    ) -> Result<Self, ProviderError> {
        Ok(Self {
            endpoint: RestEndpointConfig::new(
                client,
                base_url,
                AUDIO_TRANSCRIPTIONS_PATH,
                OPENAI_API_KEY,
                MISSING_API_KEY_MSG,
                api_key,
            )?,
        })
    }

    /// Create an OpenAI provider reading `OPENAI_API_KEY` from the environment.
    pub fn from_env(client: Client) -> Result<Self, ProviderError> {
        Ok(Self {
            endpoint: RestEndpointConfig::from_env(
                client,
                OPENAI_API_BASE_URL,
                AUDIO_TRANSCRIPTIONS_PATH,
                OPENAI_API_KEY,
                MISSING_API_KEY_MSG,
            )?,
        })
    }

    /// Reject a `format` that `model` (default model if unset) cannot produce.
    pub(crate) fn check_response_format(
        model: Option<&str>,
        format: ResponseFormat,
    ) -> Result<(), ProviderError> {
        resolve_api_response_format(resolve_model(model, DEFAULT_OPENAI_MODEL), format).map(|_| ())
    }

    /// Transcribe an audio file via OpenAI's `/audio/transcriptions` endpoint.
    pub async fn transcribe(
        &self,
        request: &TranscriptionRequest,
    ) -> Result<String, ProviderError> {
        let model = resolve_model(request.model.as_deref(), DEFAULT_OPENAI_MODEL);
        let language = normalize_auto_language(request.language.as_deref());
        let api_format = resolve_api_response_format(model, request.response_format)?;
        let prompt = supports_prompt(model)
            .then(|| {
                format_vocabulary_prompt_with_budget(
                    &request.keywords,
                    prompt_budget_for_model(model),
                )
            })
            .flatten();
        let url = self.endpoint.url(AUDIO_TRANSCRIPTIONS_PATH)?;

        tracing::info!(
            provider = Self::NAME,
            model,
            language = language.as_deref().unwrap_or("auto"),
            format = request.response_format.as_str(),
            has_prompt = prompt.is_some(),
            "starting cloud transcription"
        );

        let response = post_multipart_transcription(
            &self.endpoint.client,
            MultipartTranscriptionParams {
                provider: Self::NAME,
                url,
                api_key: &self.endpoint.api_key,
                audio_path: &request.audio_path,
                model,
                language: language.as_deref(),
                language_field: language_field_for_model(model),
                response_format: api_format,
                temperature: None,
                prompt: prompt.as_deref(),
            },
        )
        .await?;

        let result = match request.response_format {
            ResponseFormat::Text => {
                if api_format == "json" || response.is_json {
                    parse_json_text_field(Self::NAME, &response.body)?
                } else {
                    // Whisper's plain-text format ends the transcript with a line break.
                    response.body.trim().to_string()
                }
            }
            ResponseFormat::Json => {
                let value: serde_json::Value =
                    serde_json::from_str(&response.body).map_err(|err| {
                        ProviderError::InvalidResponse {
                            provider: Self::NAME,
                            detail: format!("invalid JSON response: {err}"),
                        }
                    })?;
                serde_json::to_string_pretty(&value).map_err(|err| {
                    ProviderError::InvalidResponse {
                        provider: Self::NAME,
                        detail: format!("failed formatting JSON response: {err}"),
                    }
                })?
            }
            ResponseFormat::Srt | ResponseFormat::Vtt => response.body,
        };

        tracing::debug!(
            provider = Self::NAME,
            chars = result.chars().count(),
            "cloud transcription completed"
        );
        Ok(result)
    }
}
