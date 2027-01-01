//! Groq Whisper REST provider (`whisper-large-v3`, `distil-whisper-large-v3-en`):
//! OpenAI-compatible multipart upload with `response_format=text` and `temperature=0.0`
//! for deterministic output.

use std::fmt;

use pulsescribe_core::env::keys::GROQ_API_KEY;
use reqwest::Client;

use crate::http::{
    format_vocabulary_prompt_with_budget, parse_json_text_field, post_multipart_transcription,
    resolve_model, MultipartTranscriptionParams, PromptBudget, RestEndpointConfig,
    AUDIO_TRANSCRIPTIONS_PATH, WHISPER_PROMPT_MAX_UTF8_BYTES,
};
use crate::{
    normalize_auto_language, ProviderError, TranscriptionRequest, DEFAULT_GROQ_MODEL,
    GROQ_API_BASE_URL,
};

const MISSING_API_KEY_MSG: &str =
    "GROQ_API_KEY nicht gesetzt. Registrierung unter https://console.groq.com (kostenlose Credits)";
/// Maximum UTF-8 byte length for Groq Whisper `prompt` (provably <= 224 byte-level BPE tokens).
pub const GROQ_PROMPT_MAX_BYTES: usize = WHISPER_PROMPT_MAX_UTF8_BYTES;

/// Groq `/openai/v1/audio/transcriptions` provider.
#[derive(Clone)]
pub struct GroqProvider {
    endpoint: RestEndpointConfig,
}

impl fmt::Debug for GroqProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.endpoint.debug_fmt("GroqProvider", f)
    }
}

impl GroqProvider {
    pub const NAME: &'static str = "groq";

    /// Create a Groq provider targeting `https://api.groq.com/openai/v1`.
    pub fn new(client: Client, api_key: impl Into<String>) -> Result<Self, ProviderError> {
        Self::with_base_url(client, GROQ_API_BASE_URL, api_key)
    }

    /// Create a Groq provider with a custom base URL (useful for tests).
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
                GROQ_API_KEY,
                MISSING_API_KEY_MSG,
                api_key,
            )?,
        })
    }

    /// Create a Groq provider reading `GROQ_API_KEY` from the environment.
    pub fn from_env(client: Client) -> Result<Self, ProviderError> {
        Ok(Self {
            endpoint: RestEndpointConfig::from_env(
                client,
                GROQ_API_BASE_URL,
                AUDIO_TRANSCRIPTIONS_PATH,
                GROQ_API_KEY,
                MISSING_API_KEY_MSG,
            )?,
        })
    }

    /// Transcribe an audio file via Groq's Whisper API.
    pub async fn transcribe(
        &self,
        request: &TranscriptionRequest,
    ) -> Result<String, ProviderError> {
        let model = resolve_model(request.model.as_deref(), DEFAULT_GROQ_MODEL);
        let language = normalize_auto_language(request.language.as_deref());
        let prompt = format_vocabulary_prompt_with_budget(
            &request.keywords,
            PromptBudget::Utf8Bytes(GROQ_PROMPT_MAX_BYTES),
        );
        let url = self.endpoint.url(AUDIO_TRANSCRIPTIONS_PATH)?;

        tracing::info!(
            provider = Self::NAME,
            model,
            language = language.as_deref().unwrap_or("auto"),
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
                language_field: "language",
                response_format: "text",
                temperature: Some("0.0"),
                prompt: prompt.as_deref(),
            },
        )
        .await?;

        let result = if response.is_json {
            parse_json_text_field(Self::NAME, &response.body)?
        } else {
            // Whisper's plain-text format pads the transcript with whitespace.
            response.body.trim().to_string()
        };
        tracing::debug!(
            provider = Self::NAME,
            chars = result.chars().count(),
            "cloud transcription completed"
        );
        Ok(result)
    }
}
