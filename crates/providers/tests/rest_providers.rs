//! End-to-end integration tests for cloud REST transcription providers against a local
//! in-process HTTP/1.1 mock server (no external mock crates required).

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use pulsescribe_providers::{
    build_http_client, list_server_models, CloudProvider, DeepgramRestProvider, GroqProvider,
    OpenAiCompatibleProvider, OpenAiProvider, ProviderError, ResponseFormat, TranscriptionRequest,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

struct TempAudioFile {
    path: PathBuf,
}

impl TempAudioFile {
    fn new(ext: &str, bytes: &[u8]) -> Self {
        let id = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "pulsescribe_provider_test_{}_{}.{}",
            std::process::id(),
            id,
            ext
        ));
        std::fs::write(&path, bytes).unwrap();
        Self { path }
    }
}

impl Drop for TempAudioFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

#[derive(Debug)]
struct CapturedRequest {
    method: String,
    target: String,
    headers: HashMap<String, String>,
    body: Vec<u8>,
}

struct MockResponse {
    status: u16,
    content_type: &'static str,
    body: String,
    delay: Duration,
}

impl MockResponse {
    fn ok_json(body: impl Into<String>) -> Self {
        Self {
            status: 200,
            content_type: "application/json",
            body: body.into(),
            delay: Duration::ZERO,
        }
    }

    fn ok_text(body: impl Into<String>) -> Self {
        Self {
            status: 200,
            content_type: "text/plain; charset=utf-8",
            body: body.into(),
            delay: Duration::ZERO,
        }
    }

    fn error(status: u16, body: impl Into<String>) -> Self {
        Self {
            status,
            content_type: "application/json",
            body: body.into(),
            delay: Duration::ZERO,
        }
    }
}

async fn spawn_mock_server(response: MockResponse) -> (String, oneshot::Receiver<CapturedRequest>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (tx, rx) = oneshot::channel();

    tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let captured = read_http_request(&mut socket).await;
        let _ = tx.send(captured);

        if !response.delay.is_zero() {
            tokio::time::sleep(response.delay).await;
        }
        let payload = response.body.as_bytes();
        let reply = format!(
            "HTTP/1.1 {} OK\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            response.status,
            response.content_type,
            payload.len()
        );
        let _ = socket.write_all(reply.as_bytes()).await;
        let _ = socket.write_all(payload).await;
        let _ = socket.flush().await;
        let _ = socket.shutdown().await;
        let mut drain = [0_u8; 64];
        let _ = tokio::time::timeout(Duration::from_millis(500), async {
            while matches!(socket.read(&mut drain).await, Ok(n) if n > 0) {}
        })
        .await;
    });

    (format!("http://{addr}/v1"), rx)
}

async fn spawn_mock_sequence_server(
    responses: Vec<MockResponse>,
) -> (
    String,
    std::sync::Arc<std::sync::Mutex<Vec<CapturedRequest>>>,
    tokio::task::JoinHandle<()>,
) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let captured = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let captured_task = std::sync::Arc::clone(&captured);

    let handle = tokio::spawn(async move {
        for response in responses {
            let Ok((mut socket, _)) = listener.accept().await else {
                break;
            };
            let req = read_http_request(&mut socket).await;
            captured_task.lock().unwrap().push(req);

            if !response.delay.is_zero() {
                tokio::time::sleep(response.delay).await;
            }
            let payload = response.body.as_bytes();
            let reply = format!(
                "HTTP/1.1 {} OK\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                response.status,
                response.content_type,
                payload.len()
            );
            let _ = socket.write_all(reply.as_bytes()).await;
            let _ = socket.write_all(payload).await;
            let _ = socket.flush().await;
            let _ = socket.shutdown().await;
            let mut drain = [0_u8; 64];
            let _ = tokio::time::timeout(Duration::from_millis(500), async {
                while matches!(socket.read(&mut drain).await, Ok(n) if n > 0) {}
            })
            .await;
        }
    });

    (format!("http://{addr}/v1"), captured, handle)
}

async fn read_http_request(socket: &mut TcpStream) -> CapturedRequest {
    let mut raw = Vec::new();
    let mut buf = [0_u8; 4096];
    let header_end = loop {
        let n = socket.read(&mut buf).await.unwrap();
        assert!(n > 0, "connection closed before headers completed");
        raw.extend_from_slice(&buf[..n]);
        if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos;
        }
    };

    let header_text = String::from_utf8(raw[..header_end].to_vec()).unwrap();
    let mut lines = header_text.split("\r\n");
    let request_line = lines.next().unwrap();
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap().to_string();
    let target = parts.next().unwrap().to_string();

    let mut headers = HashMap::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }

    let mut body = raw[header_end + 4..].to_vec();
    let is_chunked = headers
        .get("transfer-encoding")
        .is_some_and(|v| v.to_ascii_lowercase().contains("chunked"));

    if is_chunked {
        body = read_chunked_body(socket, body).await;
    } else if let Some(len) = headers
        .get("content-length")
        .and_then(|v| v.parse::<usize>().ok())
    {
        while body.len() < len {
            let n = socket.read(&mut buf).await.unwrap();
            if n == 0 {
                break;
            }
            body.extend_from_slice(&buf[..n]);
        }
        body.truncate(len);
    }

    CapturedRequest {
        method,
        target,
        headers,
        body,
    }
}

async fn read_chunked_body(socket: &mut TcpStream, mut buffered: Vec<u8>) -> Vec<u8> {
    let mut decoded = Vec::new();
    let mut buf = [0_u8; 4096];
    let mut cursor = 0_usize;

    loop {
        let line_end = loop {
            if let Some(rel) = buffered[cursor..].windows(2).position(|w| w == b"\r\n") {
                break cursor + rel;
            }
            let n = socket.read(&mut buf).await.unwrap();
            assert!(n > 0, "unexpected EOF in chunked body");
            buffered.extend_from_slice(&buf[..n]);
        };

        let size_str = std::str::from_utf8(&buffered[cursor..line_end])
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .trim();
        let chunk_size = usize::from_str_radix(size_str, 16).unwrap();
        cursor = line_end + 2;

        if chunk_size == 0 {
            // Consume optional trailer header lines and the final empty CRLF (RFC 9112 §7.1).
            loop {
                let trailer_end = loop {
                    if let Some(rel) = buffered[cursor..].windows(2).position(|w| w == b"\r\n") {
                        break cursor + rel;
                    }
                    let n = socket.read(&mut buf).await.unwrap();
                    assert!(n > 0, "unexpected EOF reading chunked trailer");
                    buffered.extend_from_slice(&buf[..n]);
                };
                let is_empty_line = trailer_end == cursor;
                cursor = trailer_end + 2;
                if is_empty_line {
                    break;
                }
            }
            break;
        }

        let needed = cursor + chunk_size + 2;
        while buffered.len() < needed {
            let n = socket.read(&mut buf).await.unwrap();
            assert!(n > 0, "unexpected EOF reading chunk payload");
            buffered.extend_from_slice(&buf[..n]);
        }
        decoded.extend_from_slice(&buffered[cursor..cursor + chunk_size]);
        cursor += chunk_size + 2;
    }

    decoded
}

#[tokio::test]
async fn openai_gpt4o_requests_json_and_extracts_plain_text() {
    let (base_url, req_rx) =
        spawn_mock_server(MockResponse::ok_json(r#"{"text":"Hallo aus OpenAI"}"#)).await;
    let audio = TempAudioFile::new("wav", b"RIFF-fake-wav-bytes");
    let client = build_http_client().unwrap();
    let provider = OpenAiProvider::with_base_url(client, base_url, "sk-test-123").unwrap();

    let request = TranscriptionRequest::new(&audio.path).with_language("de");
    let transcript = provider.transcribe(&request).await.unwrap();
    assert_eq!(transcript, "Hallo aus OpenAI");

    let captured = req_rx.await.unwrap();
    assert_eq!(captured.method, "POST");
    assert_eq!(captured.target, "/v1/audio/transcriptions");
    assert_eq!(
        captured.headers.get("authorization").map(String::as_str),
        Some("Bearer sk-test-123")
    );
    let body_text = String::from_utf8_lossy(&captured.body);
    assert!(body_text.contains("name=\"model\"\r\n\r\ngpt-4o-transcribe"));
    assert!(body_text.contains("name=\"response_format\"\r\n\r\njson"));
    assert!(body_text.contains("name=\"language\"\r\n\r\nde"));
    assert!(!body_text.contains("name=\"prompt\""));
    assert!(body_text.contains("RIFF-fake-wav-bytes"));
}

#[tokio::test]
async fn openai_and_groq_forward_vocabulary_prompt_and_respect_diarize_exclusion() {
    let audio = TempAudioFile::new("wav", b"RIFF-vocab");
    let client = build_http_client().unwrap();
    let keywords = vec![
        "PulseScribe".to_string(),
        "pulsescribe".to_string(),
        "TATEX GmbH".to_string(),
        "Kliebhan".to_string(),
    ];

    // OpenAI gpt-4o-transcribe receives comma-separated prompt.
    let (openai_url, openai_rx) =
        spawn_mock_server(MockResponse::ok_json(r#"{"text":"PulseScribe"}"#)).await;
    let openai = OpenAiProvider::with_base_url(client.clone(), openai_url, "sk-test").unwrap();
    openai
        .transcribe(&TranscriptionRequest::new(&audio.path).with_keywords(keywords.clone()))
        .await
        .unwrap();
    let openai_body = String::from_utf8_lossy(&openai_rx.await.unwrap().body).into_owned();
    assert!(openai_body.contains("name=\"prompt\"\r\n\r\nPulseScribe, TATEX GmbH, Kliebhan"));

    // OpenAI gpt-4o-transcribe-diarize does not accept prompt; field must be omitted.
    let (diarize_url, diarize_rx) =
        spawn_mock_server(MockResponse::ok_json(r#"{"text":"Dialog"}"#)).await;
    let diarize = OpenAiProvider::with_base_url(client.clone(), diarize_url, "sk-test").unwrap();
    diarize
        .transcribe(
            &TranscriptionRequest::new(&audio.path)
                .with_model("gpt-4o-transcribe-diarize")
                .with_keywords(keywords.clone()),
        )
        .await
        .unwrap();
    let diarize_body = String::from_utf8_lossy(&diarize_rx.await.unwrap().body).into_owned();
    assert!(!diarize_body.contains("name=\"prompt\""));

    // Dense SKU acronyms (would exceed 224 Whisper tokens under a 500-char cap) and multibyte CJK
    // vocabulary must both stay within the 224-UTF-8-byte bound on Whisper endpoints.
    let sku_terms: Vec<String> = (0..40).map(|i| format!("SKU{i:02}-QX{i:02}")).collect();
    let cjk_terms: Vec<String> = (0..25).map(|i| format!("日本語用語{i:02}")).collect();
    let extract_prompt = |body: &str| -> String {
        let marker = "name=\"prompt\"\r\n\r\n";
        let start = body
            .find(marker)
            .expect("request should contain prompt field")
            + marker.len();
        let end = body[start..]
            .find("\r\n--")
            .expect("multipart boundary after prompt");
        body[start..start + end].to_string()
    };

    // OpenAI whisper-1 caps prompt to <= 224 UTF-8 bytes (provably <= 224 Whisper BPE tokens).
    let (whisper_url, whisper_rx) = spawn_mock_server(MockResponse::ok_text("Whisper ok")).await;
    let whisper = OpenAiProvider::with_base_url(client.clone(), whisper_url, "sk-test").unwrap();
    whisper
        .transcribe(
            &TranscriptionRequest::new(&audio.path)
                .with_model("whisper-1")
                .with_keywords(sku_terms),
        )
        .await
        .unwrap();
    let whisper_body = String::from_utf8_lossy(&whisper_rx.await.unwrap().body).into_owned();
    let whisper_prompt = extract_prompt(&whisper_body);
    assert!(whisper_prompt.starts_with("SKU00-QX00, SKU01-QX01"));
    assert!(whisper_prompt.len() <= pulsescribe_providers::groq::GROQ_PROMPT_MAX_BYTES);
    assert!(whisper_prompt.split(", ").count() < 40);

    // Groq Whisper enforces the same 224-UTF-8-byte bound for multibyte CJK vocabulary.
    let (groq_url, groq_rx) = spawn_mock_server(MockResponse::ok_text("Groq ok")).await;
    let groq = GroqProvider::with_base_url(client, groq_url, "gsk-test").unwrap();
    groq.transcribe(&TranscriptionRequest::new(&audio.path).with_keywords(cjk_terms))
        .await
        .unwrap();
    let groq_body = String::from_utf8_lossy(&groq_rx.await.unwrap().body).into_owned();
    let sent_prompt = extract_prompt(&groq_body);
    assert!(sent_prompt.starts_with("日本語用語00, 日本語用語01"));
    assert!(sent_prompt.len() <= pulsescribe_providers::groq::GROQ_PROMPT_MAX_BYTES);
    assert!(sent_prompt.split(", ").count() < 25);
}

#[tokio::test]
async fn openai_whisper1_supports_srt_and_pretty_json_output() {
    let srt_payload = "1\n00:00:00,000 --> 00:00:01,500\nHallo Welt\n";
    let (base_url, req_rx) = spawn_mock_server(MockResponse::ok_text(srt_payload)).await;
    let audio = TempAudioFile::new("mp3", b"ID3-fake-mp3");
    let client = build_http_client().unwrap();
    let provider = OpenAiProvider::with_base_url(client.clone(), base_url, "sk-test").unwrap();

    let req = TranscriptionRequest::new(&audio.path)
        .with_model("whisper-1")
        .with_language("auto")
        .with_response_format(ResponseFormat::Srt);
    let out = provider.transcribe(&req).await.unwrap();
    assert_eq!(out, srt_payload);

    let captured = req_rx.await.unwrap();
    let body_text = String::from_utf8_lossy(&captured.body);
    assert!(body_text.contains("name=\"response_format\"\r\n\r\nsrt"));
    assert!(!body_text.contains("name=\"language\""));

    // Pretty-printed JSON output when ResponseFormat::Json is requested.
    let (json_url, _) = spawn_mock_server(MockResponse::ok_json(r#"{"text":"Hi"}"#)).await;
    let json_provider = OpenAiProvider::with_base_url(client, json_url, "sk-test").unwrap();
    let json_req =
        TranscriptionRequest::new(&audio.path).with_response_format(ResponseFormat::Json);
    let pretty = json_provider.transcribe(&json_req).await.unwrap();
    assert_eq!(pretty, "{\n  \"text\": \"Hi\"\n}");
}

#[tokio::test]
async fn groq_sends_temperature_zero_and_text_response_format() {
    let (base_url, req_rx) = spawn_mock_server(MockResponse::ok_text("Schnelles Transkript")).await;
    let audio = TempAudioFile::new("wav", b"groq-audio-payload");
    let client = build_http_client().unwrap();
    let provider =
        CloudProvider::Groq(GroqProvider::with_base_url(client, base_url, "gsk-secret").unwrap());

    let req = TranscriptionRequest::new(&audio.path).with_language("en");
    let transcript = provider.transcribe(&req).await.unwrap();
    assert_eq!(transcript, "Schnelles Transkript");

    let captured = req_rx.await.unwrap();
    assert_eq!(captured.target, "/v1/audio/transcriptions");
    assert_eq!(
        captured.headers.get("authorization").map(String::as_str),
        Some("Bearer gsk-secret")
    );
    let body_text = String::from_utf8_lossy(&captured.body);
    assert!(body_text.contains("name=\"model\"\r\n\r\nwhisper-large-v3"));
    assert!(body_text.contains("name=\"response_format\"\r\n\r\ntext"));
    assert!(body_text.contains("name=\"temperature\"\r\n\r\n0.0"));
    assert!(body_text.contains("name=\"language\"\r\n\r\nen"));
    assert!(!body_text.contains("name=\"prompt\""));
    assert!(body_text.contains("groq-audio-payload"));
}

#[tokio::test]
async fn deepgram_rest_streams_raw_audio_with_token_auth_and_keyterms() {
    let dg_json =
        r#"{"results":{"channels":[{"alternatives":[{"transcript":"PulseScribe läuft"}]}]}}"#;
    let (base_url, req_rx) = spawn_mock_server(MockResponse::ok_json(dg_json)).await;
    let payload = b"deepgram-raw-wav-stream";
    let audio = TempAudioFile::new("wav", payload);
    let client = build_http_client().unwrap();
    let provider = DeepgramRestProvider::with_base_url(client, base_url, "dg-token-xyz").unwrap();

    let req = TranscriptionRequest::new(&audio.path)
        .with_language("auto")
        .with_keywords(vec!["PulseScribe".to_string(), "Rust".to_string()]);
    let transcript = provider.transcribe(&req).await.unwrap();
    assert_eq!(transcript, "PulseScribe läuft");

    let captured = req_rx.await.unwrap();
    assert_eq!(captured.method, "POST");
    assert!(captured.target.starts_with("/v1/listen?"));
    assert!(captured.target.contains("model=nova-3"));
    assert!(captured.target.contains("smart_format=true"));
    assert!(captured.target.contains("punctuate=true"));
    assert!(captured.target.contains("detect_language=true"));
    assert!(captured.target.contains("keyterm=PulseScribe"));
    assert!(captured.target.contains("keyterm=Rust"));
    assert_eq!(
        captured.headers.get("authorization").map(String::as_str),
        Some("Token dg-token-xyz")
    );
    assert_eq!(
        captured.headers.get("content-type").map(String::as_str),
        Some("audio/wav")
    );
    assert_eq!(captured.body, payload);
}

#[tokio::test]
async fn openai_compatible_transcribes_with_placeholder_key_and_lists_deduped_models() {
    let (base_url, req_rx) =
        spawn_mock_server(MockResponse::ok_json(r#"{"text":"Lokal vom LAN-Server"}"#)).await;
    let audio = TempAudioFile::new("flac", b"fLaC-fake");
    let client = build_http_client().unwrap();
    let provider = OpenAiCompatibleProvider::new(
        client.clone(),
        base_url,
        None,
        Some("faster-whisper-large-v3".to_string()),
    )
    .unwrap();

    let transcript = provider
        .transcribe(&TranscriptionRequest::new(&audio.path))
        .await
        .unwrap();
    assert_eq!(transcript, "Lokal vom LAN-Server");

    let captured = req_rx.await.unwrap();
    assert_eq!(
        captured.headers.get("authorization").map(String::as_str),
        Some("Bearer not-needed")
    );
    let body_text = String::from_utf8_lossy(&captured.body);
    assert!(body_text.contains("name=\"model\"\r\n\r\nfaster-whisper-large-v3"));
    assert!(body_text.contains("name=\"response_format\"\r\n\r\njson"));
    assert!(!body_text.contains("name=\"prompt\""));

    let (prompt_url, prompt_rx) =
        spawn_mock_server(MockResponse::ok_json(r#"{"text":"PulseScribe und TATEX"}"#)).await;
    let prompt_provider = OpenAiCompatibleProvider::new(
        client.clone(),
        prompt_url,
        None,
        Some("qwen3-asr-0.6b".to_string()),
    )
    .unwrap();
    let prompt_transcript = prompt_provider
        .transcribe(&TranscriptionRequest::new(&audio.path).with_keywords(vec![
            "PulseScribe".to_string(),
            "pulsescribe".to_string(),
            "TATEX GmbH".to_string(),
            "Kliebhan".to_string(),
        ]))
        .await
        .unwrap();
    assert_eq!(prompt_transcript, "PulseScribe und TATEX");
    let prompt_captured = prompt_rx.await.unwrap();
    let prompt_body = String::from_utf8_lossy(&prompt_captured.body);
    assert!(prompt_body.contains("name=\"model\"\r\n\r\nqwen3-asr-0.6b"));
    assert!(prompt_body.contains("name=\"prompt\"\r\n\r\nPulseScribe, TATEX GmbH, Kliebhan"));

    let (models_url, models_rx) = spawn_mock_server(MockResponse::ok_json(
        r#"{"data":[{"id":"whisper-1"},{"id":"parakeet-v3"},{"id":"whisper-1"},{"id":""}]}"#,
    ))
    .await;
    let models = list_server_models(
        &client,
        &models_url,
        Some("lan-key"),
        Duration::from_secs(2),
    )
    .await
    .unwrap();
    assert_eq!(models, vec!["whisper-1", "parakeet-v3"]);
    let models_req = models_rx.await.unwrap();
    assert_eq!(models_req.method, "GET");
    assert_eq!(models_req.target, "/v1/models");
    assert_eq!(
        models_req.headers.get("authorization").map(String::as_str),
        Some("Bearer lan-key")
    );

    // Tolerate custom servers that return JSON body without application/json Content-Type.
    let (plain_json_url, _) =
        spawn_mock_server(MockResponse::ok_text(r#"{"text":"Ohne JSON-Header"}"#)).await;
    let plain_provider = OpenAiCompatibleProvider::new(client, plain_json_url, None, None).unwrap();
    let plain_transcript = plain_provider
        .transcribe(&TranscriptionRequest::new(&audio.path))
        .await
        .unwrap();
    assert_eq!(plain_transcript, "Ohne JSON-Header");
}

#[tokio::test]
async fn api_error_status_and_list_models_timeout_return_typed_errors() {
    let (err_url, _) = spawn_mock_server(MockResponse::error(
        401,
        r#"{"error":{"message":"Invalid API key"}}"#,
    ))
    .await;
    let audio = TempAudioFile::new("wav", b"data");
    let client = build_http_client().unwrap();
    let provider = GroqProvider::with_base_url(client.clone(), err_url, "bad-key").unwrap();

    let err = provider
        .transcribe(&TranscriptionRequest::new(&audio.path))
        .await
        .unwrap_err();
    assert!(matches!(
        err,
        ProviderError::ApiStatus {
            provider: "groq",
            status: 401,
            ..
        }
    ));

    let (slow_url, _) = spawn_mock_server(MockResponse {
        status: 200,
        content_type: "application/json",
        body: r#"{"data":[]}"#.to_string(),
        delay: Duration::from_millis(250),
    })
    .await;
    let timeout_err = list_server_models(&client, &slow_url, None, Duration::from_millis(40))
        .await
        .unwrap_err();
    assert!(matches!(timeout_err, ProviderError::Http(ref e) if e.is_timeout()));
}

#[tokio::test]
async fn openai_compatible_retries_http_503_until_success_and_reuploads_audio() {
    let payload = b"RIFF-retry-audio-payload";
    let audio = TempAudioFile::new("wav", payload);
    let (base_url, captured, handle) = spawn_mock_sequence_server(vec![
        MockResponse::error(503, r#"{"error":{"message":"Whisper is busy"}}"#),
        MockResponse::error(503, r#"{"error":{"message":"Whisper is busy"}}"#),
        MockResponse::ok_json(r#"{"text":"Erfolg nach Retry"}"#),
    ])
    .await;

    let client = build_http_client().unwrap();
    let provider =
        OpenAiCompatibleProvider::new(client, base_url, None, Some("parakeet-ultra".to_string()))
            .unwrap()
            .with_retry_delays(vec![Duration::from_millis(5), Duration::from_millis(5)]);

    let transcript = provider
        .transcribe(&TranscriptionRequest::new(&audio.path))
        .await
        .unwrap();
    let _ = handle.await;

    assert_eq!(transcript, "Erfolg nach Retry");
    let requests = captured.lock().unwrap();
    assert_eq!(requests.len(), 3);
    for req in requests.iter() {
        assert_eq!(req.method, "POST");
        assert_eq!(req.target, "/v1/audio/transcriptions");
        let body = String::from_utf8_lossy(&req.body);
        assert!(body.contains("RIFF-retry-audio-payload"));
        assert!(body.contains("name=\"model\"\r\n\r\nparakeet-ultra"));
    }
}

#[tokio::test]
async fn openai_compatible_stops_retrying_http_503_after_bounded_attempts() {
    let audio = TempAudioFile::new("wav", b"RIFF-busy");
    let (base_url, captured, handle) = spawn_mock_sequence_server(vec![
        MockResponse::error(503, r#"{"error":{"message":"busy 1"}}"#),
        MockResponse::error(503, r#"{"error":{"message":"busy 2"}}"#),
        MockResponse::error(503, r#"{"error":{"message":"busy 3"}}"#),
        MockResponse::ok_json(r#"{"text":"should not be reached"}"#),
    ])
    .await;

    let client = build_http_client().unwrap();
    let provider = OpenAiCompatibleProvider::new(client, base_url, None, None)
        .unwrap()
        .with_retry_delays(vec![Duration::from_millis(5), Duration::from_millis(5)]);

    let err = provider
        .transcribe(&TranscriptionRequest::new(&audio.path))
        .await
        .unwrap_err();
    handle.abort();

    assert!(matches!(
        err,
        ProviderError::ApiStatus {
            provider: "openai_compatible",
            status: 503,
            ref body,
        } if body.contains("busy 3")
    ));
    assert_eq!(captured.lock().unwrap().len(), 3);
}

#[tokio::test]
async fn openai_compatible_does_not_retry_non_503_errors() {
    let audio = TempAudioFile::new("wav", b"RIFF-err");
    let client = build_http_client().unwrap();

    for status in [401_u16, 422, 500] {
        let (base_url, captured, handle) = spawn_mock_sequence_server(vec![
            MockResponse::error(status, r#"{"error":{"message":"hard failure"}}"#),
            MockResponse::ok_json(r#"{"text":"should not retry"}"#),
        ])
        .await;

        let provider = OpenAiCompatibleProvider::new(client.clone(), base_url, None, None)
            .unwrap()
            .with_retry_delays(vec![Duration::from_millis(5), Duration::from_millis(5)]);

        let err = provider
            .transcribe(&TranscriptionRequest::new(&audio.path))
            .await
            .unwrap_err();
        handle.abort();

        assert!(matches!(
            err,
            ProviderError::ApiStatus {
                provider: "openai_compatible",
                status: actual,
                ..
            } if actual == status
        ));
        assert_eq!(
            captured.lock().unwrap().len(),
            1,
            "HTTP {status} must not be retried"
        );
    }
}
