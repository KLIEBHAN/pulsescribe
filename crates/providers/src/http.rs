//! Shared HTTP transport, URL construction, multipart file streaming, and bounded response helpers.

use std::collections::HashSet;
use std::fmt;
use std::path::Path;

use pulsescribe_core::vocabulary::LOCAL_KEYWORD_LIMIT;
use reqwest::header::{AUTHORIZATION, CONTENT_TYPE};
use reqwest::multipart::{Form, Part};
use reqwest::{Body, Client, Response};
use tokio::fs::File;
use tokio_util::io::ReaderStream;
use url::{Host, Url};

use crate::ProviderError;

/// Cap error response body reads so a malformed/HTML error page cannot exhaust RAM.
pub(crate) const MAX_ERROR_BODY_BYTES: usize = 16 * 1024;
/// Cap normal API response reads (16 MiB is far above any realistic transcript or model list).
pub(crate) const MAX_RESPONSE_BODY_BYTES: usize = 16 * 1024 * 1024;
/// Stream chunk size for disk-to-HTTP uploads without buffering whole audio files in RAM.
pub(crate) const UPLOAD_STREAM_CHUNK_BYTES: usize = 64 * 1024;
/// Standard OpenAI-style audio transcription path segments.
pub(crate) const AUDIO_TRANSCRIPTIONS_PATH: &[&str] = &["audio", "transcriptions"];
/// Maximum UTF-8 byte length for Whisper `prompt` fields (OpenAI `whisper-1` and Groq Whisper).
///
/// Whisper uses a byte-level BPE tokenizer where every UTF-8 byte maps to at most one token, so
/// capping the complete prompt at `224` UTF-8 bytes provably guarantees at most `224` tokens for
/// any Unicode script (including CJK terms and densely tokenized acronyms) without shipping a BPE
/// vocabulary table.
pub(crate) const WHISPER_PROMPT_MAX_UTF8_BYTES: usize = 224;

/// Length budget applied when formatting a comma-separated vocabulary prompt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PromptBudget {
    /// Bound by Unicode scalar count (server character limits).
    Chars(usize),
    /// Bound by UTF-8 byte count (provably bounds byte-level BPE token count).
    Utf8Bytes(usize),
}

impl PromptBudget {
    fn measure(self, text: &str) -> usize {
        match self {
            Self::Chars(_) => text.chars().count(),
            Self::Utf8Bytes(_) => text.len(),
        }
    }

    fn limit(self) -> usize {
        match self {
            Self::Chars(max) | Self::Utf8Bytes(max) => max,
        }
    }
}

/// Format custom vocabulary keywords as a comma-separated OpenAI-style `prompt` string bounded
/// by `LOCAL_KEYWORD_LIMIT` (`50`) and `budget`.
///
/// Strips interior NUL bytes, collapses control/whitespace sequences, deduplicates
/// case-insensitively while preserving order, and skips oversized individual entries without
/// dropping later terms that fit. Returns `None` when no usable terms remain.
pub(crate) fn format_vocabulary_prompt_with_budget(
    keywords: &[String],
    budget: PromptBudget,
) -> Option<String> {
    let mut seen = HashSet::with_capacity(keywords.len().min(LOCAL_KEYWORD_LIMIT));
    let mut terms = Vec::with_capacity(keywords.len().min(LOCAL_KEYWORD_LIMIT));
    let mut total = 0usize;

    for raw in keywords {
        let cleaned: String = raw
            .chars()
            .filter(|&ch| ch != '\0')
            .map(|ch| if ch.is_control() { ' ' } else { ch })
            .collect();
        let normalized = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
        if normalized.is_empty() {
            continue;
        }
        let lowered = normalized.to_lowercase();
        if seen.contains(&lowered) {
            continue;
        }
        let term_len = budget.measure(&normalized);
        let sep_len = if terms.is_empty() { 0 } else { 2 }; // ", " is 2 chars and 2 UTF-8 bytes
        if total.saturating_add(sep_len).saturating_add(term_len) > budget.limit() {
            continue;
        }
        seen.insert(lowered);
        terms.push(normalized);
        total += sep_len + term_len;
        if terms.len() >= LOCAL_KEYWORD_LIMIT {
            break;
        }
    }

    if terms.is_empty() {
        None
    } else {
        Some(terms.join(", "))
    }
}

/// Read a trimmed, non-empty environment variable value.
pub(crate) fn read_env_non_empty(var: &str) -> Option<String> {
    std::env::var(var)
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

/// Return the trimmed non-empty requested model name, falling back to `default`.
pub(crate) fn resolve_model<'a>(requested: Option<&'a str>, default: &'a str) -> &'a str {
    requested
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(default)
}

/// Shared HTTP client, base URL, and validated API key state for authenticated REST providers.
#[derive(Clone)]
pub(crate) struct RestEndpointConfig {
    pub client: Client,
    pub base_url: String,
    pub api_key: String,
}

impl RestEndpointConfig {
    pub(crate) fn new(
        client: Client,
        base_url: impl Into<String>,
        path_segments: &[&str],
        api_key_env_var: &str,
        missing_key_msg: &str,
        api_key: impl Into<String>,
    ) -> Result<Self, ProviderError> {
        let base_url = base_url.into().trim().to_string();
        let api_key = api_key.into().trim().to_string();
        if api_key.is_empty() {
            return Err(ProviderError::MissingConfig(missing_key_msg.to_string()));
        }
        validate_header_secret(api_key_env_var, &api_key)?;
        // Validate URL shape up front so callers get immediate feedback.
        let _ = join_base_url(&base_url, path_segments)?;
        Ok(Self {
            client,
            base_url,
            api_key,
        })
    }

    pub(crate) fn from_env(
        client: Client,
        default_base_url: &str,
        path_segments: &[&str],
        api_key_env_var: &str,
        missing_key_msg: &str,
    ) -> Result<Self, ProviderError> {
        let api_key = read_env_non_empty(api_key_env_var)
            .ok_or_else(|| ProviderError::MissingConfig(missing_key_msg.to_string()))?;
        Self::new(
            client,
            default_base_url,
            path_segments,
            api_key_env_var,
            missing_key_msg,
            api_key,
        )
    }

    pub(crate) fn url(&self, segments: &[&str]) -> Result<Url, ProviderError> {
        join_base_url(&self.base_url, segments)
    }

    pub(crate) fn debug_fmt(&self, struct_name: &str, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct(struct_name)
            .field("base_url", &redact_url_for_debug(&self.base_url))
            .field("api_key", &"[REDACTED]")
            .finish_non_exhaustive()
    }
}

/// Validate a base HTTP(S) URL and append path segments while preserving any existing path prefix.
pub(crate) fn join_base_url(base_url: &str, segments: &[&str]) -> Result<Url, ProviderError> {
    let trimmed = base_url.trim();
    if trimmed.is_empty() {
        return Err(ProviderError::InvalidInput(
            "base URL must not be empty".to_string(),
        ));
    }

    let mut url = Url::parse(trimmed).map_err(|err| {
        ProviderError::InvalidInput(format!("invalid base URL '{trimmed}': {err}"))
    })?;

    match url.scheme() {
        "http" | "https" => {}
        scheme => {
            return Err(ProviderError::InvalidInput(format!(
                "unsupported URL scheme '{scheme}' in '{trimmed}' (expected http or https)"
            )));
        }
    }
    if url.host().is_none() {
        return Err(ProviderError::InvalidInput(format!(
            "base URL '{trimmed}' is missing a host"
        )));
    }
    url.set_fragment(None);

    let mut clean_path = url.path().trim_end_matches('/').to_string();
    for segment in segments {
        clean_path.push('/');
        clean_path.push_str(segment);
    }
    url.set_path(&clean_path);

    Ok(url)
}

/// Reject ASCII control characters (such as CR/LF) in credentials before putting them in HTTP headers.
pub(crate) fn validate_header_secret(label: &str, value: &str) -> Result<(), ProviderError> {
    if value.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return Err(ProviderError::InvalidInput(format!(
            "{label} contains invalid control characters"
        )));
    }
    Ok(())
}

/// Format a URL for `Debug` output with userinfo and query parameters redacted.
pub(crate) fn redact_url_for_debug(raw: &str) -> String {
    let Ok(mut url) = Url::parse(raw.trim()) else {
        return "[INVALID_URL]".to_string();
    };
    if !url.username().is_empty() || url.password().is_some() {
        let _ = url.set_username("REDACTED");
        let _ = url.set_password(None);
    }
    let has_query = url.query().is_some();
    url.set_query(None);
    url.set_fragment(None);
    if has_query {
        format!("{url}?[REDACTED]")
    } else {
        url.into()
    }
}

/// Returns `true` when `url` points to a loopback address (`localhost`, `127.0.0.0/8`, `::1`).
pub(crate) fn is_loopback_url(url: &Url) -> bool {
    match url.host() {
        Some(Host::Domain(domain)) => domain.eq_ignore_ascii_case("localhost"),
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => {
            ip.is_loopback() || ip.to_ipv4_mapped().is_some_and(|v4| v4.is_loopback())
        }
        None => false,
    }
}

/// Infer an audio MIME type from a file extension for multipart and raw binary uploads.
pub(crate) fn audio_mime_for_path(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.to_ascii_lowercase())
        .as_deref()
    {
        Some("wav") => "audio/wav",
        Some("mp3") => "audio/mpeg",
        Some("m4a" | "mp4") => "audio/mp4",
        Some("ogg" | "oga") => "audio/ogg",
        Some("flac") => "audio/flac",
        Some("webm") => "audio/webm",
        Some("opus") => "audio/opus",
        Some("aac") => "audio/aac",
        _ => "application/octet-stream",
    }
}

/// Stream a file from disk into a `reqwest::Body` along with its byte length.
pub(crate) async fn open_streaming_file_body(path: &Path) -> Result<(Body, u64), ProviderError> {
    let file = File::open(path).await?;
    let len = file.metadata().await?.len();
    let stream = ReaderStream::with_capacity(file, UPLOAD_STREAM_CHUNK_BYTES);
    Ok((Body::wrap_stream(stream), len))
}

/// Captured HTTP response body and content type after verifying a 2xx status code.
pub(crate) struct CheckedResponse {
    pub body: String,
    pub is_json: bool,
}

/// Verify HTTP status and read a UTF-8 response body up to a strict byte limit.
pub(crate) async fn read_checked_response(
    provider: &'static str,
    response: Response,
) -> Result<CheckedResponse, ProviderError> {
    let status = response.status();
    let is_json = response
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|ct| ct.to_ascii_lowercase().contains("json"));

    if !status.is_success() {
        let raw_error = read_bounded_bytes(provider, response, MAX_ERROR_BODY_BYTES, false)
            .await
            .unwrap_or_default();
        let text = String::from_utf8_lossy(&raw_error);
        let snippet = truncate_chars(text.trim(), 512);
        return Err(ProviderError::ApiStatus {
            provider,
            status: status.as_u16(),
            body: snippet,
        });
    }

    let bytes = read_bounded_bytes(provider, response, MAX_RESPONSE_BODY_BYTES, true).await?;
    let body = String::from_utf8(bytes).map_err(|err| ProviderError::InvalidResponse {
        provider,
        detail: format!("response body is not valid UTF-8: {err}"),
    })?;
    Ok(CheckedResponse { body, is_json })
}

async fn read_bounded_bytes(
    provider: &'static str,
    mut response: Response,
    limit: usize,
    error_on_overflow: bool,
) -> Result<Vec<u8>, ProviderError> {
    let hint = response
        .content_length()
        .and_then(|n| usize::try_from(n).ok())
        .map_or(0, |n| n.min(limit).min(64 * 1024));
    let mut buf = Vec::with_capacity(hint);

    while let Some(chunk) = response.chunk().await? {
        let remaining = limit.saturating_sub(buf.len());
        if chunk.len() > remaining {
            if error_on_overflow {
                return Err(ProviderError::InvalidResponse {
                    provider,
                    detail: format!("response body exceeded {limit}-byte limit"),
                });
            }
            buf.extend_from_slice(&chunk[..remaining]);
            break;
        }
        buf.extend_from_slice(&chunk);
    }

    Ok(buf)
}

pub(crate) fn truncate_chars(input: &str, max_chars: usize) -> String {
    let mut chars = input.chars();
    let prefix: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{prefix}...")
    } else {
        prefix
    }
}

/// Parameters for an OpenAI-style multipart `/audio/transcriptions` upload.
pub(crate) struct MultipartTranscriptionParams<'a> {
    pub provider: &'static str,
    pub url: Url,
    pub api_key: &'a str,
    pub audio_path: &'a Path,
    pub model: &'a str,
    pub language: Option<&'a str>,
    /// Form field carrying `language`: `language`, or `languages[]` for `gpt-transcribe`.
    pub language_field: &'static str,
    pub response_format: &'a str,
    pub temperature: Option<&'a str>,
    pub prompt: Option<&'a str>,
}

/// Send an OpenAI-compatible multipart `/audio/transcriptions` request streaming audio from disk.
pub(crate) async fn post_multipart_transcription(
    client: &Client,
    params: MultipartTranscriptionParams<'_>,
) -> Result<CheckedResponse, ProviderError> {
    let (body, file_len) = open_streaming_file_body(params.audio_path).await?;
    let filename = params
        .audio_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("audio.wav")
        .to_string();
    let mime = audio_mime_for_path(params.audio_path);

    let file_part = Part::stream_with_length(body, file_len)
        .file_name(filename)
        .mime_str(mime)
        .map_err(|err| ProviderError::InvalidInput(format!("invalid MIME type '{mime}': {err}")))?;

    let mut form = Form::new()
        .part("file", file_part)
        .text("model", params.model.to_string())
        .text("response_format", params.response_format.to_string());

    if let Some(language) = params.language {
        form = form.text(params.language_field, language.to_string());
    }
    if let Some(temperature) = params.temperature {
        form = form.text("temperature", temperature.to_string());
    }
    if let Some(prompt) = params.prompt.filter(|p| !p.trim().is_empty()) {
        form = form.text("prompt", prompt.to_string());
    }

    let response = client
        .post(params.url)
        .header(AUTHORIZATION, format!("Bearer {}", params.api_key))
        .multipart(form)
        .send()
        .await?;

    read_checked_response(params.provider, response).await
}

/// Parse a JSON response object and return its required string `"text"` field.
pub(crate) fn parse_json_text_field(
    provider: &'static str,
    body: &str,
) -> Result<String, ProviderError> {
    let value: serde_json::Value =
        serde_json::from_str(body).map_err(|err| ProviderError::InvalidResponse {
            provider,
            detail: format!("invalid JSON response: {err}"),
        })?;
    value
        .get("text")
        .and_then(serde_json::Value::as_str)
        .map(ToOwned::to_owned)
        .ok_or_else(|| ProviderError::InvalidResponse {
            provider,
            detail: "JSON response missing string 'text' field".to_string(),
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn join_base_url_preserves_version_prefix_with_or_without_trailing_slash() {
        assert_eq!(
            join_base_url("https://api.openai.com/v1", &["audio", "transcriptions"])
                .unwrap()
                .as_str(),
            "https://api.openai.com/v1/audio/transcriptions"
        );
        assert_eq!(
            join_base_url("http://mac-mini:7860/v1/", &["models"])
                .unwrap()
                .as_str(),
            "http://mac-mini:7860/v1/models"
        );
        assert_eq!(
            join_base_url("http://mac-mini:7860/v1///", &["models"])
                .unwrap()
                .as_str(),
            "http://mac-mini:7860/v1/models"
        );
        assert_eq!(
            join_base_url("http://127.0.0.1:8080", &["models"])
                .unwrap()
                .as_str(),
            "http://127.0.0.1:8080/models"
        );
        assert!(join_base_url("ftp://example.com/v1", &["models"]).is_err());
        assert!(join_base_url("   ", &["models"]).is_err());
    }

    #[test]
    fn truncate_chars_preserves_utf8_boundaries() {
        assert_eq!(truncate_chars("Grüße", 10), "Grüße");
        assert_eq!(truncate_chars("Grüße aus München", 5), "Grüße...");
    }

    #[test]
    fn redact_url_for_debug_strips_userinfo_and_query_secrets() {
        assert_eq!(
            redact_url_for_debug("wss://api.deepgram.com/v1/listen"),
            "wss://api.deepgram.com/v1/listen"
        );
        assert_eq!(
            redact_url_for_debug("wss://user:secret@proxy.example:8443/v1/listen?token=abc#frag"),
            "wss://REDACTED@proxy.example:8443/v1/listen?[REDACTED]"
        );
        assert_eq!(redact_url_for_debug("not a url"), "[INVALID_URL]");
    }

    #[test]
    fn audio_mime_for_path_maps_supported_extensions_including_aac() {
        for (file, expected) in [
            ("clip.wav", "audio/wav"),
            ("clip.mp3", "audio/mpeg"),
            ("clip.m4a", "audio/mp4"),
            ("clip.mp4", "audio/mp4"),
            ("clip.ogg", "audio/ogg"),
            ("clip.oga", "audio/ogg"),
            ("clip.flac", "audio/flac"),
            ("clip.webm", "audio/webm"),
            ("clip.opus", "audio/opus"),
            ("clip.aac", "audio/aac"),
            ("clip.AAC", "audio/aac"),
            ("clip.unknown", "application/octet-stream"),
        ] {
            assert_eq!(audio_mime_for_path(Path::new(file)), expected, "{file}");
        }
    }

    #[test]
    fn resolve_model_trims_and_falls_back_to_default() {
        assert_eq!(resolve_model(None, "default-m"), "default-m");
        assert_eq!(resolve_model(Some(""), "default-m"), "default-m");
        assert_eq!(resolve_model(Some("   "), "default-m"), "default-m");
        assert_eq!(resolve_model(Some(" whisper-1 "), "default-m"), "whisper-1");
    }

    #[test]
    fn rest_endpoint_config_validates_key_and_url_and_redacts_debug() {
        let client = crate::build_http_client().unwrap();
        let missing = RestEndpointConfig::new(
            client.clone(),
            "https://api.example/v1",
            AUDIO_TRANSCRIPTIONS_PATH,
            "TEST_API_KEY",
            "TEST_API_KEY fehlt",
            "   ",
        )
        .err()
        .expect("blank key should fail");
        assert!(
            matches!(missing, ProviderError::MissingConfig(msg) if msg == "TEST_API_KEY fehlt")
        );

        let control = RestEndpointConfig::new(
            client.clone(),
            "https://api.example/v1",
            AUDIO_TRANSCRIPTIONS_PATH,
            "TEST_API_KEY",
            "TEST_API_KEY fehlt",
            "sk-bad\r\nkey",
        )
        .err()
        .expect("control char in key should fail");
        assert!(matches!(control, ProviderError::InvalidInput(_)));

        let bad_url = RestEndpointConfig::new(
            client.clone(),
            "ftp://api.example/v1",
            AUDIO_TRANSCRIPTIONS_PATH,
            "TEST_API_KEY",
            "TEST_API_KEY fehlt",
            "sk-ok",
        )
        .err()
        .expect("invalid scheme should fail");
        assert!(matches!(bad_url, ProviderError::InvalidInput(_)));

        let cfg = RestEndpointConfig::new(
            client,
            " https://user:pw@api.example/v1?token=xyz ",
            AUDIO_TRANSCRIPTIONS_PATH,
            "TEST_API_KEY",
            "TEST_API_KEY fehlt",
            " sk-secret ",
        )
        .unwrap();
        assert_eq!(cfg.api_key, "sk-secret");
        assert_eq!(
            cfg.url(AUDIO_TRANSCRIPTIONS_PATH).unwrap().path(),
            "/v1/audio/transcriptions"
        );

        struct DebugWrapper(RestEndpointConfig);
        impl fmt::Debug for DebugWrapper {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                self.0.debug_fmt("TestProvider", f)
            }
        }
        let rendered = format!("{:?}", DebugWrapper(cfg));
        assert!(rendered.starts_with("TestProvider { "));
        assert!(rendered.contains("https://REDACTED@api.example/v1?[REDACTED]"));
        assert!(rendered.contains("[REDACTED]"));
        assert!(!rendered.contains("sk-secret"));
        assert!(!rendered.contains("pw"));
        assert!(!rendered.contains("token=xyz"));
    }
}
