use std::future::Future;
use std::sync::Arc;
use std::time::{Duration, Instant};

use bytes::Bytes;
use futures_util::{SinkExt, StreamExt};
use pulsescribe_providers::{
    DeepgramStreamClient, DeepgramStreamConfig, DeepgramStreamEvent, DeepgramStreamTimeouts,
    ProviderError,
};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, Mutex};
use tokio_tungstenite::tungstenite::handshake::server::{Request, Response};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{accept_hdr_async, WebSocketStream};

#[derive(Debug, Clone)]
struct HandshakeCapture {
    authorization: Option<String>,
}

fn results_json(transcript: &str, is_final: bool, from_finalize: bool) -> String {
    serde_json::json!({
        "type": "Results",
        "is_final": is_final,
        "from_finalize": from_finalize,
        "channel": { "alternatives": [{ "transcript": transcript }] },
    })
    .to_string()
}

async fn spawn_ws_server<F, Fut>(
    handler: F,
) -> (
    String,
    Arc<Mutex<Option<HandshakeCapture>>>,
    tokio::task::JoinHandle<()>,
)
where
    F: FnOnce(WebSocketStream<TcpStream>) -> Fut + Send + 'static,
    Fut: Future<Output = ()> + Send + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let capture = Arc::new(Mutex::new(None));
    let capture_bg = Arc::clone(&capture);

    let join = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut captured = None;
        #[expect(
            clippy::result_large_err,
            reason = "tungstenite Callback requires Result<Response, ErrorResponse>"
        )]
        let ws = accept_hdr_async(stream, |req: &Request, resp: Response| {
            captured = Some(HandshakeCapture {
                authorization: req
                    .headers()
                    .get("authorization")
                    .and_then(|v| v.to_str().ok())
                    .map(ToOwned::to_owned),
            });
            Ok(resp)
        })
        .await
        .unwrap();
        *capture_bg.lock().await = captured;
        handler(ws).await;
    });

    (format!("ws://{addr}/v1/listen"), capture, join)
}

fn fast_timeouts() -> DeepgramStreamTimeouts {
    DeepgramStreamTimeouts {
        connect: Duration::from_secs(2),
        send_media: Duration::from_secs(2),
        finalize: Duration::from_millis(500),
        empty_finalize_grace: Duration::from_millis(200),
        tail_padding: Duration::from_millis(50),
        finalize_send: Duration::from_millis(300),
        close_stream_send: Duration::from_millis(300),
        close: Duration::from_millis(200),
        keepalive_interval: Duration::from_millis(40),
        keepalive_send: Duration::from_millis(300),
    }
}

#[tokio::test]
async fn streaming_session_sends_pcm_tail_padding_finalize_and_close_stream() {
    let observed_controls = Arc::new(Mutex::new(Vec::<String>::new()));
    let observed_audio_bytes = Arc::new(Mutex::new(0usize));
    let controls_bg = Arc::clone(&observed_controls);
    let bytes_bg = Arc::clone(&observed_audio_bytes);

    let (ws_url, capture, server) = spawn_ws_server(move |mut ws| async move {
        let mut sent_initial = false;
        while let Some(Ok(msg)) = ws.next().await {
            match msg {
                Message::Binary(data) => {
                    *bytes_bg.lock().await += data.len();
                    if !sent_initial {
                        sent_initial = true;
                        ws.send(Message::text(results_json("Hallo", false, false)))
                            .await
                            .unwrap();
                        ws.send(Message::text(results_json("Hallo", true, false)))
                            .await
                            .unwrap();
                    }
                }
                Message::Text(text) => {
                    controls_bg.lock().await.push(text.to_string());
                    if text.contains("Finalize") {
                        ws.send(Message::text(results_json("Welt.", true, true)))
                            .await
                            .unwrap();
                    } else if text.contains("CloseStream") {
                        let _ = ws.close(None).await;
                        break;
                    }
                }
                Message::Close(_) => break,
                _ => {}
            }
        }
    })
    .await;

    let client = DeepgramStreamClient::with_ws_url(&ws_url, "dg-stream-key").unwrap();
    let config = DeepgramStreamConfig::default()
        .with_model("nova-3")
        .with_language("auto")
        .with_keywords(vec!["PulseScribe".to_string()])
        .with_timeouts(fast_timeouts());

    let (audio_tx, audio_rx) = mpsc::channel(4);
    let (event_tx, mut event_rx) = mpsc::channel(8);

    audio_tx.send(Bytes::from(vec![1u8; 3_200])).await.unwrap();
    drop(audio_tx);

    let result = client
        .transcribe_stream(&config, audio_rx, Some(event_tx))
        .await
        .unwrap();
    server.await.unwrap();

    assert_eq!(result.transcript, "Hallo Welt.");
    assert!(!result.used_prewarmed_connection);
    assert!(!result.used_interim_fallback);
    assert!(result.finalize_acknowledged);
    // 3200 PCM bytes + 50ms linear16 16kHz mono silence (1600 bytes) = 4800 bytes
    assert_eq!(result.bytes_sent, 4_800);
    assert_eq!(*observed_audio_bytes.lock().await, 4_800);
    assert_eq!(
        *observed_controls.lock().await,
        vec![r#"{"type":"Finalize"}"#, r#"{"type":"CloseStream"}"#]
    );

    let handshake = capture.lock().await.clone().unwrap();
    assert_eq!(
        handshake.authorization.as_deref(),
        Some("Token dg-stream-key")
    );

    let mut events = Vec::new();
    while let Ok(ev) = event_rx.try_recv() {
        events.push(ev);
    }
    assert!(events.contains(&DeepgramStreamEvent::Interim("Hallo".to_string())));
    assert!(events.contains(&DeepgramStreamEvent::Final {
        text: "Hallo".to_string(),
        from_finalize: false,
    }));
    assert!(events.contains(&DeepgramStreamEvent::Final {
        text: "Welt.".to_string(),
        from_finalize: true,
    }));
}

#[tokio::test]
async fn empty_finalize_ack_waits_for_late_final_and_exits_grace_early() {
    let (ws_url, _capture, server) = spawn_ws_server(|mut ws| async move {
        while let Some(Ok(msg)) = ws.next().await {
            if let Message::Text(text) = msg {
                if text.contains("Finalize") {
                    ws.send(Message::text(results_json("", true, true)))
                        .await
                        .unwrap();
                    tokio::time::sleep(Duration::from_millis(40)).await;
                    ws.send(Message::text(results_json("Spätes Wort.", true, false)))
                        .await
                        .unwrap();
                } else if text.contains("CloseStream") {
                    let _ = ws.close(None).await;
                    break;
                }
            }
        }
    })
    .await;

    let mut timeouts = fast_timeouts();
    timeouts.tail_padding = Duration::ZERO;
    timeouts.empty_finalize_grace = Duration::from_secs(2);

    let client = DeepgramStreamClient::with_ws_url(&ws_url, "dg-key").unwrap();
    let config = DeepgramStreamConfig::default().with_timeouts(timeouts);

    let (audio_tx, audio_rx) = mpsc::channel(2);
    audio_tx
        .send(Bytes::from_static(&[0, 1, 2, 3]))
        .await
        .unwrap();
    drop(audio_tx);

    let started = Instant::now();
    let result = client
        .transcribe_stream(&config, audio_rx, None)
        .await
        .unwrap();
    let elapsed = started.elapsed();
    server.await.unwrap();

    assert_eq!(result.transcript, "Spätes Wort.");
    assert!(result.finalize_acknowledged);
    assert!(
        elapsed < Duration::from_millis(600),
        "empty-finalize grace did not exit early: {elapsed:?}"
    );
}

#[tokio::test]
async fn falls_back_to_last_interim_transcript_when_no_final_arrives() {
    let (ws_url, _capture, server) = spawn_ws_server(|mut ws| async move {
        let mut sent = false;
        while let Some(Ok(msg)) = ws.next().await {
            match msg {
                Message::Binary(_) if !sent => {
                    sent = true;
                    ws.send(Message::text(results_json("Kurz", false, false)))
                        .await
                        .unwrap();
                }
                Message::Text(text) if text.contains("Finalize") => {
                    ws.send(Message::text(results_json("", true, true)))
                        .await
                        .unwrap();
                }
                Message::Text(text) if text.contains("CloseStream") => {
                    let _ = ws.close(None).await;
                    break;
                }
                _ => {}
            }
        }
    })
    .await;

    let mut timeouts = fast_timeouts();
    timeouts.tail_padding = Duration::ZERO;
    timeouts.empty_finalize_grace = Duration::from_millis(40);

    let client = DeepgramStreamClient::with_ws_url(&ws_url, "dg-key").unwrap();
    let config = DeepgramStreamConfig::default().with_timeouts(timeouts);

    let (audio_tx, audio_rx) = mpsc::channel(2);
    audio_tx
        .send(Bytes::from_static(&[1, 2, 3, 4]))
        .await
        .unwrap();
    drop(audio_tx);

    let result = client
        .transcribe_stream(&config, audio_rx, None)
        .await
        .unwrap();
    server.await.unwrap();

    assert_eq!(result.transcript, "Kurz");
    assert!(result.used_interim_fallback);
}

#[tokio::test]
async fn unresponsive_close_handshake_is_bounded_by_adr001_close_timeout() {
    let (release_tx, release_rx) = tokio::sync::oneshot::channel::<()>();

    let (ws_url, _capture, server) = spawn_ws_server(move |mut ws| async move {
        let mut release = Some(release_rx);
        while let Some(Ok(msg)) = ws.next().await {
            if let Message::Text(text) = msg {
                if text.contains("Finalize") {
                    ws.send(Message::text(results_json("Schnell fertig", true, true)))
                        .await
                        .unwrap();
                } else if text.contains("CloseStream") {
                    // Deliberately stall and never send a WebSocket Close reply.
                    if let Some(rx) = release.take() {
                        let _ = rx.await;
                    }
                    break;
                }
            }
        }
    })
    .await;

    let mut timeouts = fast_timeouts();
    timeouts.tail_padding = Duration::ZERO;
    timeouts.close = Duration::from_millis(120);

    let client = DeepgramStreamClient::with_ws_url(&ws_url, "dg-key").unwrap();
    let config = DeepgramStreamConfig::default().with_timeouts(timeouts);

    let (audio_tx, audio_rx) = mpsc::channel(2);
    audio_tx.send(Bytes::from_static(&[0, 1])).await.unwrap();
    drop(audio_tx);

    let started = Instant::now();
    let result = client
        .transcribe_stream(&config, audio_rx, None)
        .await
        .unwrap();
    let elapsed = started.elapsed();

    let _ = release_tx.send(());
    server.await.unwrap();

    assert_eq!(result.transcript, "Schnell fertig");
    assert!(
        elapsed < Duration::from_millis(600),
        "close handshake hung past bounded ADR-001 close_timeout: {elapsed:?}"
    );
}

#[tokio::test]
async fn server_error_frame_returns_websocket_error_without_waiting_for_finalize() {
    let (ws_url, _capture, server) = spawn_ws_server(|mut ws| async move {
        if let Some(Ok(_)) = ws.next().await {
            let err =
                r#"{"type":"Error","err_code":"INVALID_AUTH","err_msg":"Invalid credentials"}"#;
            let _ = ws.send(Message::text(err)).await;
        }
    })
    .await;

    let client = DeepgramStreamClient::with_ws_url(&ws_url, "bad-key").unwrap();
    let config = DeepgramStreamConfig::default().with_timeouts(fast_timeouts());

    let (audio_tx, audio_rx) = mpsc::channel(2);
    audio_tx.send(Bytes::from_static(&[1, 2])).await.unwrap();
    drop(audio_tx);

    let err = client
        .transcribe_stream(&config, audio_rx, None)
        .await
        .unwrap_err();
    server.await.unwrap();

    match err {
        ProviderError::WebSocket { provider, detail } => {
            assert_eq!(provider, "deepgram");
            assert!(detail.contains("INVALID_AUTH"));
            assert!(detail.contains("Invalid credentials"));
        }
        other => panic!("expected ProviderError::WebSocket, got {other:?}"),
    }
}

#[tokio::test]
async fn http_error_handshake_maps_to_api_status() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut buf = [0u8; 2048];
        let _ = socket.read(&mut buf).await;
        let body = r#"{"err_code":"INVALID_AUTH","err_msg":"Invalid credentials"}"#;
        let resp = format!(
            "HTTP/1.1 401 Unauthorized\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let _ = socket.write_all(resp.as_bytes()).await;
        let _ = socket.shutdown().await;
    });

    let client =
        DeepgramStreamClient::with_ws_url(format!("ws://{addr}/v1/listen"), "bad-key").unwrap();
    let config = DeepgramStreamConfig::default().with_timeouts(fast_timeouts());
    let (_audio_tx, audio_rx) = mpsc::channel(2);

    let err = client
        .transcribe_stream(&config, audio_rx, None)
        .await
        .unwrap_err();
    server.await.unwrap();

    match err {
        ProviderError::ApiStatus {
            provider,
            status,
            body,
        } => {
            assert_eq!(provider, "deepgram");
            assert_eq!(status, 401);
            assert!(body.contains("INVALID_AUTH"));
        }
        other => panic!("expected ProviderError::ApiStatus, got {other:?}"),
    }
}

#[tokio::test]
async fn close_drain_captures_final_results_sent_after_close_stream() {
    let (ws_url, _capture, server) = spawn_ws_server(|mut ws| async move {
        while let Some(Ok(msg)) = ws.next().await {
            if let Message::Text(text) = msg {
                if text.contains("Finalize") {
                    // Simulate Finalize timeout: do not reply until CloseStream arrives.
                    continue;
                }
                if text.contains("CloseStream") {
                    ws.send(Message::text(results_json(
                        "Nach CloseStream geliefert.",
                        true,
                        false,
                    )))
                    .await
                    .unwrap();
                    let _ = ws.close(None).await;
                    break;
                }
            }
        }
    })
    .await;

    let mut timeouts = fast_timeouts();
    timeouts.tail_padding = Duration::ZERO;
    timeouts.finalize = Duration::from_millis(60);
    timeouts.close = Duration::from_millis(300);

    let client = DeepgramStreamClient::with_ws_url(&ws_url, "dg-key").unwrap();
    let config = DeepgramStreamConfig::default().with_timeouts(timeouts);

    let (audio_tx, audio_rx) = mpsc::channel(2);
    let (event_tx, mut event_rx) = mpsc::channel(8);
    audio_tx
        .send(Bytes::from_static(&[1, 2, 3, 4]))
        .await
        .unwrap();
    drop(audio_tx);

    let result = client
        .transcribe_stream(&config, audio_rx, Some(event_tx))
        .await
        .unwrap();
    server.await.unwrap();

    assert_eq!(result.transcript, "Nach CloseStream geliefert.");
    assert!(!result.used_interim_fallback);
    assert!(!result.finalize_acknowledged);

    let mut events = Vec::new();
    while let Ok(ev) = event_rx.try_recv() {
        events.push(ev);
    }
    assert!(events.contains(&DeepgramStreamEvent::Final {
        text: "Nach CloseStream geliefert.".to_string(),
        from_finalize: false,
    }));
}

#[tokio::test]
async fn mid_audio_transport_error_after_partial_final_fails_instead_of_truncating() {
    use tokio::io::AsyncWriteExt;

    let (partial_sent_tx, partial_sent_rx) = tokio::sync::oneshot::channel::<()>();
    let (ws_url, _capture, server) = spawn_ws_server(move |mut ws| async move {
        if let Some(Ok(Message::Binary(_))) = ws.next().await {
            ws.send(Message::text(results_json("Erster Teil", true, false)))
                .await
                .unwrap();
            let _ = partial_sent_tx.send(());
            // Inject a corrupt WebSocket frame (invalid reserved opcode) to trigger a transport
            // error while the client is still streaming audio (`audio_open == true`).
            let _ = ws.get_mut().write_all(&[0x8f, 0x00]).await;
            let _ = ws.get_mut().flush().await;
            let _ = ws.get_mut().shutdown().await;
        }
    })
    .await;

    let client = DeepgramStreamClient::with_ws_url(&ws_url, "dg-key").unwrap();
    let config = DeepgramStreamConfig::default().with_timeouts(fast_timeouts());

    let (audio_tx, audio_rx) = mpsc::channel(4);
    audio_tx.send(Bytes::from(vec![1u8; 640])).await.unwrap();

    // Keep `audio_tx` open until after the server injects the mid-stream transport failure.
    let sender = tokio::spawn(async move {
        let _ = partial_sent_rx.await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        let _ = audio_tx.send(Bytes::from(vec![2u8; 640])).await;
        drop(audio_tx);
    });

    let err = client
        .transcribe_stream(&config, audio_rx, None)
        .await
        .unwrap_err();
    let _ = sender.await;
    server.await.unwrap();

    assert!(
        matches!(
            err,
            ProviderError::WebSocket {
                provider: "deepgram",
                ..
            }
        ),
        "expected transport error on mid-audio disconnect, got {err:?}"
    );
}

#[tokio::test]
async fn post_audio_teardown_error_still_preserves_final_transcript() {
    use tokio::io::AsyncWriteExt;

    let (ws_url, _capture, server) = spawn_ws_server(|mut ws| async move {
        while let Some(Ok(msg)) = ws.next().await {
            if let Message::Text(text) = msg {
                if text.contains("Finalize") {
                    ws.send(Message::text(results_json(
                        "Alles vollständig.",
                        true,
                        true,
                    )))
                    .await
                    .unwrap();
                    // Corrupt teardown after all user audio and Finalize were processed.
                    let _ = ws.get_mut().write_all(&[0x8f, 0x00]).await;
                    let _ = ws.get_mut().flush().await;
                    let _ = ws.get_mut().shutdown().await;
                    break;
                }
            }
        }
    })
    .await;

    let mut timeouts = fast_timeouts();
    timeouts.tail_padding = Duration::ZERO;
    let client = DeepgramStreamClient::with_ws_url(&ws_url, "dg-key").unwrap();
    let config = DeepgramStreamConfig::default().with_timeouts(timeouts);

    let (audio_tx, audio_rx) = mpsc::channel(2);
    audio_tx.send(Bytes::from(vec![1u8; 640])).await.unwrap();
    drop(audio_tx);

    let result = client
        .transcribe_stream(&config, audio_rx, None)
        .await
        .unwrap();
    server.await.unwrap();

    assert_eq!(result.transcript, "Alles vollständig.");
}

/// Feed one PCM chunk, close the audio channel, and run a session with short timeouts.
async fn run_single_chunk_session(
    ws_url: &str,
) -> Result<pulsescribe_providers::DeepgramStreamResult, ProviderError> {
    let mut timeouts = fast_timeouts();
    timeouts.finalize = Duration::from_millis(80);
    let client = DeepgramStreamClient::with_ws_url(ws_url, "dg-key").unwrap();
    let config = DeepgramStreamConfig::default().with_timeouts(timeouts);
    let (audio_tx, audio_rx) = mpsc::channel(2);
    audio_tx.send(Bytes::from(vec![1u8; 640])).await.unwrap();
    drop(audio_tx);
    client.transcribe_stream(&config, audio_rx, None).await
}

#[tokio::test]
async fn clean_server_close_before_all_audio_was_sent_fails_instead_of_truncating() {
    for partial in [Some("Erster Teil"), None] {
        let (ws_url, _capture, server) = spawn_ws_server(move |mut ws| async move {
            if let Some(Ok(Message::Binary(_))) = ws.next().await {
                if let Some(text) = partial {
                    ws.send(Message::text(results_json(text, true, false)))
                        .await
                        .unwrap();
                }
                let _ = ws.close(None).await;
            }
        })
        .await;

        let client = DeepgramStreamClient::with_ws_url(&ws_url, "dg-key").unwrap();
        let config = DeepgramStreamConfig::default().with_timeouts(fast_timeouts());
        let (audio_tx, audio_rx) = mpsc::channel(4);
        audio_tx.send(Bytes::from(vec![1u8; 640])).await.unwrap();

        // `audio_tx` stays open: more speech is still waiting to be sent.
        let result = client.transcribe_stream(&config, audio_rx, None).await;
        drop(audio_tx);
        server.await.unwrap();

        assert!(
            matches!(result, Err(ProviderError::WebSocket { .. })),
            "partial={partial:?}: {result:?}"
        );
    }
}

#[tokio::test]
async fn unfinalized_trailing_interim_is_kept_when_finalize_is_never_acknowledged() {
    let (ws_url, _capture, server) = spawn_ws_server(|mut ws| async move {
        let mut sent = false;
        while let Some(Ok(msg)) = ws.next().await {
            match msg {
                Message::Binary(_) if !sent => {
                    sent = true;
                    for (text, is_final) in [
                        ("Erster", false),
                        ("Erster Satz.", true),
                        ("Zweiter Satz.", false),
                    ] {
                        ws.send(Message::text(results_json(text, is_final, false)))
                            .await
                            .unwrap();
                    }
                }
                Message::Text(text) if text.contains("CloseStream") => break,
                _ => {}
            }
        }
    })
    .await;

    let result = run_single_chunk_session(&ws_url).await.unwrap();
    server.await.unwrap();

    assert_eq!(result.transcript, "Erster Satz. Zweiter Satz.");
    assert!(result.used_interim_fallback);
    assert!(!result.finalize_acknowledged);
}

#[tokio::test]
async fn unanswered_audio_is_an_error_but_confirmed_silence_is_not() {
    // Dead connection: audio and Finalize vanish without any reply.
    let (ws_url, _capture, server) = spawn_ws_server(|ws| async move {
        let _open_but_unread = ws;
        std::future::pending::<()>().await;
    })
    .await;
    let result = run_single_chunk_session(&ws_url).await;
    server.abort();
    assert!(
        matches!(result, Err(ProviderError::WebSocket { .. })),
        "{result:?}"
    );

    // Server closes after Finalize without delivering any result.
    let (ws_url, _capture, server) = spawn_ws_server(|mut ws| async move {
        while let Some(Ok(msg)) = ws.next().await {
            if matches!(&msg, Message::Text(text) if text.contains("Finalize")) {
                let _ = ws.close(None).await;
                break;
            }
        }
    })
    .await;
    let result = run_single_chunk_session(&ws_url).await;
    server.await.unwrap();
    assert!(
        matches!(result, Err(ProviderError::WebSocket { .. })),
        "{result:?}"
    );

    // Deepgram does not guarantee a `from_finalize` reply; its Metadata frame after CloseStream
    // still proves that the audio was processed and contained no speech.
    let (ws_url, _capture, server) = spawn_ws_server(|mut ws| async move {
        while let Some(Ok(msg)) = ws.next().await {
            if matches!(&msg, Message::Text(text) if text.contains("CloseStream")) {
                let _ = ws
                    .send(Message::text(r#"{"type":"Metadata","duration":0.1}"#))
                    .await;
                let _ = ws.close(None).await;
                break;
            }
        }
    })
    .await;
    let silent = run_single_chunk_session(&ws_url).await.unwrap();
    server.await.unwrap();
    assert_eq!(silent.transcript, "");
}
