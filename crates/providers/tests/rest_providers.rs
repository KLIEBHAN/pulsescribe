//! End-to-end integration tests for cloud REST transcription providers against a local
//! in-process HTTP/1.1 mock server (no external mock crates required).

use std::path::PathBuf;
use std::time::Duration;

use pulsescribe_providers::test_support::{
    spawn_http_mock, spawn_http_sequence_mock, MockHttpResponse,
};
use pulsescribe_providers::{
    build_http_client, list_server_models, DeepgramRestProvider, GroqProvider,
    OpenAiCompatibleProvider, OpenAiProvider, ProviderError, ResponseFormat, TranscriptionRequest,
};
use tempfile::TempDir;

fn write_temp_audio(ext: &str, bytes: &[u8]) -> (TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(format!("sample.{ext}"));
    std::fs::write(&path, bytes).unwrap();
    (dir, path)
}

#[tokio::test]
async fn openai_gpt4o_requests_json_and_extracts_plain_text() {
    let (base_url, req_rx) =
        spawn_http_mock(MockHttpResponse::ok_json(r#"{"text":"Hallo aus OpenAI"}"#)).await;
    let (_dir, audio_path) = write_temp_audio("wav", b"RIFF-fake-wav-bytes");
    let client = build_http_client().unwrap();
    let provider = OpenAiProvider::with_base_url(client, base_url, "sk-test-123").unwrap();

    let request = TranscriptionRequest::new(&audio_path)
        .with_model("gpt-4o-transcribe")
        .with_language("de");
    let transcript = provider.transcribe(&request).await.unwrap();
    assert_eq!(transcript, "Hallo aus OpenAI");

    let captured = req_rx.await.unwrap();
    assert_eq!(captured.method, "POST");
    assert_eq!(captured.target, "/v1/audio/transcriptions");
    assert_eq!(captured.header("authorization"), Some("Bearer sk-test-123"));
    let body_text = captured.body_text();
    assert!(body_text.contains("name=\"response_format\"\r\n\r\njson"));
    assert!(body_text.contains("name=\"language\"\r\n\r\nde"));
    assert!(!body_text.contains("name=\"prompt\""));
    assert!(body_text.contains("RIFF-fake-wav-bytes"));
}

#[tokio::test]
async fn openai_and_groq_forward_vocabulary_prompt_and_respect_diarize_exclusion() {
    let (_dir, audio_path) = write_temp_audio("wav", b"RIFF-vocab");
    let client = build_http_client().unwrap();
    let keywords = vec![
        "PulseScribe".to_string(),
        "pulsescribe".to_string(),
        "TATEX GmbH".to_string(),
        "Kliebhan".to_string(),
    ];

    // The default OpenAI model receives a comma-separated prompt.
    let (openai_url, openai_rx) =
        spawn_http_mock(MockHttpResponse::ok_json(r#"{"text":"PulseScribe"}"#)).await;
    let openai = OpenAiProvider::with_base_url(client.clone(), openai_url, "sk-test").unwrap();
    openai
        .transcribe(&TranscriptionRequest::new(&audio_path).with_keywords(keywords.clone()))
        .await
        .unwrap();
    let openai_body = openai_rx.await.unwrap().body_text();
    assert!(openai_body.contains("name=\"prompt\"\r\n\r\nPulseScribe, TATEX GmbH, Kliebhan"));

    // OpenAI gpt-4o-transcribe-diarize does not accept prompt; field must be omitted.
    let (diarize_url, diarize_rx) =
        spawn_http_mock(MockHttpResponse::ok_json(r#"{"text":"Dialog"}"#)).await;
    let diarize = OpenAiProvider::with_base_url(client.clone(), diarize_url, "sk-test").unwrap();
    diarize
        .transcribe(
            &TranscriptionRequest::new(&audio_path)
                .with_model("gpt-4o-transcribe-diarize")
                .with_keywords(keywords.clone()),
        )
        .await
        .unwrap();
    let diarize_body = diarize_rx.await.unwrap().body_text();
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
    let (whisper_url, whisper_rx) = spawn_http_mock(MockHttpResponse::ok_text("Whisper ok")).await;
    let whisper = OpenAiProvider::with_base_url(client.clone(), whisper_url, "sk-test").unwrap();
    whisper
        .transcribe(
            &TranscriptionRequest::new(&audio_path)
                .with_model("whisper-1")
                .with_keywords(sku_terms),
        )
        .await
        .unwrap();
    let whisper_body = whisper_rx.await.unwrap().body_text();
    let whisper_prompt = extract_prompt(&whisper_body);
    assert!(whisper_prompt.starts_with("SKU00-QX00, SKU01-QX01"));
    assert!(whisper_prompt.len() <= pulsescribe_providers::groq::GROQ_PROMPT_MAX_BYTES);
    assert!(whisper_prompt.split(", ").count() < 40);

    // Groq Whisper enforces the same 224-UTF-8-byte bound for multibyte CJK vocabulary.
    let (groq_url, groq_rx) = spawn_http_mock(MockHttpResponse::ok_text("Groq ok")).await;
    let groq = GroqProvider::with_base_url(client, groq_url, "gsk-test").unwrap();
    groq.transcribe(&TranscriptionRequest::new(&audio_path).with_keywords(cjk_terms))
        .await
        .unwrap();
    let groq_body = groq_rx.await.unwrap().body_text();
    let sent_prompt = extract_prompt(&groq_body);
    assert!(sent_prompt.starts_with("日本語用語00, 日本語用語01"));
    assert!(sent_prompt.len() <= pulsescribe_providers::groq::GROQ_PROMPT_MAX_BYTES);
    assert!(sent_prompt.split(", ").count() < 25);
}

#[tokio::test]
async fn openai_gpt_transcribe_requests_json_and_sends_languages_array() {
    let (base_url, req_rx) = spawn_http_mock(MockHttpResponse::ok_json(
        r#"{"text":"Hallo","languages":[{"code":"de"}]}"#,
    ))
    .await;
    let (_dir, audio_path) = write_temp_audio("wav", b"RIFF");
    let provider =
        OpenAiProvider::with_base_url(build_http_client().unwrap(), base_url, "sk-test").unwrap();

    // `gpt-transcribe` is the default model.
    let request = TranscriptionRequest::new(&audio_path).with_language("de");
    assert_eq!(provider.transcribe(&request).await.unwrap(), "Hallo");

    let body = req_rx.await.unwrap().body_text();
    assert!(body.contains("name=\"model\"\r\n\r\ngpt-transcribe\r\n"));
    assert!(body.contains("name=\"response_format\"\r\n\r\njson"));
    assert!(body.contains("name=\"languages[]\"\r\n\r\nde"));
    assert!(!body.contains("name=\"language\""));
}

#[tokio::test]
async fn whisper_transcripts_are_returned_without_surrounding_whitespace() {
    let (_dir, audio_path) = write_temp_audio("wav", b"RIFF");
    let client = build_http_client().unwrap();

    let (url, _) = spawn_http_mock(MockHttpResponse::ok_text("Hallo Welt.\n")).await;
    let openai = OpenAiProvider::with_base_url(client.clone(), url, "sk-test").unwrap();
    let request = TranscriptionRequest::new(&audio_path).with_model("whisper-1");
    assert_eq!(openai.transcribe(&request).await.unwrap(), "Hallo Welt.");

    let (url, _) = spawn_http_mock(MockHttpResponse::ok_text(" Hallo Welt.\n")).await;
    let groq = GroqProvider::with_base_url(client.clone(), url, "gsk-test").unwrap();
    let request = TranscriptionRequest::new(&audio_path);
    assert_eq!(groq.transcribe(&request).await.unwrap(), "Hallo Welt.");

    let (url, _) = spawn_http_mock(MockHttpResponse::ok_json(r#"{"text":" Hallo Welt.\n"}"#)).await;
    let own_server = OpenAiCompatibleProvider::new(client, url, None, None).unwrap();
    assert_eq!(
        own_server.transcribe(&request).await.unwrap(),
        "Hallo Welt."
    );
}

#[tokio::test]
async fn openai_whisper1_passes_srt_through_and_omits_auto_language() {
    let srt_payload = "1\n00:00:00,000 --> 00:00:01,500\nHallo Welt\n";
    let (base_url, req_rx) = spawn_http_mock(MockHttpResponse::ok_text(srt_payload)).await;
    let (_dir, audio_path) = write_temp_audio("mp3", b"ID3-fake-mp3");
    let client = build_http_client().unwrap();
    let provider = OpenAiProvider::with_base_url(client.clone(), base_url, "sk-test").unwrap();

    let req = TranscriptionRequest::new(&audio_path)
        .with_model("whisper-1")
        .with_language("auto")
        .with_response_format(ResponseFormat::Srt);
    let out = provider.transcribe(&req).await.unwrap();
    assert_eq!(out, srt_payload);

    let captured = req_rx.await.unwrap();
    let body_text = captured.body_text();
    assert!(body_text.contains("name=\"response_format\"\r\n\r\nsrt"));
    assert!(!body_text.contains("name=\"language\""));
}

#[tokio::test]
async fn deepgram_rest_streams_raw_audio_with_token_auth_and_keyterms() {
    let dg_json =
        r#"{"results":{"channels":[{"alternatives":[{"transcript":"PulseScribe läuft"}]}]}}"#;
    let (base_url, req_rx) = spawn_http_mock(MockHttpResponse::ok_json(dg_json)).await;
    let payload = b"deepgram-raw-wav-stream";
    let (_dir, audio_path) = write_temp_audio("wav", payload);
    let client = build_http_client().unwrap();
    let provider = DeepgramRestProvider::with_base_url(client, base_url, "dg-token-xyz").unwrap();

    let req = TranscriptionRequest::new(&audio_path)
        .with_language("auto")
        .with_keywords(vec!["PulseScribe".to_string(), "Rust".to_string()]);
    let transcript = provider.transcribe(&req).await.unwrap();
    assert_eq!(transcript, "PulseScribe läuft");

    let captured = req_rx.await.unwrap();
    assert_eq!(captured.method, "POST");
    assert!(captured.target.starts_with("/v1/listen?"));
    assert!(captured.target.contains("detect_language=true"));
    assert!(captured.target.contains("keyterm=PulseScribe"));
    assert!(captured.target.contains("keyterm=Rust"));
    assert_eq!(captured.header("authorization"), Some("Token dg-token-xyz"));
    assert_eq!(captured.header("content-type"), Some("audio/wav"));
    assert_eq!(captured.body, payload);
}

#[tokio::test]
async fn openai_compatible_transcribes_with_placeholder_key_and_lists_deduped_models() {
    let (base_url, req_rx) = spawn_http_mock(MockHttpResponse::ok_json(
        r#"{"text":"Lokal vom LAN-Server"}"#,
    ))
    .await;
    let (_dir, audio_path) = write_temp_audio("flac", b"fLaC-fake");
    let client = build_http_client().unwrap();
    let provider = OpenAiCompatibleProvider::new(
        client.clone(),
        base_url,
        None,
        Some("faster-whisper-large-v3".to_string()),
    )
    .unwrap();

    let transcript = provider
        .transcribe(&TranscriptionRequest::new(&audio_path))
        .await
        .unwrap();
    assert_eq!(transcript, "Lokal vom LAN-Server");

    let captured = req_rx.await.unwrap();
    assert_eq!(captured.header("authorization"), Some("Bearer not-needed"));
    let body_text = captured.body_text();
    assert!(body_text.contains("name=\"model\"\r\n\r\nfaster-whisper-large-v3"));
    assert!(body_text.contains("name=\"response_format\"\r\n\r\njson"));
    assert!(!body_text.contains("name=\"prompt\""));

    let (prompt_url, prompt_rx) = spawn_http_mock(MockHttpResponse::ok_json(
        r#"{"text":"PulseScribe und TATEX"}"#,
    ))
    .await;
    let prompt_provider = OpenAiCompatibleProvider::new(
        client.clone(),
        prompt_url,
        None,
        Some("qwen3-asr-0.6b".to_string()),
    )
    .unwrap();
    let prompt_transcript = prompt_provider
        .transcribe(&TranscriptionRequest::new(&audio_path).with_keywords(vec![
            "PulseScribe".to_string(),
            "pulsescribe".to_string(),
            "TATEX GmbH".to_string(),
            "Kliebhan".to_string(),
        ]))
        .await
        .unwrap();
    assert_eq!(prompt_transcript, "PulseScribe und TATEX");
    let prompt_captured = prompt_rx.await.unwrap();
    let prompt_body = prompt_captured.body_text();
    assert!(prompt_body.contains("name=\"model\"\r\n\r\nqwen3-asr-0.6b"));
    assert!(prompt_body.contains("name=\"prompt\"\r\n\r\nPulseScribe, TATEX GmbH, Kliebhan"));

    let (models_url, models_rx) = spawn_http_mock(MockHttpResponse::ok_json(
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
    assert_eq!(models_req.header("authorization"), Some("Bearer lan-key"));

    // Tolerate custom servers that return JSON body without application/json Content-Type.
    let (plain_json_url, _) =
        spawn_http_mock(MockHttpResponse::ok_text(r#"{"text":"Ohne JSON-Header"}"#)).await;
    let plain_provider = OpenAiCompatibleProvider::new(client, plain_json_url, None, None).unwrap();
    let plain_transcript = plain_provider
        .transcribe(&TranscriptionRequest::new(&audio_path))
        .await
        .unwrap();
    assert_eq!(plain_transcript, "Ohne JSON-Header");
}

#[tokio::test]
async fn api_error_status_returns_typed_error() {
    let (err_url, _) = spawn_http_mock(MockHttpResponse::error(
        401,
        r#"{"error":{"message":"Invalid API key"}}"#,
    ))
    .await;
    let (_dir, audio_path) = write_temp_audio("wav", b"data");
    let client = build_http_client().unwrap();
    let provider = GroqProvider::with_base_url(client.clone(), err_url, "bad-key").unwrap();

    let err = provider
        .transcribe(&TranscriptionRequest::new(&audio_path))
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
}

#[tokio::test]
async fn openai_compatible_retries_http_503_until_success_and_reuploads_audio() {
    let payload = b"RIFF-retry-audio-payload";
    let (_dir, audio_path) = write_temp_audio("wav", payload);
    let (base_url, captured, handle) = spawn_http_sequence_mock(vec![
        MockHttpResponse::error(503, r#"{"error":{"message":"Whisper is busy"}}"#),
        MockHttpResponse::error(503, r#"{"error":{"message":"Whisper is busy"}}"#),
        MockHttpResponse::ok_json(r#"{"text":"Erfolg nach Retry"}"#),
    ])
    .await;

    let client = build_http_client().unwrap();
    let provider =
        OpenAiCompatibleProvider::new(client, base_url, None, Some("parakeet-ultra".to_string()))
            .unwrap()
            .with_retry_delays(vec![Duration::from_millis(5), Duration::from_millis(5)]);

    let transcript = provider
        .transcribe(&TranscriptionRequest::new(&audio_path))
        .await
        .unwrap();
    let _ = handle.await;

    assert_eq!(transcript, "Erfolg nach Retry");
    let requests = captured.lock().unwrap();
    assert_eq!(requests.len(), 3);
    for req in requests.iter() {
        assert_eq!(req.method, "POST");
        assert_eq!(req.target, "/v1/audio/transcriptions");
        let body = req.body_text();
        assert!(body.contains("RIFF-retry-audio-payload"));
        assert!(body.contains("name=\"model\"\r\n\r\nparakeet-ultra"));
    }
}

#[tokio::test]
async fn openai_compatible_stops_retrying_http_503_after_bounded_attempts() {
    let (_dir, audio_path) = write_temp_audio("wav", b"RIFF-busy");
    let (base_url, captured, handle) = spawn_http_sequence_mock(vec![
        MockHttpResponse::error(503, r#"{"error":{"message":"busy 1"}}"#),
        MockHttpResponse::error(503, r#"{"error":{"message":"busy 2"}}"#),
        MockHttpResponse::error(503, r#"{"error":{"message":"busy 3"}}"#),
        MockHttpResponse::ok_json(r#"{"text":"should not be reached"}"#),
    ])
    .await;

    let client = build_http_client().unwrap();
    let provider = OpenAiCompatibleProvider::new(client, base_url, None, None)
        .unwrap()
        .with_retry_delays(vec![Duration::from_millis(5), Duration::from_millis(5)]);

    let err = provider
        .transcribe(&TranscriptionRequest::new(&audio_path))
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
    let (_dir, audio_path) = write_temp_audio("wav", b"RIFF-err");
    let client = build_http_client().unwrap();

    for status in [401_u16, 422, 500] {
        let (base_url, captured, handle) = spawn_http_sequence_mock(vec![
            MockHttpResponse::error(status, r#"{"error":{"message":"hard failure"}}"#),
            MockHttpResponse::ok_json(r#"{"text":"should not retry"}"#),
        ])
        .await;

        let provider = OpenAiCompatibleProvider::new(client.clone(), base_url, None, None)
            .unwrap()
            .with_retry_delays(vec![Duration::from_millis(5), Duration::from_millis(5)]);

        let err = provider
            .transcribe(&TranscriptionRequest::new(&audio_path))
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
