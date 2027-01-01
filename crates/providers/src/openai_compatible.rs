//! OpenAI-compatible self-hosted / LAN transcription provider and `/models` discovery.
//!
//! - Uses `OPENAI_COMPATIBLE_BASE_URL`, optional `OPENAI_COMPATIBLE_API_KEY` (never falls back to
//!   `OPENAI_API_KEY`), and optional `OPENAI_COMPATIBLE_MODEL` (default: `whisper-1`).
//! - Logs a warning if a non-placeholder API key is sent over plain HTTP to a non-loopback host.
//! - Exposes `list_server_models()` with a short per-request timeout for settings UI model pickers.

use std::borrow::Cow;
use std::collections::HashSet;
use std::fmt;
use std::time::Duration;

use pulsescribe_core::env::keys::{
    OPENAI_COMPATIBLE_API_KEY, OPENAI_COMPATIBLE_BASE_URL, OPENAI_COMPATIBLE_MODEL,
};
use reqwest::header::AUTHORIZATION;
use reqwest::Client;
use serde::Deserialize;
use url::Url;

use crate::http::{
    format_vocabulary_prompt_with_budget, is_loopback_url, join_base_url, parse_json_text_field,
    post_multipart_transcription, read_checked_response, read_env_non_empty, redact_url_for_debug,
    resolve_model, validate_header_secret, MultipartTranscriptionParams, PromptBudget,
    AUDIO_TRANSCRIPTIONS_PATH,
};
use crate::{
    normalize_auto_language, ProviderError, TranscriptionRequest, DEFAULT_OPENAI_COMPATIBLE_MODEL,
};

pub const API_KEY_ENV_VAR: &str = OPENAI_COMPATIBLE_API_KEY;
pub(crate) const PLACEHOLDER_API_KEY: &str = "not-needed";
pub const DEFAULT_LIST_MODELS_TIMEOUT: Duration = Duration::from_secs(2);
/// Host of PulseScribe Pro, the only OpenAI-compatible server known to accept Ogg Opus uploads.
const PULSESCRIBE_PRO_HOST: &str = "pulsescribe.me";

fn missing_base_url_error() -> ProviderError {
    ProviderError::MissingConfig(format!(
        "{OPENAI_COMPATIBLE_BASE_URL} nicht gesetzt. \
         Bitte die Server-Adresse eintragen, z. B. {OPENAI_COMPATIBLE_BASE_URL}=http://mac-mini:7860/v1"
    ))
}

/// Bounded backoff delays used when an OpenAI-compatible server returns HTTP 503
/// (for example, a single-GPU/MLX server rejecting overlapping STT requests while busy
/// or cold-loading an idle-unloaded model).
///
/// Ramps exponentially up to a 2 s cap across 7 retries (9.75 s total) so short overlaps
/// recover quickly while multi-second cold loads still succeed well inside the daemon's
/// 45 s transcription timeout.
const DEFAULT_BUSY_RETRY_DELAYS: &[Duration] = &[
    Duration::from_millis(250),
    Duration::from_millis(500),
    Duration::from_millis(1000),
    Duration::from_millis(2000),
    Duration::from_millis(2000),
    Duration::from_millis(2000),
    Duration::from_millis(2000),
];

/// Maximum character length (Unicode scalar values) for non-Whisper OpenAI `prompt` fields.
///
/// Keeps custom vocabulary prompts within server-side validation ceilings (such as
/// `qwen3-tts-apple-silicon`'s 2,000-character limit) and GPT transcribe context budgets.
/// Whisper endpoints (`whisper-1`, Groq Whisper) enforce a stricter 224-UTF-8-byte cap via
/// `http::WHISPER_PROMPT_MAX_UTF8_BYTES`.
pub(crate) const MAX_PROMPT_CHARS: usize = 2000;

/// Format custom vocabulary keywords as a comma-separated OpenAI `prompt` string.
///
/// Strips interior NUL bytes, collapses control/whitespace sequences, deduplicates
/// case-insensitively while preserving order, and caps both item count (`LOCAL_KEYWORD_LIMIT`)
/// and total Unicode character length (`MAX_PROMPT_CHARS`). Returns `None` when no usable terms
/// remain so callers omit the `prompt` field completely.
pub fn format_vocabulary_prompt(keywords: &[String]) -> Option<String> {
    format_vocabulary_prompt_with_budget(keywords, PromptBudget::Chars(MAX_PROMPT_CHARS))
}

/// Returns `true` when a real (non-placeholder) key would travel over plain HTTP to a non-loopback host.
fn is_unencrypted_remote_key(base_url: &str, api_key: Option<&str>) -> bool {
    let Some(key) = api_key.map(str::trim).filter(|k| !k.is_empty()) else {
        return false;
    };
    if key == PLACEHOLDER_API_KEY {
        return false;
    }
    let Ok(url) = Url::parse(base_url.trim()) else {
        return false;
    };
    url.scheme() == "http" && !is_loopback_url(&url)
}

/// Warn when `api_key` (configured through `env_var`) would leave this machine unencrypted.
pub(crate) fn warn_if_unencrypted_remote_key(env_var: &str, base_url: &str, api_key: Option<&str>) {
    if is_unencrypted_remote_key(base_url, api_key) {
        let host = Url::parse(base_url.trim())
            .ok()
            .and_then(|u| u.host_str().map(ToOwned::to_owned))
            .unwrap_or_else(|| "?".to_string());
        tracing::warn!(
            env_var,
            host = %host,
            "API key is sent unencrypted over plain HTTP; use HTTPS outside a trusted LAN"
        );
    }
}

fn starts_with_ignore_ascii_case(haystack: &str, prefix: &str) -> bool {
    haystack
        .get(..prefix.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
}

fn looks_like_html(body: &str) -> bool {
    let trimmed = body.trim_start();
    starts_with_ignore_ascii_case(trimmed, "<!doctype html")
        || starts_with_ignore_ascii_case(trimmed, "<html")
}

fn parse_transcription_body(is_json: bool, body: String) -> Result<String, ProviderError> {
    // We always request `response_format=json`; tolerate servers that omit the JSON Content-Type
    // header while returning a valid JSON object, but reject malformed JSON objects and HTML
    // proxy/login pages instead of pasting them as a transcript.
    if is_json || body.trim_start().starts_with('{') {
        parse_json_text_field(OpenAiCompatibleProvider::NAME, &body)
    } else if looks_like_html(&body) {
        Err(ProviderError::InvalidResponse {
            provider: OpenAiCompatibleProvider::NAME,
            detail: "server returned an HTML page instead of a transcript".to_string(),
        })
    } else {
        Ok(body)
    }
}

fn effective_api_key(api_key: Option<&str>) -> &str {
    api_key
        .map(str::trim)
        .filter(|k| !k.is_empty())
        .unwrap_or(PLACEHOLDER_API_KEY)
}

#[derive(Debug, Deserialize)]
struct ModelsListResponse {
    data: Vec<ModelEntry>,
}

#[derive(Debug, Deserialize)]
struct ModelEntry {
    id: Option<String>,
}

/// Fetch model IDs from `{base_url}/models` (OpenAI format), deduplicated in server order.
///
/// Applies `timeout` strictly to this request so slow or unreachable servers never stall UI callers.
pub async fn list_server_models(
    client: &Client,
    base_url: &str,
    api_key: Option<&str>,
    timeout: Duration,
) -> Result<Vec<String>, ProviderError> {
    let url = join_base_url(base_url, &["models"])?;
    let auth_key = effective_api_key(api_key);
    validate_header_secret(API_KEY_ENV_VAR, auth_key)?;
    warn_if_unencrypted_remote_key(API_KEY_ENV_VAR, base_url, api_key);

    let response = client
        .get(url)
        .header(AUTHORIZATION, format!("Bearer {auth_key}"))
        .timeout(timeout)
        .send()
        .await?;

    let checked = read_checked_response(OpenAiCompatibleProvider::NAME, response).await?;
    let parsed: ModelsListResponse =
        serde_json::from_str(&checked.body).map_err(|err| ProviderError::InvalidResponse {
            provider: OpenAiCompatibleProvider::NAME,
            detail: format!("invalid /models JSON response: {err}"),
        })?;

    let mut seen = HashSet::new();
    let mut ids = Vec::with_capacity(parsed.data.len());
    for entry in parsed.data {
        if let Some(id) = entry.id.filter(|s| !s.trim().is_empty()) {
            if seen.insert(id.clone()) {
                ids.push(id);
            }
        }
    }
    Ok(ids)
}

/// Self-hosted / custom OpenAI-compatible `/audio/transcriptions` provider.
#[derive(Clone)]
pub struct OpenAiCompatibleProvider {
    client: Client,
    base_url: String,
    api_key: Option<String>,
    default_model: String,
    retry_delays: Cow<'static, [Duration]>,
}

impl fmt::Debug for OpenAiCompatibleProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OpenAiCompatibleProvider")
            .field("base_url", &redact_url_for_debug(&self.base_url))
            .field("api_key", &self.api_key.as_ref().map(|_| "[REDACTED]"))
            .field("default_model", &self.default_model)
            .finish_non_exhaustive()
    }
}

impl OpenAiCompatibleProvider {
    pub const NAME: &'static str = "openai_compatible";

    /// Create a provider for a custom OpenAI-compatible transcription server.
    pub fn new(
        client: Client,
        base_url: impl Into<String>,
        api_key: Option<String>,
        default_model: Option<String>,
    ) -> Result<Self, ProviderError> {
        let base_url = base_url.into().trim().to_string();
        if base_url.is_empty() {
            return Err(missing_base_url_error());
        }
        let _ = join_base_url(&base_url, AUDIO_TRANSCRIPTIONS_PATH)?;

        let api_key = api_key
            .map(|k| k.trim().to_string())
            .filter(|k| !k.is_empty());
        if let Some(key) = api_key.as_deref() {
            validate_header_secret(API_KEY_ENV_VAR, key)?;
        }
        let default_model = default_model
            .map(|m| m.trim().to_string())
            .filter(|m| !m.is_empty())
            .unwrap_or_else(|| DEFAULT_OPENAI_COMPATIBLE_MODEL.to_string());

        warn_if_unencrypted_remote_key(API_KEY_ENV_VAR, &base_url, api_key.as_deref());

        Ok(Self {
            client,
            base_url,
            api_key,
            default_model,
            retry_delays: Cow::Borrowed(DEFAULT_BUSY_RETRY_DELAYS),
        })
    }

    /// Override the backoff delays used when the server responds with HTTP 503.
    ///
    /// Pass an empty `Vec` to disable retries.
    pub fn with_retry_delays(mut self, delays: impl Into<Vec<Duration>>) -> Self {
        self.retry_delays = Cow::Owned(delays.into());
        self
    }

    /// Create a provider reading `OPENAI_COMPATIBLE_*` variables (never `OPENAI_API_KEY`).
    pub fn from_env(client: Client) -> Result<Self, ProviderError> {
        Self::from_env_lookup(client, read_env_non_empty)
    }

    fn from_env_lookup(
        client: Client,
        lookup: impl Fn(&str) -> Option<String>,
    ) -> Result<Self, ProviderError> {
        let base_url = lookup(OPENAI_COMPATIBLE_BASE_URL).ok_or_else(missing_base_url_error)?;
        let api_key = lookup(API_KEY_ENV_VAR);
        let default_model = lookup(OPENAI_COMPATIBLE_MODEL);
        Self::new(client, base_url, api_key, default_model)
    }

    /// Return `true` when the base URL points at PulseScribe Pro, which accepts Ogg Opus uploads;
    /// other OpenAI-compatible servers may only decode WAV.
    pub(crate) fn is_pulsescribe_pro(&self) -> bool {
        Url::parse(&self.base_url).is_ok_and(|url| url.host_str() == Some(PULSESCRIBE_PRO_HOST))
    }

    /// Upload audio to `{base_url}/audio/transcriptions` with `response_format=json`.
    pub async fn transcribe(
        &self,
        request: &TranscriptionRequest,
    ) -> Result<String, ProviderError> {
        let model = resolve_model(request.model.as_deref(), &self.default_model);
        let language = normalize_auto_language(request.language.as_deref());
        let prompt = format_vocabulary_prompt(&request.keywords);
        let url = join_base_url(&self.base_url, AUDIO_TRANSCRIPTIONS_PATH)?;

        tracing::info!(
            provider = Self::NAME,
            model,
            host = url.host_str().unwrap_or("?"),
            language = language.as_deref().unwrap_or("auto"),
            has_prompt = prompt.is_some(),
            "starting cloud transcription"
        );

        let mut attempt = 0usize;
        let response = loop {
            let result = post_multipart_transcription(
                &self.client,
                MultipartTranscriptionParams {
                    provider: Self::NAME,
                    url: url.clone(),
                    api_key: effective_api_key(self.api_key.as_deref()),
                    audio_path: &request.audio_path,
                    model,
                    language: language.as_deref(),
                    language_field: "language",
                    response_format: "json",
                    temperature: None,
                    prompt: prompt.as_deref(),
                },
            )
            .await;

            match result {
                Ok(resp) => break resp,
                Err(ProviderError::ApiStatus { status: 503, .. })
                    if attempt < self.retry_delays.len() =>
                {
                    let delay = self.retry_delays[attempt];
                    attempt += 1;
                    tracing::info!(
                        provider = Self::NAME,
                        attempt,
                        max_retries = self.retry_delays.len(),
                        delay_ms = delay.as_millis() as u64,
                        "server returned HTTP 503; retrying transcription"
                    );
                    if !delay.is_zero() {
                        tokio::time::sleep(delay).await;
                    }
                }
                Err(err) => return Err(err),
            }
        };

        // whisper.cpp servers pad the text with whitespace even inside JSON.
        let result = parse_transcription_body(response.is_json, response.body)?
            .trim()
            .to_string();
        tracing::debug!(
            provider = Self::NAME,
            chars = result.chars().count(),
            "cloud transcription completed"
        );
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use pulsescribe_core::env::keys::OPENAI_API_KEY;
    use pulsescribe_core::vocabulary::LOCAL_KEYWORD_LIMIT;

    use super::*;

    #[test]
    fn from_env_lookup_never_falls_back_to_openai_api_key() {
        let client = crate::build_http_client().unwrap();
        let provider = OpenAiCompatibleProvider::from_env_lookup(client, |var| match var {
            OPENAI_COMPATIBLE_BASE_URL => Some("http://mac-mini:7860/v1".to_string()),
            OPENAI_API_KEY => Some("sk-must-not-be-used".to_string()),
            _ => None,
        })
        .unwrap();
        assert_eq!(provider.api_key, None);
    }

    #[test]
    fn unencrypted_remote_key_warns_only_for_real_key_over_non_loopback_http() {
        assert!(is_unencrypted_remote_key(
            "http://mac-mini:7860/v1",
            Some("secret-token")
        ));
        assert!(!is_unencrypted_remote_key(
            "https://mac-mini:7860/v1",
            Some("secret-token")
        ));
        assert!(!is_unencrypted_remote_key(
            "http://localhost:7860/v1",
            Some("secret-token")
        ));
        assert!(!is_unencrypted_remote_key(
            "http://127.0.0.1:7860/v1",
            Some("secret-token")
        ));
        assert!(!is_unencrypted_remote_key(
            "http://[::1]:7860/v1",
            Some("secret-token")
        ));
        assert!(!is_unencrypted_remote_key(
            "http://mac-mini:7860/v1",
            Some(PLACEHOLDER_API_KEY)
        ));
        assert!(!is_unencrypted_remote_key("http://mac-mini:7860/v1", None));
    }

    #[test]
    fn format_vocabulary_prompt_normalizes_deduplicates_and_caps_budget() {
        assert_eq!(format_vocabulary_prompt(&[]), None);
        assert_eq!(
            format_vocabulary_prompt(&["   ".to_string(), "\0\r\n\t".to_string()]),
            None
        );

        let terms = vec![
            " Pulse\0Scribe ".to_string(),
            "pulsescribe".to_string(),
            "TATEX\r\n  GmbH".to_string(),
            "Kliebhan".to_string(),
        ];
        assert_eq!(
            format_vocabulary_prompt(&terms).as_deref(),
            Some("PulseScribe, TATEX GmbH, Kliebhan")
        );

        // Single oversized keyword is skipped without dropping later terms that fit.
        let oversized = "ü".repeat(MAX_PROMPT_CHARS + 1);
        assert_eq!(
            format_vocabulary_prompt(std::slice::from_ref(&oversized)),
            None
        );
        assert_eq!(
            format_vocabulary_prompt(&[oversized, "Forgejo".to_string()]).as_deref(),
            Some("Forgejo")
        );

        // Caps at LOCAL_KEYWORD_LIMIT (50) terms.
        let many: Vec<String> = (0..LOCAL_KEYWORD_LIMIT + 10)
            .map(|i| format!("Term{i:02}"))
            .collect();
        let prompt = format_vocabulary_prompt(&many).unwrap();
        assert_eq!(prompt.split(", ").count(), LOCAL_KEYWORD_LIMIT);

        // Caps total Unicode character count at MAX_PROMPT_CHARS (2000).
        let long_terms: Vec<String> = (0..LOCAL_KEYWORD_LIMIT)
            .map(|i| format!("Ä{i:02}_{}", "x".repeat(95)))
            .collect();
        let capped = format_vocabulary_prompt(&long_terms).unwrap();
        assert!(capped.chars().count() <= MAX_PROMPT_CHARS);
        assert!(capped.chars().count() > MAX_PROMPT_CHARS - 105);
    }

    #[test]
    fn parse_transcription_body_rejects_non_json_error_objects_and_html_pages() {
        assert_eq!(
            parse_transcription_body(false, r#"{"text":"Ohne Header"}"#.to_string()).unwrap(),
            "Ohne Header"
        );
        assert_eq!(
            parse_transcription_body(false, "Hallo Welt".to_string()).unwrap(),
            "Hallo Welt"
        );
        // Short multibyte UTF-8 plain text must never panic during prefix inspection.
        assert_eq!(
            parse_transcription_body(false, "Übung".to_string()).unwrap(),
            "Übung"
        );

        for bad_body in [
            r#"{"error":"bad gateway"}"#,
            r#"  {"detail":"not authenticated"}"#,
            "{malformed json",
            "<!DOCTYPE html><html><body>502 Bad Gateway</body></html>",
            "  <!doctype html><html><body>Sign in</body></html>",
            "<HTML><head><title>Proxy Error</title></head></html>",
        ] {
            let err = parse_transcription_body(false, bad_body.to_string()).unwrap_err();
            assert!(
                matches!(err, ProviderError::InvalidResponse { .. }),
                "{bad_body} -> {err:?}"
            );
        }
    }
}
