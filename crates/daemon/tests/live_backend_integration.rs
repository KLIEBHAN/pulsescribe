//! Integration tests for [`LiveDictationBackend`] wired into [`DaemonRuntime`].
//!
//! Uses deterministic synthetic PCM audio sources and local loopback mock HTTP/WebSocket servers
//! so the full audio -> resample -> provider -> LLM refinement -> delivery pipeline runs without
//! microphone hardware, API keys, or external network access.

use std::collections::VecDeque;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use futures_util::{SinkExt, StreamExt};
use pulsescribe_audio::AudioError;
use pulsescribe_core::transcript_delivery::RefineFailure;
use pulsescribe_core::{
    AppState, DaemonErrorCode, DaemonStatusError, FilePasteResult, HistoryStore, PreferencesStore,
    TranscriptClipboardBackend,
};
use pulsescribe_daemon::{
    AudioSource, AudioSourceFactory, DaemonConfig, DaemonEvent, DaemonMode, DaemonPlatform,
    DaemonRuntime, DaemonRuntimeOptions, LiveDictationBackend, LocalPreloadObserver,
    LocalTranscriber, LocalTranscriptionRequest, NoopHotkeyBackend, ProviderEndpoints,
    RecordingMode,
};
use pulsescribe_local_asr::{
    resolve_model_spec, DownloadProgress, LocalAsrError, LocalStreamingSession, ModelCache,
    ModelDownloader, ModelSpec,
};
use pulsescribe_platform::{
    AppDetector, MicrophonePermissionStatus, NoopSoundPlayer, PermissionsChecker, PlatformKind,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::broadcast;
use tokio_tungstenite::accept_async;
use tokio_tungstenite::tungstenite::Message;

static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(tag: &str) -> Self {
        let seq = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "pulsescribe-live-e2e-{tag}-{}-{nanos}-{seq}",
            std::process::id()
        ));
        fs::create_dir_all(&path).unwrap();
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

type SharedClipboard = Arc<Mutex<dyn TranscriptClipboardBackend + Send>>;

struct RecordingClipboard {
    pasted: Arc<Mutex<Vec<String>>>,
}

impl RecordingClipboard {
    fn create() -> (Arc<Mutex<Vec<String>>>, SharedClipboard) {
        let pasted = Arc::new(Mutex::new(Vec::new()));
        let backend: SharedClipboard = Arc::new(Mutex::new(Self {
            pasted: Arc::clone(&pasted),
        }));
        (pasted, backend)
    }
}

impl TranscriptClipboardBackend for RecordingClipboard {
    fn paste_transcript(&mut self, text: &str) -> bool {
        self.pasted.lock().unwrap().push(text.to_owned());
        true
    }

    fn copy_transcript(&mut self, _text: &str) -> bool {
        true
    }
}

struct StaticAppDetector {
    app_id: Option<String>,
    app_label: Option<String>,
}

impl AppDetector for StaticAppDetector {
    fn frontmost_app(&self) -> Option<String> {
        self.app_id.clone()
    }

    fn frontmost_app_label(&self) -> Option<String> {
        self.app_label.clone()
    }
}

struct StaticPermissions {
    mic: MicrophonePermissionStatus,
}

impl PermissionsChecker for StaticPermissions {
    fn microphone_status(&self) -> MicrophonePermissionStatus {
        self.mic
    }

    fn has_accessibility(&self) -> bool {
        true
    }

    fn has_input_monitoring(&self) -> bool {
        true
    }
}

struct SyntheticAudioSource {
    sample_rate: u32,
    chunks: VecDeque<Vec<f32>>,
    last_rms: f32,
    dropped_counter: Arc<AtomicUsize>,
}

impl AudioSource for SyntheticAudioSource {
    fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    fn drain_into(&mut self, out: &mut Vec<f32>) -> usize {
        match self.chunks.pop_front() {
            Some(chunk) => {
                let len = chunk.len();
                self.last_rms = 0.25;
                out.extend_from_slice(&chunk);
                len
            }
            None => 0,
        }
    }

    fn latest_rms(&self) -> f32 {
        self.last_rms
    }

    fn take_error(&self) -> Option<String> {
        None
    }
}

impl Drop for SyntheticAudioSource {
    fn drop(&mut self) {
        self.dropped_counter.fetch_add(1, Ordering::SeqCst);
    }
}

struct SyntheticAudioFactory {
    sample_rate: u32,
    samples_per_chunk: usize,
    chunk_count: usize,
    opened: Arc<AtomicUsize>,
    dropped: Arc<AtomicUsize>,
}

impl SyntheticAudioFactory {
    fn new(sample_rate: u32, samples_per_chunk: usize, chunk_count: usize) -> Self {
        Self {
            sample_rate,
            samples_per_chunk,
            chunk_count,
            opened: Arc::new(AtomicUsize::new(0)),
            dropped: Arc::new(AtomicUsize::new(0)),
        }
    }
}

impl AudioSourceFactory for SyntheticAudioFactory {
    fn open(&self, _device_name: Option<&str>) -> Result<Box<dyn AudioSource>, AudioError> {
        self.opened.fetch_add(1, Ordering::SeqCst);
        let mut chunks = VecDeque::with_capacity(self.chunk_count);
        for _ in 0..self.chunk_count {
            chunks.push_back(vec![0.25_f32; self.samples_per_chunk]);
        }
        Ok(Box::new(SyntheticAudioSource {
            sample_rate: self.sample_rate,
            chunks,
            last_rms: 0.0,
            dropped_counter: Arc::clone(&self.dropped),
        }))
    }
}

struct MockLocalEngine {
    seen_sample_counts: Arc<Mutex<Vec<usize>>>,
    response: String,
}

impl LocalTranscriber for MockLocalEngine {
    fn transcribe(&self, request: LocalTranscriptionRequest) -> Result<String, DaemonStatusError> {
        self.seen_sample_counts
            .lock()
            .unwrap()
            .push(request.samples_16k.len());
        Ok(self.response.clone())
    }
}

async fn next_matching_event<F>(
    rx: &mut broadcast::Receiver<DaemonEvent>,
    predicate: F,
) -> DaemonEvent
where
    F: Fn(&DaemonEvent) -> bool,
{
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match rx.recv().await {
                Ok(ev) if predicate(&ev) => return ev,
                Ok(_) => continue,
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(err) => panic!("event bus closed unexpectedly: {err}"),
            }
        }
    })
    .await
    .expect("timed out waiting for expected daemon event")
}

/// Minimal single-request HTTP/1.1 mock responder returning a fixed JSON body and capturing the
/// raw HTTP request string (draining full `Content-Length` or `Transfer-Encoding: chunked` bodies).
async fn spawn_http_mock(
    response_body: &'static str,
) -> (String, tokio::sync::oneshot::Receiver<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (req_tx, req_rx) = tokio::sync::oneshot::channel();

    tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut buf = Vec::new();
        let mut temp = [0_u8; 4096];

        let header_end = loop {
            let n = socket.read(&mut temp).await.unwrap();
            assert!(n > 0, "connection closed before HTTP headers completed");
            buf.extend_from_slice(&temp[..n]);
            if let Some(pos) = find_header_end(&buf) {
                break pos;
            }
        };

        let headers = String::from_utf8_lossy(&buf[..header_end]).into_owned();
        let mut is_chunked = false;
        let mut content_len = 0_usize;
        for line in headers.split("\r\n").skip(1) {
            if let Some((k, v)) = line.split_once(':') {
                if k.eq_ignore_ascii_case("transfer-encoding")
                    && v.to_ascii_lowercase().contains("chunked")
                {
                    is_chunked = true;
                } else if k.eq_ignore_ascii_case("content-length") {
                    content_len = v.trim().parse::<usize>().unwrap_or(0);
                }
            }
        }

        let body = if is_chunked {
            read_chunked_body(&mut socket, buf[header_end + 4..].to_vec()).await
        } else {
            let mut body = buf[header_end + 4..].to_vec();
            while body.len() < content_len {
                let n = socket.read(&mut temp).await.unwrap();
                if n == 0 {
                    break;
                }
                body.extend_from_slice(&temp[..n]);
            }
            body.truncate(content_len);
            body
        };

        let mut raw_request = headers;
        raw_request.push_str("\r\n\r\n");
        raw_request.push_str(&String::from_utf8_lossy(&body));
        let _ = req_tx.send(raw_request);

        let reply = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            response_body.len(),
            response_body
        );
        let _ = socket.write_all(reply.as_bytes()).await;
        let _ = socket.flush().await;
        let _ = socket.shutdown().await;
        let mut drain = [0_u8; 64];
        let _ = tokio::time::timeout(Duration::from_millis(500), async {
            while matches!(socket.read(&mut drain).await, Ok(n) if n > 0) {}
        })
        .await;
    });

    (format!("http://{addr}/v1"), req_rx)
}

async fn read_until_crlf(
    socket: &mut tokio::net::TcpStream,
    buf: &mut Vec<u8>,
    cursor: usize,
) -> usize {
    let mut tmp = [0_u8; 4096];
    loop {
        if let Some(rel) = buf[cursor..].windows(2).position(|w| w == b"\r\n") {
            return cursor + rel;
        }
        let n = socket.read(&mut tmp).await.unwrap();
        assert!(n > 0, "unexpected EOF reading chunked HTTP body");
        buf.extend_from_slice(&tmp[..n]);
    }
}

async fn read_chunked_body(socket: &mut tokio::net::TcpStream, mut buffered: Vec<u8>) -> Vec<u8> {
    let mut decoded = Vec::new();
    let mut tmp = [0_u8; 4096];
    let mut cursor = 0_usize;

    loop {
        let line_end = read_until_crlf(socket, &mut buffered, cursor).await;
        let size_str = std::str::from_utf8(&buffered[cursor..line_end])
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .trim();
        let chunk_size = usize::from_str_radix(size_str, 16).unwrap();
        cursor = line_end + 2;

        if chunk_size == 0 {
            loop {
                let end = read_until_crlf(socket, &mut buffered, cursor).await;
                let empty = end == cursor;
                cursor = end + 2;
                if empty {
                    break;
                }
            }
            break;
        }

        while buffered.len() < cursor + chunk_size + 2 {
            let n = socket.read(&mut tmp).await.unwrap();
            assert!(n > 0, "unexpected EOF reading chunk payload");
            buffered.extend_from_slice(&tmp[..n]);
        }
        decoded.extend_from_slice(&buffered[cursor..cursor + chunk_size]);
        cursor += chunk_size + 2;
    }

    decoded
}

fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n")
}

#[tokio::test]
async fn batch_openai_plus_groq_refinement_routes_email_context_and_delivers() {
    let dir = TempDir::new("openai-refine");
    let store = Arc::new(PreferencesStore::new(dir.path()));

    let (openai_url, openai_req_rx) = spawn_http_mock(r#"{"text":"ähm hallo welt"}"#).await;
    let (refine_url, refine_req_rx) =
        spawn_http_mock(r#"{"choices":[{"message":{"content":"Hallo Welt."}}]}"#).await;

    let (pasted, clipboard) = RecordingClipboard::create();
    let permissions = Arc::new(StaticPermissions {
        mic: MicrophonePermissionStatus::Authorized,
    });
    let platform = DaemonPlatform {
        sound: Arc::new(NoopSoundPlayer),
        clipboard,
        app_detector: Arc::new(StaticAppDetector {
            app_id: Some("Mail".to_owned()),
            app_label: Some("Apple Mail".to_owned()),
        }),
        permissions: Arc::clone(&permissions) as Arc<dyn PermissionsChecker>,
        hotkeys: Arc::new(NoopHotkeyBackend),
        platform_kind: PlatformKind::current(),
    };

    let audio_factory = Arc::new(SyntheticAudioFactory::new(48_000, 2_880, 1));
    let endpoints = ProviderEndpoints {
        openai_base_url: Some(openai_url),
        refine_base_url: Some(refine_url),
        ..ProviderEndpoints::default()
    };
    let backend = LiveDictationBackend::with_components(
        dir.path(),
        permissions,
        Arc::clone(&audio_factory) as Arc<dyn AudioSourceFactory>,
        None,
        endpoints,
    )
    .unwrap();

    let config = DaemonConfig {
        mode: DaemonMode::OpenAi,
        streaming: false,
        refine: true,
        refine_provider: Some("groq".to_owned()),
        ..DaemonConfig::default()
    }
    .with_provider_env("OPENAI_API_KEY", "sk-mock-openai")
    .with_provider_env("GROQ_API_KEY", "gsk-mock-groq");

    let runtime = DaemonRuntime::spawn(
        store,
        config,
        platform,
        Arc::new(backend.clone()),
        DaemonRuntimeOptions {
            enable_ipc: false,
            enable_reload_watcher: false,
            ..DaemonRuntimeOptions::default()
        },
    )
    .await;
    let handle = runtime.handle();
    let mut events = handle.subscribe();

    handle.start_recording();
    next_matching_event(&mut events, |e| {
        matches!(
            e,
            DaemonEvent::StateChanged {
                state: AppState::Recording,
                ..
            }
        )
    })
    .await;

    handle.stop_recording();

    next_matching_event(&mut events, |e| {
        matches!(
            e,
            DaemonEvent::StateChanged {
                state: AppState::Refining,
                ..
            }
        )
    })
    .await;

    let delivered = next_matching_event(&mut events, |e| {
        matches!(e, DaemonEvent::TranscriptDelivered { .. })
    })
    .await;
    match delivered {
        DaemonEvent::TranscriptDelivered {
            text, target_app, ..
        } => {
            assert_eq!(text, "Hallo Welt.");
            assert_eq!(target_app.as_deref(), Some("Apple Mail"));
        }
        other => panic!("unexpected event: {other:?}"),
    }

    let openai_req = openai_req_rx.await.unwrap();
    assert!(openai_req.starts_with("POST /v1/audio/transcriptions HTTP/1.1"));
    // OpenAI receives recordings as Ogg Opus instead of WAV.
    assert!(openai_req.contains(".ogg\"") && openai_req.contains("audio/ogg"));
    assert!(openai_req.contains("OggS") && openai_req.contains("OpusHead"));
    assert!(!openai_req.contains("RIFF"));

    // Verify `Mail` frontmost app triggered the email refinement prompt.
    let refine_req = refine_req_rx.await.unwrap();
    assert!(refine_req.starts_with("POST /v1/chat/completions HTTP/1.1"));
    assert!(refine_req.contains("E-Mail"));
    assert!(refine_req.contains("hallo welt"));

    assert_eq!(pasted.lock().unwrap().as_slice(), &["Hallo Welt."]);
    assert_eq!(audio_factory.dropped.load(Ordering::SeqCst), 1);

    runtime.shutdown().await;
    backend.shutdown().await;

    let recent = HistoryStore::new(dir.path()).get_recent_transcripts(5);
    assert_eq!(recent.len(), 1);
    assert_eq!(recent[0].text, "Hallo Welt.");
    assert_eq!(recent[0].app.as_deref(), Some("Mail"));
}

#[tokio::test]
async fn deepgram_streaming_forwards_interims_handles_finalize_and_reuses_warm_socket() {
    let dir = TempDir::new("deepgram-stream");
    let store = Arc::new(PreferencesStore::new(dir.path()));

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let ws_url = format!("ws://{addr}/v1/listen");
    let connections = Arc::new(AtomicUsize::new(0));
    let conn_counter = Arc::clone(&connections);

    let server_task = tokio::spawn(async move {
        // Handle up to 3 connections: initial warm-up, re-warm for run 2, and post-run-2 re-warm.
        for turn in 0..3 {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            conn_counter.fetch_add(1, Ordering::SeqCst);
            let mut ws = accept_async(stream).await.unwrap();

            let mut saw_binary = false;
            while let Some(Ok(msg)) = ws.next().await {
                match msg {
                    Message::Binary(bytes) if !bytes.is_empty() => {
                        if !saw_binary {
                            saw_binary = true;
                            let interim = serde_json::json!({
                                "type": "Results",
                                "is_final": false,
                                "from_finalize": false,
                                "channel": { "alternatives": [{ "transcript": format!("teil {turn}") }] }
                            });
                            let _ = ws.send(Message::Text(interim.to_string().into())).await;
                        }
                    }
                    Message::Text(txt) => {
                        if txt.contains("Finalize") {
                            let final_msg = serde_json::json!({
                                "type": "Results",
                                "is_final": true,
                                "from_finalize": true,
                                "channel": { "alternatives": [{ "transcript": format!("fertig {turn}") }] }
                            });
                            let _ = ws.send(Message::Text(final_msg.to_string().into())).await;
                        } else if txt.contains("CloseStream") {
                            let _ = ws.close(None).await;
                            break;
                        }
                    }
                    Message::Close(_) => break,
                    _ => {}
                }
            }
        }
    });

    let (pasted, clipboard) = RecordingClipboard::create();
    let permissions = Arc::new(StaticPermissions {
        mic: MicrophonePermissionStatus::Authorized,
    });
    let platform = DaemonPlatform {
        sound: Arc::new(NoopSoundPlayer),
        clipboard,
        app_detector: Arc::new(StaticAppDetector {
            app_id: None,
            app_label: None,
        }),
        permissions: Arc::clone(&permissions) as Arc<dyn PermissionsChecker>,
        hotkeys: Arc::new(NoopHotkeyBackend),
        platform_kind: PlatformKind::current(),
    };

    let audio_factory = Arc::new(SyntheticAudioFactory::new(16_000, 480, 6));
    let endpoints = ProviderEndpoints {
        deepgram_ws_url: Some(ws_url),
        ..ProviderEndpoints::default()
    };
    let backend = LiveDictationBackend::with_components(
        dir.path(),
        permissions,
        Arc::clone(&audio_factory) as Arc<dyn AudioSourceFactory>,
        None,
        endpoints,
    )
    .unwrap();

    let mut config = DaemonConfig {
        mode: DaemonMode::Deepgram,
        streaming: true,
        deepgram_warm_websocket: true,
        ..DaemonConfig::default()
    }
    .with_provider_env("DEEPGRAM_API_KEY", "dg-mock-key")
    .with_provider_env("PULSESCRIBE_DEEPGRAM_TAIL_PADDING_SECONDS", "0");
    config.timings.done_display_hold = Duration::from_millis(50);

    // Prewarm before first dictation -> connection #1.
    backend.warm_up_deepgram(&config).await.unwrap();
    assert_eq!(connections.load(Ordering::SeqCst), 1);

    let runtime = DaemonRuntime::spawn(
        store,
        config,
        platform,
        Arc::new(backend.clone()),
        DaemonRuntimeOptions {
            enable_ipc: false,
            enable_reload_watcher: false,
            ..DaemonRuntimeOptions::default()
        },
    )
    .await;
    let handle = runtime.handle();
    let mut events = handle.subscribe();

    handle.start_recording();
    next_matching_event(
        &mut events,
        |e| matches!(e, DaemonEvent::InterimText { text, .. } if text == "teil 0"),
    )
    .await;

    handle.stop_recording();
    next_matching_event(
        &mut events,
        |e| matches!(e, DaemonEvent::TranscriptDelivered { text, .. } if text == "fertig 0"),
    )
    .await;

    // Wait for Done -> Idle before running second dictation (uses background re-warmed connection #2).
    next_matching_event(&mut events, |e| {
        matches!(
            e,
            DaemonEvent::StateChanged {
                state: AppState::Idle,
                ..
            }
        )
    })
    .await;

    handle.start_recording();
    next_matching_event(
        &mut events,
        |e| matches!(e, DaemonEvent::InterimText { text, .. } if text == "teil 1"),
    )
    .await;
    handle.stop_recording();
    next_matching_event(
        &mut events,
        |e| matches!(e, DaemonEvent::TranscriptDelivered { text, .. } if text == "fertig 1"),
    )
    .await;

    assert_eq!(pasted.lock().unwrap().as_slice(), &["fertig 0", "fertig 1"]);

    runtime.shutdown().await;
    backend.shutdown().await;
    server_task.abort();
}

#[tokio::test]
async fn local_transcriber_missing_key_mic_permission_and_cancel_paths() {
    let dir = TempDir::new("local-and-errors");

    // 1. Missing API key fast-fails BEFORE opening the microphone.
    {
        let store = Arc::new(PreferencesStore::new(dir.path()));
        let (_, clipboard) = RecordingClipboard::create();
        let audio_factory = Arc::new(SyntheticAudioFactory::new(16_000, 480, 4));
        let permissions = Arc::new(StaticPermissions {
            mic: MicrophonePermissionStatus::Authorized,
        });
        let platform = DaemonPlatform {
            permissions: Arc::clone(&permissions) as Arc<dyn PermissionsChecker>,
            ..DaemonPlatform::noop(clipboard)
        };
        let backend = LiveDictationBackend::with_components(
            dir.path(),
            permissions,
            Arc::clone(&audio_factory) as Arc<dyn AudioSourceFactory>,
            None,
            ProviderEndpoints::default(),
        )
        .unwrap();
        let runtime = DaemonRuntime::spawn(
            store,
            DaemonConfig {
                mode: DaemonMode::OpenAi,
                streaming: false,
                ..DaemonConfig::default()
            },
            platform,
            Arc::new(backend.clone()),
            DaemonRuntimeOptions {
                enable_ipc: false,
                enable_reload_watcher: false,
                ..DaemonRuntimeOptions::default()
            },
        )
        .await;
        let handle = runtime.handle();
        let mut events = handle.subscribe();

        handle.start_recording();
        let err_ev = next_matching_event(&mut events, |e| {
            matches!(
                e,
                DaemonEvent::StateChanged {
                    state: AppState::Error,
                    ..
                }
            )
        })
        .await;
        match err_ev {
            DaemonEvent::StateChanged { error, .. } => {
                assert_eq!(error.unwrap().code, DaemonErrorCode::MissingApiKey);
            }
            other => panic!("unexpected event: {other:?}"),
        }
        assert_eq!(audio_factory.opened.load(Ordering::SeqCst), 0);

        runtime.shutdown().await;
        backend.shutdown().await;
    }

    // 2. Denied microphone permission fails cleanly without opening audio device.
    {
        let store = Arc::new(PreferencesStore::new(dir.path()));
        let (_, clipboard) = RecordingClipboard::create();
        let audio_factory = Arc::new(SyntheticAudioFactory::new(16_000, 480, 4));
        let permissions = Arc::new(StaticPermissions {
            mic: MicrophonePermissionStatus::Denied,
        });
        let platform = DaemonPlatform {
            permissions: Arc::clone(&permissions) as Arc<dyn PermissionsChecker>,
            ..DaemonPlatform::noop(clipboard)
        };
        let backend = LiveDictationBackend::with_components(
            dir.path(),
            permissions,
            Arc::clone(&audio_factory) as Arc<dyn AudioSourceFactory>,
            Some(Arc::new(MockLocalEngine {
                seen_sample_counts: Arc::new(Mutex::new(Vec::new())),
                response: "unused".to_owned(),
            })),
            ProviderEndpoints::default(),
        )
        .unwrap();
        let runtime = DaemonRuntime::spawn(
            store,
            DaemonConfig {
                mode: DaemonMode::Local,
                streaming: false,
                ..DaemonConfig::default()
            },
            platform,
            Arc::new(backend.clone()),
            DaemonRuntimeOptions {
                enable_ipc: false,
                enable_reload_watcher: false,
                ..DaemonRuntimeOptions::default()
            },
        )
        .await;
        let handle = runtime.handle();
        let mut events = handle.subscribe();

        handle.start_recording();
        let err_ev = next_matching_event(&mut events, |e| {
            matches!(
                e,
                DaemonEvent::StateChanged {
                    state: AppState::Error,
                    ..
                }
            )
        })
        .await;
        match err_ev {
            DaemonEvent::StateChanged { error, .. } => {
                assert_eq!(error.unwrap().code, DaemonErrorCode::MicrophonePermission);
            }
            other => panic!("unexpected event: {other:?}"),
        }
        assert_eq!(audio_factory.opened.load(Ordering::SeqCst), 0);

        runtime.shutdown().await;
        backend.shutdown().await;
    }

    // 3. Local mode resamples 48 kHz -> 16 kHz and delegates to LocalTranscriber, plus mid-capture cancel drops mic.
    {
        let store = Arc::new(PreferencesStore::new(dir.path()));
        let (_, clipboard) = RecordingClipboard::create();
        let audio_factory = Arc::new(SyntheticAudioFactory::new(48_000, 2_880, 1));
        let seen_counts = Arc::new(Mutex::new(Vec::new()));
        let permissions = Arc::new(StaticPermissions {
            mic: MicrophonePermissionStatus::Authorized,
        });
        let platform = DaemonPlatform {
            permissions: Arc::clone(&permissions) as Arc<dyn PermissionsChecker>,
            ..DaemonPlatform::noop(clipboard)
        };
        let backend = LiveDictationBackend::with_components(
            dir.path(),
            permissions,
            Arc::clone(&audio_factory) as Arc<dyn AudioSourceFactory>,
            Some(Arc::new(MockLocalEngine {
                seen_sample_counts: Arc::clone(&seen_counts),
                response: "Lokales Transkript".to_owned(),
            })),
            ProviderEndpoints::default(),
        )
        .unwrap();
        let mut config = DaemonConfig {
            mode: DaemonMode::Local,
            streaming: false,
            ..DaemonConfig::default()
        };
        config.timings.done_display_hold = Duration::from_millis(50);

        let runtime = DaemonRuntime::spawn(
            store,
            config,
            platform,
            Arc::new(backend.clone()),
            DaemonRuntimeOptions {
                enable_ipc: false,
                enable_reload_watcher: false,
                ..DaemonRuntimeOptions::default()
            },
        )
        .await;
        let handle = runtime.handle();
        let mut events = handle.subscribe();

        handle.start_recording();
        next_matching_event(&mut events, |e| {
            matches!(
                e,
                DaemonEvent::StateChanged {
                    state: AppState::Recording,
                    ..
                }
            )
        })
        .await;
        handle.stop_recording();
        next_matching_event(&mut events, |e| {
            matches!(
                e,
                DaemonEvent::TranscriptDelivered { text, .. }
                if text == "Lokales Transkript"
            )
        })
        .await;
        // 6 chunks * 480 samples at 48 kHz = 2880 samples -> ~960 samples at 16 kHz.
        let counts = seen_counts.lock().unwrap().clone();
        assert_eq!(counts.len(), 1);
        assert!(
            (900..=1000).contains(&counts[0]),
            "expected ~960 resampled 16 kHz samples, got {}",
            counts[0]
        );

        next_matching_event(&mut events, |e| {
            matches!(
                e,
                DaemonEvent::StateChanged {
                    state: AppState::Idle,
                    ..
                }
            )
        })
        .await;

        // Mid-capture cancel drops audio source without calling LocalTranscriber.
        handle.start_recording();
        next_matching_event(&mut events, |e| {
            matches!(
                e,
                DaemonEvent::StateChanged {
                    state: AppState::Recording,
                    ..
                }
            )
        })
        .await;
        handle.cancel();
        next_matching_event(&mut events, |e| {
            matches!(
                e,
                DaemonEvent::StateChanged {
                    state: AppState::Idle,
                    ..
                }
            )
        })
        .await;
        assert_eq!(seen_counts.lock().unwrap().len(), 1);

        runtime.shutdown().await;
        backend.shutdown().await;
        assert_eq!(audio_factory.dropped.load(Ordering::SeqCst), 2);
    }
}

struct SilentAudioSource;

impl AudioSource for SilentAudioSource {
    fn sample_rate(&self) -> u32 {
        16_000
    }

    fn drain_into(&mut self, out: &mut Vec<f32>) -> usize {
        out.extend_from_slice(&[0.0_f32; 320]);
        320
    }

    fn latest_rms(&self) -> f32 {
        0.0
    }

    fn take_error(&self) -> Option<String> {
        None
    }
}

struct SilentAudioFactory;

impl AudioSourceFactory for SilentAudioFactory {
    fn open(&self, _device_name: Option<&str>) -> Result<Box<dyn AudioSource>, AudioError> {
        Ok(Box::new(SilentAudioSource))
    }
}

struct BlockingLocalEngine {
    started: Arc<std::sync::atomic::AtomicBool>,
    observed_cancel: Arc<std::sync::atomic::AtomicBool>,
    finished: Arc<std::sync::atomic::AtomicBool>,
}

impl LocalTranscriber for BlockingLocalEngine {
    fn transcribe(&self, request: LocalTranscriptionRequest) -> Result<String, DaemonStatusError> {
        self.started.store(true, Ordering::SeqCst);
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        while std::time::Instant::now() < deadline {
            if request.cancel_flag.load(Ordering::Acquire) {
                self.observed_cancel.store(true, Ordering::SeqCst);
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        self.finished.store(true, Ordering::SeqCst);
        Ok(String::new())
    }
}

struct ContinuousAudioSource {
    dropped_counter: Arc<AtomicUsize>,
}

impl AudioSource for ContinuousAudioSource {
    fn sample_rate(&self) -> u32 {
        16_000
    }

    fn drain_into(&mut self, out: &mut Vec<f32>) -> usize {
        out.extend_from_slice(&[0.25_f32; 320]);
        320
    }

    fn latest_rms(&self) -> f32 {
        0.25
    }

    fn take_error(&self) -> Option<String> {
        None
    }
}

impl Drop for ContinuousAudioSource {
    fn drop(&mut self) {
        self.dropped_counter.fetch_add(1, Ordering::SeqCst);
    }
}

struct ContinuousAudioFactory {
    dropped: Arc<AtomicUsize>,
}

impl ContinuousAudioFactory {
    fn new() -> Self {
        Self {
            dropped: Arc::new(AtomicUsize::new(0)),
        }
    }
}

impl AudioSourceFactory for ContinuousAudioFactory {
    fn open(&self, _device_name: Option<&str>) -> Result<Box<dyn AudioSource>, AudioError> {
        Ok(Box::new(ContinuousAudioSource {
            dropped_counter: Arc::clone(&self.dropped),
        }))
    }
}

#[tokio::test]
async fn premature_deepgram_close_silent_batch_and_local_cancel_drain() {
    let dir = TempDir::new("edge-cases");

    // 1. Clean Deepgram WebSocket close before user stops surfaces `Connection` error instead of wedging,
    // even with a continuous live mic where `capture_handle` observes closed `audio_tx` first.
    {
        let store = Arc::new(PreferencesStore::new(dir.path()));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let ws_url = format!("ws://{addr}/v1/listen");

        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut ws = accept_async(stream).await.unwrap();
            if let Some(Ok(Message::Binary(_))) = ws.next().await {
                let _ = ws.close(None).await;
            }
        });

        let (_, clipboard) = RecordingClipboard::create();
        let audio_factory = Arc::new(ContinuousAudioFactory::new());
        let permissions = Arc::new(StaticPermissions {
            mic: MicrophonePermissionStatus::Authorized,
        });
        let platform = DaemonPlatform {
            permissions: Arc::clone(&permissions) as Arc<dyn PermissionsChecker>,
            ..DaemonPlatform::noop(clipboard)
        };
        let backend = LiveDictationBackend::with_components(
            dir.path(),
            permissions,
            Arc::clone(&audio_factory) as Arc<dyn AudioSourceFactory>,
            None,
            ProviderEndpoints {
                deepgram_ws_url: Some(ws_url),
                ..ProviderEndpoints::default()
            },
        )
        .unwrap();
        let config = DaemonConfig {
            mode: DaemonMode::Deepgram,
            streaming: true,
            deepgram_warm_websocket: false,
            ..DaemonConfig::default()
        }
        .with_provider_env("DEEPGRAM_API_KEY", "dg-mock");

        let runtime = DaemonRuntime::spawn(
            store,
            config,
            platform,
            Arc::new(backend.clone()),
            DaemonRuntimeOptions {
                enable_ipc: false,
                enable_reload_watcher: false,
                ..DaemonRuntimeOptions::default()
            },
        )
        .await;
        let handle = runtime.handle();
        let mut events = handle.subscribe();

        handle.start_recording();
        let err_ev = next_matching_event(&mut events, |e| {
            matches!(
                e,
                DaemonEvent::StateChanged {
                    state: AppState::Error,
                    ..
                }
            )
        })
        .await;
        match err_ev {
            DaemonEvent::StateChanged { error, .. } => {
                assert_eq!(error.unwrap().code, DaemonErrorCode::Connection);
            }
            other => panic!("unexpected event: {other:?}"),
        }

        runtime.shutdown().await;
        backend.shutdown().await;
        assert_eq!(audio_factory.dropped.load(Ordering::SeqCst), 1);
        server.abort();
    }

    // 2. Pure silence in batch mode transitions to `NoSpeech` without invoking local ASR.
    {
        let store = Arc::new(PreferencesStore::new(dir.path()));
        let (_, clipboard) = RecordingClipboard::create();
        let seen_counts = Arc::new(Mutex::new(Vec::new()));
        let permissions = Arc::new(StaticPermissions {
            mic: MicrophonePermissionStatus::Authorized,
        });
        let platform = DaemonPlatform {
            permissions: Arc::clone(&permissions) as Arc<dyn PermissionsChecker>,
            ..DaemonPlatform::noop(clipboard)
        };
        let backend = LiveDictationBackend::with_components(
            dir.path(),
            permissions,
            Arc::new(SilentAudioFactory),
            Some(Arc::new(MockLocalEngine {
                seen_sample_counts: Arc::clone(&seen_counts),
                response: "should not be called".to_owned(),
            })),
            ProviderEndpoints::default(),
        )
        .unwrap();
        let runtime = DaemonRuntime::spawn(
            store,
            DaemonConfig {
                mode: DaemonMode::Local,
                streaming: false,
                ..DaemonConfig::default()
            },
            platform,
            Arc::new(backend.clone()),
            DaemonRuntimeOptions {
                enable_ipc: false,
                enable_reload_watcher: false,
                ..DaemonRuntimeOptions::default()
            },
        )
        .await;
        let handle = runtime.handle();
        let mut events = handle.subscribe();

        handle.start_recording();
        next_matching_event(&mut events, |e| {
            matches!(
                e,
                DaemonEvent::StateChanged {
                    state: AppState::Listening,
                    ..
                }
            )
        })
        .await;
        handle.stop_recording();
        next_matching_event(&mut events, |e| {
            matches!(
                e,
                DaemonEvent::StateChanged {
                    state: AppState::NoSpeech,
                    ..
                }
            )
        })
        .await;
        assert!(seen_counts.lock().unwrap().is_empty());

        runtime.shutdown().await;
        backend.shutdown().await;
    }

    // 3. Cancellation mid-local-inference sets `cancel_flag` and `backend.shutdown()` awaits teardown.
    {
        let store = Arc::new(PreferencesStore::new(dir.path()));
        let (_, clipboard) = RecordingClipboard::create();
        let started = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let observed_cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let finished = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let permissions = Arc::new(StaticPermissions {
            mic: MicrophonePermissionStatus::Authorized,
        });
        let platform = DaemonPlatform {
            permissions: Arc::clone(&permissions) as Arc<dyn PermissionsChecker>,
            ..DaemonPlatform::noop(clipboard)
        };
        let backend = LiveDictationBackend::with_components(
            dir.path(),
            permissions,
            Arc::new(SyntheticAudioFactory::new(16_000, 960, 1)),
            Some(Arc::new(BlockingLocalEngine {
                started: Arc::clone(&started),
                observed_cancel: Arc::clone(&observed_cancel),
                finished: Arc::clone(&finished),
            })),
            ProviderEndpoints::default(),
        )
        .unwrap();
        let runtime = DaemonRuntime::spawn(
            store,
            DaemonConfig {
                mode: DaemonMode::Local,
                streaming: false,
                ..DaemonConfig::default()
            },
            platform,
            Arc::new(backend.clone()),
            DaemonRuntimeOptions {
                enable_ipc: false,
                enable_reload_watcher: false,
                ..DaemonRuntimeOptions::default()
            },
        )
        .await;
        let handle = runtime.handle();
        let mut events = handle.subscribe();

        handle.start_recording();
        next_matching_event(&mut events, |e| {
            matches!(
                e,
                DaemonEvent::StateChanged {
                    state: AppState::Recording,
                    ..
                }
            )
        })
        .await;
        handle.stop_recording();
        next_matching_event(&mut events, |e| {
            matches!(
                e,
                DaemonEvent::StateChanged {
                    state: AppState::Transcribing,
                    ..
                }
            )
        })
        .await;
        // Wait until the blocking local engine has entered `transcribe`.
        tokio::time::timeout(Duration::from_secs(2), async {
            while !started.load(Ordering::SeqCst) {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();

        handle.cancel();
        next_matching_event(&mut events, |e| {
            matches!(
                e,
                DaemonEvent::StateChanged {
                    state: AppState::Idle,
                    ..
                }
            )
        })
        .await;

        runtime.shutdown().await;
        backend.shutdown().await;
        assert!(observed_cancel.load(Ordering::SeqCst));
        assert!(finished.load(Ordering::SeqCst));
    }
}

type PreloadRecordList = Arc<Mutex<Vec<(Option<String>, Option<String>)>>>;

struct TrackingPreloadEngine {
    preloads: PreloadRecordList,
    unloads: Arc<AtomicUsize>,
    preview_unloads: Arc<AtomicUsize>,
    block_model: Option<String>,
    block_release: Option<Arc<std::sync::atomic::AtomicBool>>,
    blocked_started: Arc<std::sync::atomic::AtomicBool>,
    blocked_observed_cancel: Arc<std::sync::atomic::AtomicBool>,
    blocked_finished: Arc<std::sync::atomic::AtomicBool>,
}

impl LocalTranscriber for TrackingPreloadEngine {
    fn transcribe(&self, _request: LocalTranscriptionRequest) -> Result<String, DaemonStatusError> {
        Ok("ok".to_owned())
    }

    fn preload(
        &self,
        model: Option<&str>,
        language: Option<&str>,
        cancel_flag: &std::sync::atomic::AtomicBool,
    ) -> Result<bool, DaemonStatusError> {
        self.preloads.lock().unwrap().push((
            model.map(ToOwned::to_owned),
            language.map(ToOwned::to_owned),
        ));
        if self.block_model.as_deref() == model {
            self.blocked_started.store(true, Ordering::SeqCst);
            let deadline = std::time::Instant::now() + Duration::from_secs(3);
            while std::time::Instant::now() < deadline {
                let cancelled = cancel_flag.load(Ordering::Acquire);
                let released = self
                    .block_release
                    .as_ref()
                    .is_none_or(|gate| gate.load(Ordering::Acquire));
                if cancelled && released {
                    break;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            self.blocked_observed_cancel
                .store(cancel_flag.load(Ordering::Acquire), Ordering::SeqCst);
            self.blocked_finished.store(true, Ordering::SeqCst);
            return Ok(false);
        }
        Ok(true)
    }

    fn unload(&self) {
        self.unloads.fetch_add(1, Ordering::SeqCst);
    }

    fn unload_streaming_preview(&self) {
        self.preview_unloads.fetch_add(1, Ordering::SeqCst);
    }
}

#[tokio::test]
async fn local_preload_coalesces_cancels_on_switch_and_unloads_on_cloud_mode() {
    let dir = TempDir::new("local-preload");
    let preloads = Arc::new(Mutex::new(Vec::new()));
    let unloads = Arc::new(AtomicUsize::new(0));
    let preview_unloads = Arc::new(AtomicUsize::new(0));
    let blocked_started = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let blocked_observed_cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let blocked_finished = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let block_release = Arc::new(std::sync::atomic::AtomicBool::new(true));

    let permissions = Arc::new(StaticPermissions {
        mic: MicrophonePermissionStatus::Authorized,
    });
    let backend = LiveDictationBackend::with_components(
        dir.path(),
        permissions,
        Arc::new(SyntheticAudioFactory::new(16_000, 320, 1)),
        Some(Arc::new(TrackingPreloadEngine {
            preloads: Arc::clone(&preloads),
            unloads: Arc::clone(&unloads),
            preview_unloads: Arc::clone(&preview_unloads),
            block_model: Some("large-v3-turbo".to_owned()),
            block_release: Some(Arc::clone(&block_release)),
            blocked_started: Arc::clone(&blocked_started),
            blocked_observed_cancel: Arc::clone(&blocked_observed_cancel),
            blocked_finished: Arc::clone(&blocked_finished),
        })),
        ProviderEndpoints::default(),
    )
    .unwrap();

    // 1. Initial local config preloads once and coalesces duplicate sync calls.
    let parakeet_cfg = DaemonConfig {
        mode: DaemonMode::Local,
        model: Some("parakeet-v3".to_owned()),
        language: Some("de".to_owned()),
        local_preview: pulsescribe_daemon::LocalPreviewMode::Streaming,
        ..DaemonConfig::default()
    };
    backend.sync_local_preload_state(&parakeet_cfg);
    tokio::time::timeout(Duration::from_secs(2), async {
        while preloads.lock().unwrap().is_empty() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    // Give the background task a brief moment to record `ready = true`.
    tokio::time::sleep(Duration::from_millis(25)).await;
    backend.sync_local_preload_state(&parakeet_cfg);
    tokio::time::sleep(Duration::from_millis(25)).await;
    assert_eq!(
        *preloads.lock().unwrap(),
        vec![(Some("parakeet-v3".to_owned()), Some("de".to_owned()))]
    );
    assert_eq!(preview_unloads.load(Ordering::SeqCst), 0);

    // 2. Switching preview off Nemotron (`ActiveModel` or `Off`) unloads only the streaming
    // preview without reloading offline weights.
    let mut no_streaming_cfg = parakeet_cfg.clone();
    no_streaming_cfg.local_preview = pulsescribe_daemon::LocalPreviewMode::ActiveModel;
    backend.sync_local_preload_state(&no_streaming_cfg);
    assert_eq!(preview_unloads.load(Ordering::SeqCst), 1);
    assert_eq!(preloads.lock().unwrap().len(), 1);

    // 3. Switching to a slow model then leaving Local cancels in-flight preload & unloads.
    let turbo_cfg = DaemonConfig {
        mode: DaemonMode::Local,
        model: Some("large-v3-turbo".to_owned()),
        streaming: true,
        ..DaemonConfig::default()
    };
    backend.sync_local_preload_state(&turbo_cfg);
    tokio::time::timeout(Duration::from_secs(2), async {
        while !blocked_started.load(Ordering::SeqCst) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();

    let cloud_cfg = DaemonConfig {
        mode: DaemonMode::Deepgram,
        ..DaemonConfig::default()
    };
    backend.sync_local_preload_state(&cloud_cfg);
    tokio::time::timeout(Duration::from_secs(2), async {
        while !blocked_finished.load(Ordering::SeqCst) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    assert!(blocked_observed_cancel.load(Ordering::SeqCst));
    assert!(unloads.load(Ordering::SeqCst) >= 1);

    // 4. `unload_local_model_if_matching` matches aliases (`"turbo"` -> `"large-v3-turbo"`).
    let alias_cfg = DaemonConfig {
        mode: DaemonMode::Local,
        model: Some("turbo".to_owned()),
        ..DaemonConfig::default()
    };
    backend.sync_local_preload_state(&alias_cfg);
    assert!(!backend.unload_local_model_if_matching("parakeet-v3").await);
    assert!(
        backend
            .unload_local_model_if_matching("large-v3-turbo")
            .await
    );

    // 5. Superseded in-flight preload is still awaited when deleting the previous model.
    blocked_started.store(false, Ordering::SeqCst);
    blocked_finished.store(false, Ordering::SeqCst);
    block_release.store(false, Ordering::SeqCst);
    backend.sync_local_preload_state(&turbo_cfg);
    tokio::time::timeout(Duration::from_secs(2), async {
        while !blocked_started.load(Ordering::SeqCst) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    // Switch to `parakeet-v3` while `large-v3-turbo` is still inside its native loader.
    backend.sync_local_preload_state(&parakeet_cfg);
    let release_clone = Arc::clone(&block_release);
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(30)).await;
        release_clone.store(true, Ordering::Release);
    });
    assert!(
        backend
            .unload_local_model_if_matching("large-v3-turbo")
            .await
    );
    assert!(blocked_finished.load(Ordering::SeqCst));

    backend.shutdown().await;
}

struct FakeStreamingPreviewSession {
    samples_seen: usize,
}

impl LocalStreamingSession for FakeStreamingPreviewSession {
    fn feed(&mut self, samples_16k: &[f32]) -> Result<(), LocalAsrError> {
        self.samples_seen += samples_16k.len();
        Ok(())
    }

    fn text(&self) -> Result<String, LocalAsrError> {
        if self.samples_seen >= 960 {
            Ok("Hallo Welt".to_owned())
        } else if self.samples_seen > 0 {
            Ok("Hallo".to_owned())
        } else {
            Ok(String::new())
        }
    }
}

struct PreviewCapableLocalEngine {
    preview_opens: Arc<AtomicUsize>,
    preview_mode: PreviewMode,
    final_transcript: String,
}

#[derive(Clone, Copy)]
enum PreviewMode {
    Live,
    Error,
}

impl LocalTranscriber for PreviewCapableLocalEngine {
    fn transcribe(&self, request: LocalTranscriptionRequest) -> Result<String, DaemonStatusError> {
        assert!(!request.samples_16k.is_empty());
        Ok(self.final_transcript.clone())
    }

    fn open_streaming_preview(
        &self,
        _language: Option<&str>,
        _cancel_flag: &std::sync::atomic::AtomicBool,
    ) -> Result<Option<Box<dyn LocalStreamingSession>>, LocalAsrError> {
        self.preview_opens.fetch_add(1, Ordering::SeqCst);
        match self.preview_mode {
            PreviewMode::Live => Ok(Some(Box::new(FakeStreamingPreviewSession {
                samples_seen: 0,
            }))),
            PreviewMode::Error => Err(LocalAsrError::MissingRuntime(
                "libsherpa-onnx-c-api missing".to_owned(),
            )),
        }
    }
}

#[tokio::test]
async fn local_mode_streaming_preview_emits_interim_text_and_final_offline_transcript() {
    let dir = TempDir::new("local-live-preview");

    // 1. Local mode with `local_preview = Streaming`: emits live Nemotron `InterimText`, then final offline transcript.
    {
        let store = Arc::new(PreferencesStore::new(dir.path()));
        let (pasted, clipboard) = RecordingClipboard::create();
        let preview_opens = Arc::new(AtomicUsize::new(0));
        let permissions = Arc::new(StaticPermissions {
            mic: MicrophonePermissionStatus::Authorized,
        });
        let platform = DaemonPlatform {
            permissions: Arc::clone(&permissions) as Arc<dyn PermissionsChecker>,
            ..DaemonPlatform::noop(clipboard)
        };
        let backend = LiveDictationBackend::with_components(
            dir.path(),
            permissions,
            Arc::new(SyntheticAudioFactory::new(16_000, 640, 3)),
            Some(Arc::new(PreviewCapableLocalEngine {
                preview_opens: Arc::clone(&preview_opens),
                preview_mode: PreviewMode::Live,
                final_transcript: "Hallo Welt!".to_owned(),
            })),
            ProviderEndpoints::default(),
        )
        .unwrap();
        let runtime = DaemonRuntime::spawn(
            store,
            DaemonConfig {
                mode: DaemonMode::Local,
                local_preview: pulsescribe_daemon::LocalPreviewMode::Streaming,
                ..DaemonConfig::default()
            },
            platform,
            Arc::new(backend.clone()),
            DaemonRuntimeOptions {
                enable_ipc: false,
                enable_reload_watcher: false,
                ..DaemonRuntimeOptions::default()
            },
        )
        .await;
        let handle = runtime.handle();
        let mut events = handle.subscribe();

        handle.start_recording();
        next_matching_event(
            &mut events,
            |e| matches!(e, DaemonEvent::InterimText { text, .. } if text.contains("Hallo")),
        )
        .await;
        assert_eq!(preview_opens.load(Ordering::SeqCst), 1);

        handle.stop_recording();
        let delivered = next_matching_event(&mut events, |e| {
            matches!(e, DaemonEvent::TranscriptDelivered { .. })
        })
        .await;
        match delivered {
            DaemonEvent::TranscriptDelivered { text, .. } => assert_eq!(text, "Hallo Welt!"),
            other => panic!("unexpected event: {other:?}"),
        }
        assert_eq!(*pasted.lock().unwrap(), vec!["Hallo Welt!".to_owned()]);

        runtime.shutdown().await;
        backend.shutdown().await;
    }

    // 2. Local mode with `local_preview = Off` skips opening preview completely.
    {
        let store = Arc::new(PreferencesStore::new(dir.path()));
        let (_, clipboard) = RecordingClipboard::create();
        let preview_opens = Arc::new(AtomicUsize::new(0));
        let permissions = Arc::new(StaticPermissions {
            mic: MicrophonePermissionStatus::Authorized,
        });
        let platform = DaemonPlatform {
            permissions: Arc::clone(&permissions) as Arc<dyn PermissionsChecker>,
            ..DaemonPlatform::noop(clipboard)
        };
        let backend = LiveDictationBackend::with_components(
            dir.path(),
            permissions,
            Arc::new(SyntheticAudioFactory::new(16_000, 640, 2)),
            Some(Arc::new(PreviewCapableLocalEngine {
                preview_opens: Arc::clone(&preview_opens),
                preview_mode: PreviewMode::Live,
                final_transcript: "Offline only".to_owned(),
            })),
            ProviderEndpoints::default(),
        )
        .unwrap();
        let runtime = DaemonRuntime::spawn(
            store,
            DaemonConfig {
                mode: DaemonMode::Local,
                local_preview: pulsescribe_daemon::LocalPreviewMode::Off,
                ..DaemonConfig::default()
            },
            platform,
            Arc::new(backend.clone()),
            DaemonRuntimeOptions {
                enable_ipc: false,
                enable_reload_watcher: false,
                ..DaemonRuntimeOptions::default()
            },
        )
        .await;
        let handle = runtime.handle();
        let mut events = handle.subscribe();

        handle.start_recording();
        next_matching_event(&mut events, |e| {
            matches!(
                e,
                DaemonEvent::StateChanged {
                    state: AppState::Recording,
                    ..
                }
            )
        })
        .await;
        handle.stop_recording();
        let delivered = next_matching_event(&mut events, |e| {
            matches!(e, DaemonEvent::TranscriptDelivered { .. })
        })
        .await;
        match delivered {
            DaemonEvent::TranscriptDelivered { text, .. } => assert_eq!(text, "Offline only"),
            other => panic!("unexpected event: {other:?}"),
        }
        assert_eq!(preview_opens.load(Ordering::SeqCst), 0);

        runtime.shutdown().await;
        backend.shutdown().await;
    }

    // 3. Preview runtime error never aborts offline dictation.
    {
        let store = Arc::new(PreferencesStore::new(dir.path()));
        let (_, clipboard) = RecordingClipboard::create();
        let preview_opens = Arc::new(AtomicUsize::new(0));
        let permissions = Arc::new(StaticPermissions {
            mic: MicrophonePermissionStatus::Authorized,
        });
        let platform = DaemonPlatform {
            permissions: Arc::clone(&permissions) as Arc<dyn PermissionsChecker>,
            ..DaemonPlatform::noop(clipboard)
        };
        let backend = LiveDictationBackend::with_components(
            dir.path(),
            permissions,
            Arc::new(SyntheticAudioFactory::new(16_000, 640, 2)),
            Some(Arc::new(PreviewCapableLocalEngine {
                preview_opens: Arc::clone(&preview_opens),
                preview_mode: PreviewMode::Error,
                final_transcript: "Fallback ok".to_owned(),
            })),
            ProviderEndpoints::default(),
        )
        .unwrap();
        let runtime = DaemonRuntime::spawn(
            store,
            DaemonConfig {
                mode: DaemonMode::Local,
                local_preview: pulsescribe_daemon::LocalPreviewMode::Streaming,
                ..DaemonConfig::default()
            },
            platform,
            Arc::new(backend.clone()),
            DaemonRuntimeOptions {
                enable_ipc: false,
                enable_reload_watcher: false,
                ..DaemonRuntimeOptions::default()
            },
        )
        .await;
        let handle = runtime.handle();
        let mut events = handle.subscribe();

        handle.start_recording();
        next_matching_event(&mut events, |e| {
            matches!(
                e,
                DaemonEvent::StateChanged {
                    state: AppState::Recording,
                    ..
                }
            )
        })
        .await;
        handle.stop_recording();
        let delivered = next_matching_event(&mut events, |e| {
            matches!(e, DaemonEvent::TranscriptDelivered { .. })
        })
        .await;
        match delivered {
            DaemonEvent::TranscriptDelivered { text, .. } => assert_eq!(text, "Fallback ok"),
            other => panic!("unexpected event: {other:?}"),
        }
        assert_eq!(preview_opens.load(Ordering::SeqCst), 1);

        runtime.shutdown().await;
        backend.shutdown().await;
    }

    // 4. Local mode with `local_preview = ActiveModel` previews via the active local model without
    // ever opening Nemotron.
    {
        let store = Arc::new(PreferencesStore::new(dir.path()));
        let (pasted, clipboard) = RecordingClipboard::create();
        let preview_opens = Arc::new(AtomicUsize::new(0));
        let permissions = Arc::new(StaticPermissions {
            mic: MicrophonePermissionStatus::Authorized,
        });
        let platform = DaemonPlatform {
            permissions: Arc::clone(&permissions) as Arc<dyn PermissionsChecker>,
            ..DaemonPlatform::noop(clipboard)
        };
        // 12 chunks of 1,600 samples @ 16 kHz = 1.2 s of speech (> 1.0 s first-draft threshold).
        let backend = LiveDictationBackend::with_components(
            dir.path(),
            permissions,
            Arc::new(SyntheticAudioFactory::new(16_000, 1_600, 12)),
            Some(Arc::new(PreviewCapableLocalEngine {
                preview_opens: Arc::clone(&preview_opens),
                preview_mode: PreviewMode::Live,
                final_transcript: "Hallo aktive Vorschau".to_owned(),
            })),
            ProviderEndpoints::default(),
        )
        .unwrap();
        let runtime = DaemonRuntime::spawn(
            store,
            DaemonConfig {
                mode: DaemonMode::Local,
                local_preview: pulsescribe_daemon::LocalPreviewMode::ActiveModel,
                ..DaemonConfig::default()
            },
            platform,
            Arc::new(backend.clone()),
            DaemonRuntimeOptions {
                enable_ipc: false,
                enable_reload_watcher: false,
                ..DaemonRuntimeOptions::default()
            },
        )
        .await;
        let handle = runtime.handle();
        let mut events = handle.subscribe();

        handle.start_recording();
        // Draft pass holds back the trailing word ("Vorschau") while speaking.
        next_matching_event(
            &mut events,
            |e| matches!(e, DaemonEvent::InterimText { text, .. } if text == "Hallo aktive"),
        )
        .await;
        assert_eq!(
            preview_opens.load(Ordering::SeqCst),
            0,
            "ActiveModel preview must never open Nemotron"
        );

        handle.stop_recording();
        let delivered = next_matching_event(&mut events, |e| {
            matches!(e, DaemonEvent::TranscriptDelivered { .. })
        })
        .await;
        match delivered {
            DaemonEvent::TranscriptDelivered { text, .. } => {
                assert_eq!(text, "Hallo aktive Vorschau");
            }
            other => panic!("unexpected event: {other:?}"),
        }
        assert_eq!(
            *pasted.lock().unwrap(),
            vec!["Hallo aktive Vorschau".to_owned()]
        );

        runtime.shutdown().await;
        backend.shutdown().await;
    }
}

struct SpeechThenSilenceSource {
    sample_rate: u32,
    chunk_len: usize,
    speech_chunks_left: usize,
    silence_chunks_left: usize,
    last_rms: f32,
}

impl AudioSource for SpeechThenSilenceSource {
    fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    fn drain_into(&mut self, out: &mut Vec<f32>) -> usize {
        if self.speech_chunks_left > 0 {
            self.speech_chunks_left -= 1;
            out.extend(std::iter::repeat_n(0.1_f32, self.chunk_len));
            self.last_rms = 0.1;
            self.chunk_len
        } else if self.silence_chunks_left > 0 {
            self.silence_chunks_left -= 1;
            out.extend(std::iter::repeat_n(0.0_f32, self.chunk_len));
            self.last_rms = 0.0;
            self.chunk_len
        } else {
            0
        }
    }

    fn latest_rms(&self) -> f32 {
        self.last_rms
    }

    fn take_error(&self) -> Option<String> {
        None
    }
}

struct SpeechThenSilenceFactory {
    speech_chunks: usize,
    silence_chunks: usize,
}

impl AudioSourceFactory for SpeechThenSilenceFactory {
    fn open(&self, _device_name: Option<&str>) -> Result<Box<dyn AudioSource>, AudioError> {
        Ok(Box::new(SpeechThenSilenceSource {
            sample_rate: 16_000,
            chunk_len: 1_600,
            speech_chunks_left: self.speech_chunks,
            silence_chunks_left: self.silence_chunks,
            last_rms: 0.0,
        }))
    }
}

struct CountingFastAneEngine {
    transcribe_calls: Arc<AtomicUsize>,
    transcript: String,
    trims_silence: bool,
}

impl LocalTranscriber for CountingFastAneEngine {
    fn transcribe(&self, request: LocalTranscriptionRequest) -> Result<String, DaemonStatusError> {
        assert!(!request.samples_16k.is_empty());
        self.transcribe_calls.fetch_add(1, Ordering::SeqCst);
        Ok(self.transcript.clone())
    }

    fn prefers_fast_preview_cadence(&self, _model: Option<&str>) -> bool {
        true
    }

    fn trims_silence_before_inference(&self, _model: Option<&str>) -> bool {
        self.trims_silence
    }
}

#[tokio::test]
async fn active_model_settled_preview_is_reused_as_final_transcript_after_pause() {
    let dir = TempDir::new("settled-preview-reuse");
    let store = Arc::new(PreferencesStore::new(dir.path()));
    let (pasted, clipboard) = RecordingClipboard::create();
    let transcribe_calls = Arc::new(AtomicUsize::new(0));
    let permissions = Arc::new(StaticPermissions {
        mic: MicrophonePermissionStatus::Authorized,
    });
    let platform = DaemonPlatform {
        permissions: Arc::clone(&permissions) as Arc<dyn PermissionsChecker>,
        ..DaemonPlatform::noop(clipboard)
    };
    // 6 speech chunks (0.6 s >= 0.5 s min speech) + 5 silence chunks (0.5 s >= 0.35 s pause hold).
    let backend = LiveDictationBackend::with_components(
        dir.path(),
        permissions,
        Arc::new(SpeechThenSilenceFactory {
            speech_chunks: 6,
            silence_chunks: 5,
        }),
        Some(Arc::new(CountingFastAneEngine {
            transcribe_calls: Arc::clone(&transcribe_calls),
            transcript: "Hallo nach Pause.".to_owned(),
            trims_silence: true,
        })),
        ProviderEndpoints::default(),
    )
    .unwrap();
    let runtime = DaemonRuntime::spawn(
        store,
        DaemonConfig {
            mode: DaemonMode::Local,
            local_preview: pulsescribe_daemon::LocalPreviewMode::ActiveModel,
            ..DaemonConfig::default()
        },
        platform,
        Arc::new(backend.clone()),
        DaemonRuntimeOptions {
            enable_ipc: false,
            enable_reload_watcher: false,
            ..DaemonRuntimeOptions::default()
        },
    )
    .await;
    let handle = runtime.handle();
    let mut events = handle.subscribe();

    handle.start_recording();
    // Wait for the settled pass to reveal the full sentence (including final word + period).
    next_matching_event(
        &mut events,
        |e| matches!(e, DaemonEvent::InterimText { text, .. } if text == "Hallo nach Pause."),
    )
    .await;
    let calls_before_stop = transcribe_calls.load(Ordering::SeqCst);
    assert!(calls_before_stop >= 1);

    // Stopping during the trailing silence must reuse the settled pass without calling `transcribe` again.
    handle.stop_recording();
    let delivered = next_matching_event(&mut events, |e| {
        matches!(e, DaemonEvent::TranscriptDelivered { .. })
    })
    .await;
    match delivered {
        DaemonEvent::TranscriptDelivered { text, .. } => assert_eq!(text, "Hallo nach Pause."),
        other => panic!("unexpected event: {other:?}"),
    }
    assert_eq!(
        transcribe_calls.load(Ordering::SeqCst),
        calls_before_stop,
        "stopping after a settled pause must reuse the settled transcript without a second decode"
    );
    assert_eq!(
        *pasted.lock().unwrap(),
        vec!["Hallo nach Pause.".to_owned()]
    );

    runtime.shutdown().await;
    backend.shutdown().await;
}

#[tokio::test]
async fn active_model_settled_preview_is_not_reused_for_untrimmed_engines() {
    let dir = TempDir::new("settled-preview-untrimmed");
    let store = Arc::new(PreferencesStore::new(dir.path()));
    let (_, clipboard) = RecordingClipboard::create();
    let transcribe_calls = Arc::new(AtomicUsize::new(0));
    let permissions = Arc::new(StaticPermissions {
        mic: MicrophonePermissionStatus::Authorized,
    });
    let platform = DaemonPlatform {
        permissions: Arc::clone(&permissions) as Arc<dyn PermissionsChecker>,
        ..DaemonPlatform::noop(clipboard)
    };
    let backend = LiveDictationBackend::with_components(
        dir.path(),
        permissions,
        Arc::new(SpeechThenSilenceFactory {
            speech_chunks: 6,
            silence_chunks: 5,
        }),
        Some(Arc::new(CountingFastAneEngine {
            transcribe_calls: Arc::clone(&transcribe_calls),
            transcript: "Hallo nach Pause.".to_owned(),
            trims_silence: false,
        })),
        ProviderEndpoints::default(),
    )
    .unwrap();
    let runtime = DaemonRuntime::spawn(
        store,
        DaemonConfig {
            mode: DaemonMode::Local,
            local_preview: pulsescribe_daemon::LocalPreviewMode::ActiveModel,
            ..DaemonConfig::default()
        },
        platform,
        Arc::new(backend.clone()),
        DaemonRuntimeOptions {
            enable_ipc: false,
            enable_reload_watcher: false,
            ..DaemonRuntimeOptions::default()
        },
    )
    .await;
    let handle = runtime.handle();
    let mut events = handle.subscribe();

    handle.start_recording();
    next_matching_event(
        &mut events,
        |e| matches!(e, DaemonEvent::InterimText { text, .. } if text == "Hallo nach Pause."),
    )
    .await;
    let calls_before_stop = transcribe_calls.load(Ordering::SeqCst);
    assert!(calls_before_stop >= 1);

    handle.stop_recording();
    next_matching_event(&mut events, |e| {
        matches!(e, DaemonEvent::TranscriptDelivered { .. })
    })
    .await;
    assert!(
        transcribe_calls.load(Ordering::SeqCst) > calls_before_stop,
        "untrimmed engines like Whisper must still run a final decode on stop"
    );

    runtime.shutdown().await;
    backend.shutdown().await;
}

struct AutoDownloadLocalEngine {
    cache: ModelCache,
    downloader: ModelDownloader,
    preloads: Arc<AtomicUsize>,
}

impl LocalTranscriber for AutoDownloadLocalEngine {
    fn transcribe(&self, request: LocalTranscriptionRequest) -> Result<String, DaemonStatusError> {
        let spec = resolve_model_spec(request.model.as_deref()).expect("curated model");
        assert!(
            self.cache.find_installed(spec).is_some(),
            "model must be downloaded before transcribe"
        );
        Ok(format!("transcribed:{}", spec.id))
    }

    fn missing_download_spec(
        &self,
        model: Option<&str>,
    ) -> Result<Option<&'static ModelSpec>, DaemonStatusError> {
        let spec = resolve_model_spec(model).expect("curated model");
        if self.cache.find_installed(spec).is_some() {
            Ok(None)
        } else {
            Ok(Some(spec))
        }
    }

    fn auto_downloader(&self) -> Option<(ModelCache, ModelDownloader)> {
        Some((self.cache.clone(), self.downloader.clone()))
    }

    fn preload(
        &self,
        model: Option<&str>,
        _language: Option<&str>,
        _cancel_flag: &std::sync::atomic::AtomicBool,
    ) -> Result<bool, DaemonStatusError> {
        let spec = resolve_model_spec(model).expect("curated model");
        assert!(
            self.cache.find_installed(spec).is_some(),
            "model must be downloaded before preload"
        );
        self.preloads.fetch_add(1, Ordering::SeqCst);
        Ok(true)
    }
}

struct RecordingPreloadObserver {
    loading_events: Arc<Mutex<Vec<Option<String>>>>,
    progress_count: Arc<AtomicUsize>,
    finished: Arc<Mutex<Vec<(String, bool)>>>,
}

impl LocalPreloadObserver for RecordingPreloadObserver {
    fn on_loading_status(&self, detail: Option<String>) {
        self.loading_events.lock().unwrap().push(detail);
    }

    fn on_download_progress(&self, _progress: DownloadProgress) {
        self.progress_count.fetch_add(1, Ordering::SeqCst);
    }

    fn on_download_finished(&self, model_id: &str, result: Result<(), &str>) {
        self.finished
            .lock()
            .unwrap()
            .push((model_id.to_owned(), result.is_ok()));
    }
}

#[tokio::test]
async fn local_mode_auto_downloads_missing_model_on_preload_and_on_demand() {
    let dir = TempDir::new("local-auto-download");

    // Loopback HTTP server serving synthetic weights for every curated model file path.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let http_hits = Arc::new(AtomicUsize::new(0));
    let http_hits_server = Arc::clone(&http_hits);
    let server = tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let hits = Arc::clone(&http_hits_server);
            tokio::spawn(async move {
                let mut req_buf = [0u8; 2048];
                let _ = stream.read(&mut req_buf).await;
                hits.fetch_add(1, Ordering::SeqCst);
                let body = b"synthetic-model-weight-bytes";
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes()).await;
                let _ = stream.write_all(body).await;
                let _ = stream.shutdown().await;
            });
        }
    });

    let cache = ModelCache::new(dir.path().join("models"), None);
    let downloader = ModelDownloader::with_base_url(format!("http://{addr}")).unwrap();
    let preloads = Arc::new(AtomicUsize::new(0));

    let permissions = Arc::new(StaticPermissions {
        mic: MicrophonePermissionStatus::Authorized,
    });
    let backend = LiveDictationBackend::with_components(
        dir.path(),
        Arc::clone(&permissions) as Arc<dyn PermissionsChecker>,
        Arc::new(SyntheticAudioFactory::new(16_000, 640, 2)),
        Some(Arc::new(AutoDownloadLocalEngine {
            cache: cache.clone(),
            downloader: downloader.clone(),
            preloads: Arc::clone(&preloads),
        })),
        ProviderEndpoints::default(),
    )
    .unwrap();

    let loading_events = Arc::new(Mutex::new(Vec::new()));
    let progress_count = Arc::new(AtomicUsize::new(0));
    let finished = Arc::new(Mutex::new(Vec::new()));
    backend.set_local_preload_observer(Arc::new(RecordingPreloadObserver {
        loading_events: Arc::clone(&loading_events),
        progress_count: Arc::clone(&progress_count),
        finished: Arc::clone(&finished),
    }));

    // 1. Background preload auto-downloads all 3 Canary 1B v2 files, emits loading progress, then preloads.
    let canary_cfg = DaemonConfig {
        mode: DaemonMode::Local,
        model: Some("canary-1b-v2".to_owned()),
        language: Some("de".to_owned()),
        streaming: false,
        ..DaemonConfig::default()
    };
    backend.sync_local_preload_state(&canary_cfg);
    tokio::time::timeout(Duration::from_secs(5), async {
        while preloads.load(Ordering::SeqCst) == 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    // Wait briefly for `on_loading_status(None)` cleanup to record.
    tokio::time::timeout(Duration::from_secs(2), async {
        while loading_events.lock().unwrap().last() != Some(&None) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();

    let canary_spec = resolve_model_spec(Some("canary-1b-v2")).unwrap();
    assert!(cache.find_installed(canary_spec).is_some());
    assert_eq!(http_hits.load(Ordering::SeqCst), canary_spec.files.len());
    assert!(progress_count.load(Ordering::SeqCst) >= canary_spec.files.len());
    assert_eq!(
        *finished.lock().unwrap(),
        vec![("canary-1b-v2".to_owned(), true)]
    );
    let statuses = loading_events.lock().unwrap().clone();
    assert!(statuses.iter().any(|s| s
        .as_deref()
        .is_some_and(|t| t.starts_with("Downloading canary-1b-v2"))));
    assert!(statuses
        .iter()
        .any(|s| s.as_deref() == Some("Loading canary-1b-v2")));
    assert_eq!(statuses.last(), Some(&None));
    assert_eq!(backend.active_local_download_model_id(), None);

    // 2. Dictating with an un-cached model (`parakeet-v3`, no preload called) auto-downloads on demand.
    let store = Arc::new(PreferencesStore::new(dir.path()));
    let (_, clipboard) = RecordingClipboard::create();
    let platform = DaemonPlatform {
        permissions: Arc::clone(&permissions) as Arc<dyn PermissionsChecker>,
        ..DaemonPlatform::noop(clipboard)
    };
    let runtime = DaemonRuntime::spawn(
        store,
        DaemonConfig {
            mode: DaemonMode::Local,
            model: Some("parakeet-v3".to_owned()),
            streaming: false,
            ..DaemonConfig::default()
        },
        platform,
        Arc::new(backend.clone()),
        DaemonRuntimeOptions {
            enable_ipc: false,
            enable_reload_watcher: false,
            ..DaemonRuntimeOptions::default()
        },
    )
    .await;
    let handle = runtime.handle();
    let mut events = handle.subscribe();

    handle.start_recording();
    next_matching_event(&mut events, |e| {
        matches!(
            e,
            DaemonEvent::StateChanged {
                state: AppState::Recording,
                ..
            }
        )
    })
    .await;
    let progress_before_on_demand = progress_count.load(Ordering::SeqCst);
    handle.stop_recording();
    let mut saw_download_detail = false;
    let mut saw_transcribing_reset = false;
    let delivered = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let evt = events.recv().await.unwrap();
            match &evt {
                DaemonEvent::StateChanged {
                    state: AppState::Transcribing,
                    detail: Some(d),
                    ..
                } if d.starts_with("Downloading parakeet-v3") => {
                    saw_download_detail = true;
                }
                DaemonEvent::StateChanged {
                    state: AppState::Transcribing,
                    detail: None,
                    ..
                } if saw_download_detail => {
                    saw_transcribing_reset = true;
                }
                DaemonEvent::TranscriptDelivered { .. } => return evt,
                _ => {}
            }
        }
    })
    .await
    .unwrap();
    match delivered {
        DaemonEvent::TranscriptDelivered { text, .. } => {
            assert_eq!(text, "transcribed:parakeet-v3");
        }
        other => panic!("unexpected event: {other:?}"),
    }
    let parakeet_spec = resolve_model_spec(Some("parakeet-v3")).unwrap();
    assert!(cache.find_installed(parakeet_spec).is_some());
    assert!(
        saw_download_detail,
        "expected Transcribing overlay detail showing on-demand download progress"
    );
    assert!(
        saw_transcribing_reset,
        "expected Transcribing overlay detail to reset to None before offline inference"
    );
    assert!(
        progress_count.load(Ordering::SeqCst)
            >= progress_before_on_demand + parakeet_spec.files.len(),
        "expected dictation-started download to forward progress to Settings observer"
    );
    assert_eq!(
        *finished.lock().unwrap(),
        vec![
            ("canary-1b-v2".to_owned(), true),
            ("parakeet-v3".to_owned(), true),
        ]
    );
    assert_eq!(backend.active_local_download_model_id(), None);

    runtime.shutdown().await;
    backend.shutdown().await;
    server.abort();
}

#[tokio::test]
async fn local_mode_applies_vocabulary_post_correction_before_delivery() {
    let dir = TempDir::new("local-vocab-post-correction");
    fs::write(
        dir.path().join("vocabulary.json"),
        r#"{"keywords":["PulseScribe","TATEX GmbH","Parakeet Ultra","macOS"]}"#,
    )
    .unwrap();

    let store = Arc::new(PreferencesStore::new(dir.path()));
    let (pasted, clipboard) = RecordingClipboard::create();
    let audio_factory = Arc::new(SyntheticAudioFactory::new(16_000, 960, 1));
    let seen_counts = Arc::new(Mutex::new(Vec::new()));
    let permissions = Arc::new(StaticPermissions {
        mic: MicrophonePermissionStatus::Authorized,
    });
    let platform = DaemonPlatform {
        permissions: Arc::clone(&permissions) as Arc<dyn PermissionsChecker>,
        ..DaemonPlatform::noop(clipboard)
    };
    let backend = LiveDictationBackend::with_components(
        dir.path(),
        permissions,
        Arc::clone(&audio_factory) as Arc<dyn AudioSourceFactory>,
        Some(Arc::new(MockLocalEngine {
            seen_sample_counts: Arc::clone(&seen_counts),
            response: "Wir testen Pulses Kriebe mit Paraket Ultra bei Tateks GmbH auf Mac OS."
                .to_owned(),
        })),
        ProviderEndpoints::default(),
    )
    .unwrap();
    let mut config = DaemonConfig {
        mode: DaemonMode::Local,
        streaming: false,
        refine: false,
        ..DaemonConfig::default()
    };
    config.timings.done_display_hold = Duration::from_millis(20);

    let runtime = DaemonRuntime::spawn(
        store,
        config,
        platform,
        Arc::new(backend.clone()),
        DaemonRuntimeOptions {
            enable_ipc: false,
            enable_reload_watcher: false,
            ..DaemonRuntimeOptions::default()
        },
    )
    .await;
    let handle = runtime.handle();
    let mut events = handle.subscribe();

    handle.start_recording();
    next_matching_event(&mut events, |e| {
        matches!(
            e,
            DaemonEvent::StateChanged {
                state: AppState::Recording,
                ..
            }
        )
    })
    .await;
    handle.stop_recording();

    let delivered = next_matching_event(&mut events, |e| {
        matches!(e, DaemonEvent::TranscriptDelivered { .. })
    })
    .await;
    match delivered {
        DaemonEvent::TranscriptDelivered { text, .. } => {
            assert_eq!(
                text,
                "Wir testen PulseScribe mit Parakeet Ultra bei TATEX GmbH auf macOS."
            );
        }
        other => panic!("unexpected event: {other:?}"),
    }
    assert_eq!(
        *pasted.lock().unwrap(),
        vec!["Wir testen PulseScribe mit Parakeet Ultra bei TATEX GmbH auf macOS.".to_owned()]
    );

    runtime.shutdown().await;
    backend.shutdown().await;
}

struct FileTrackingClipboard {
    pasted: Arc<Mutex<Vec<String>>>,
    copied_files: Arc<Mutex<Vec<PathBuf>>>,
    pasted_files: Arc<Mutex<Vec<PathBuf>>>,
    change_token: Arc<AtomicU64>,
    fail_copy_file: bool,
    fail_paste_shortcut: bool,
}

impl TranscriptClipboardBackend for FileTrackingClipboard {
    fn paste_transcript(&mut self, text: &str) -> bool {
        self.pasted.lock().unwrap().push(text.to_owned());
        self.change_token.fetch_add(1, Ordering::SeqCst);
        true
    }

    fn copy_transcript(&mut self, _text: &str) -> bool {
        self.change_token.fetch_add(1, Ordering::SeqCst);
        true
    }

    fn copy_file(&mut self, path: &Path) -> Result<Option<u64>, String> {
        if self.fail_copy_file {
            return Err("simulated clipboard error".to_owned());
        }
        self.copied_files.lock().unwrap().push(path.to_path_buf());
        let next = self.change_token.fetch_add(1, Ordering::SeqCst) + 1;
        Ok(Some(next))
    }

    fn paste_file(
        &mut self,
        path: &Path,
        cancel_flag: Option<&std::sync::atomic::AtomicBool>,
    ) -> Result<FilePasteResult, String> {
        let change_token = self.copy_file(path)?;
        if cancel_flag.is_some_and(|flag| flag.load(Ordering::Acquire)) {
            return Ok(FilePasteResult::Cancelled { change_token });
        }
        if self.fail_paste_shortcut {
            return Ok(FilePasteResult::CopiedOnly {
                change_token,
                error: "simulated accessibility denial".to_owned(),
            });
        }
        self.pasted_files.lock().unwrap().push(path.to_path_buf());
        Ok(FilePasteResult::Pasted { change_token })
    }

    fn clipboard_change_token(&self) -> Option<u64> {
        Some(self.change_token.load(Ordering::SeqCst))
    }

    fn read_file(&self) -> Result<Option<PathBuf>, String> {
        Ok(self.copied_files.lock().unwrap().last().cloned())
    }
}

#[tokio::test]
async fn audio_clipboard_mode_skips_transcription_copies_wav_and_deletes_on_clipboard_change() {
    let dir = TempDir::new("audio-clipboard-ok");
    let clip_dir = TempDir::new("audio-clipboard-files");
    let store = Arc::new(PreferencesStore::new(dir.path()));
    let pasted = Arc::new(Mutex::new(Vec::new()));
    let copied_files = Arc::new(Mutex::new(Vec::new()));
    let change_token = Arc::new(AtomicU64::new(10));
    let clipboard: SharedClipboard = Arc::new(Mutex::new(FileTrackingClipboard {
        pasted: Arc::clone(&pasted),
        copied_files: Arc::clone(&copied_files),
        pasted_files: Arc::new(Mutex::new(Vec::new())),
        change_token: Arc::clone(&change_token),
        fail_copy_file: false,
        fail_paste_shortcut: false,
    }));
    let permissions: Arc<dyn PermissionsChecker> = Arc::new(StaticPermissions {
        mic: MicrophonePermissionStatus::Authorized,
    });
    let platform = DaemonPlatform {
        app_detector: Arc::new(StaticAppDetector {
            app_id: Some("com.apple.Safari".into()),
            app_label: Some("Safari".into()),
        }),
        sound: Arc::new(NoopSoundPlayer),
        hotkeys: Arc::new(NoopHotkeyBackend),
        permissions: Arc::clone(&permissions),
        clipboard,
        platform_kind: PlatformKind::MacOs,
    };

    let audio_factory = Arc::new(SyntheticAudioFactory::new(16_000, 1600, 2));

    // Deliberately configure cloud OpenAI + LLM refine WITHOUT any API keys; AudioClipboard
    // must skip transcription and refinement completely without failing.
    let backend = LiveDictationBackend::with_components(
        dir.path(),
        permissions,
        audio_factory,
        None,
        ProviderEndpoints::default(),
    )
    .unwrap();
    backend.set_clipboard_audio_dir(clip_dir.path());

    let mut config = DaemonConfig {
        recording_mode: RecordingMode::AudioClipboard,
        mode: DaemonMode::OpenAi,
        streaming: true,
        refine: true,
        auto_paste: true,
        ..DaemonConfig::default()
    };
    config.timings.done_display_hold = Duration::from_millis(20);

    let runtime = DaemonRuntime::spawn(
        store,
        config,
        platform,
        Arc::new(backend.clone()),
        DaemonRuntimeOptions {
            enable_ipc: false,
            enable_reload_watcher: false,
            clipboard_watch_interval: Duration::from_millis(25),
            clipboard_audio_delete_delay: Duration::from_millis(300),
            ..DaemonRuntimeOptions::default()
        },
    )
    .await;
    let handle = runtime.handle();
    let mut events = handle.subscribe();

    // 1. First recording: copied as valid WAV, no text paste, no history entry.
    handle.start_recording();
    next_matching_event(&mut events, |e| {
        matches!(
            e,
            DaemonEvent::StateChanged {
                state: AppState::Recording,
                ..
            }
        )
    })
    .await;
    handle.stop_recording();

    let saving_evt = next_matching_event(&mut events, |e| {
        matches!(
            e,
            DaemonEvent::StateChanged {
                state: AppState::Transcribing,
                ..
            }
        )
    })
    .await;
    match saving_evt {
        DaemonEvent::StateChanged { detail, .. } => {
            assert_eq!(
                detail.as_deref(),
                Some(pulsescribe_core::overlay_feedback::SAVING_AUDIO)
            );
        }
        other => panic!("unexpected event: {other:?}"),
    }

    let done_evt = next_matching_event(&mut events, |e| {
        matches!(
            e,
            DaemonEvent::StateChanged {
                state: AppState::Done,
                ..
            }
        )
    })
    .await;
    match done_evt {
        DaemonEvent::StateChanged { detail, .. } => {
            assert_eq!(
                detail.as_deref(),
                Some(pulsescribe_core::transcript_delivery::AUDIO_COPIED)
            );
        }
        other => panic!("unexpected event: {other:?}"),
    }

    assert!(pasted.lock().unwrap().is_empty());
    let first_path = {
        let files = copied_files.lock().unwrap();
        assert_eq!(files.len(), 1);
        files[0].clone()
    };
    assert!(
        first_path.exists(),
        "WAV file must exist while on clipboard"
    );
    let decoded = pulsescribe_audio::read_wav(&first_path).expect("copied file must be valid WAV");
    assert_eq!(decoded.sample_rate(), 16_000);
    assert_eq!(decoded.channels(), 1);
    assert!(!decoded.samples().is_empty());

    let history = HistoryStore::new(dir.path()).get_recent_transcripts(10);
    assert!(
        history.is_empty(),
        "audio clipboard mode must not write transcript history"
    );

    // 2. While clipboard token stays unchanged across several poll ticks, file stays alive.
    tokio::time::sleep(Duration::from_millis(90)).await;
    assert!(
        first_path.exists(),
        "WAV file must remain available as long as it is in the clipboard"
    );

    // 3. Second recording replaces the first: first file is automatically removed, second exists.
    next_matching_event(&mut events, |e| {
        matches!(
            e,
            DaemonEvent::StateChanged {
                state: AppState::Idle,
                ..
            }
        )
    })
    .await;
    handle.start_recording();
    next_matching_event(&mut events, |e| {
        matches!(
            e,
            DaemonEvent::StateChanged {
                state: AppState::Recording,
                ..
            }
        )
    })
    .await;
    handle.stop_recording();
    next_matching_event(&mut events, |e| {
        matches!(
            e,
            DaemonEvent::StateChanged {
                state: AppState::Done,
                ..
            }
        )
    })
    .await;

    let second_path = {
        let files = copied_files.lock().unwrap();
        assert_eq!(files.len(), 2);
        files[1].clone()
    };
    assert_ne!(first_path, second_path);
    assert!(second_path.exists());
    assert!(
        first_path.exists(),
        "a replaced WAV must stay readable for a while so a pending paste can finish"
    );

    let mut first_removed = false;
    for _ in 0..40 {
        if !first_path.exists() {
            first_removed = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    assert!(
        first_removed,
        "first WAV file should be deleted when replaced by a newer recording"
    );

    // 4. Simulate another app overwriting the clipboard: second file must be deleted automatically.
    change_token.fetch_add(1, Ordering::SeqCst);
    let mut second_removed = false;
    for _ in 0..40 {
        if !second_path.exists() {
            second_removed = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        second_removed,
        "WAV file must be automatically deleted once clipboard contents change"
    );

    runtime.shutdown().await;
    backend.shutdown().await;
}

#[tokio::test]
async fn audio_clipboard_mode_cleans_up_temp_file_when_clipboard_write_fails() {
    let dir = TempDir::new("audio-clipboard-err");
    let clip_dir = TempDir::new("audio-clipboard-err-files");
    let store = Arc::new(PreferencesStore::new(dir.path()));
    let clipboard: SharedClipboard = Arc::new(Mutex::new(FileTrackingClipboard {
        pasted: Arc::new(Mutex::new(Vec::new())),
        copied_files: Arc::new(Mutex::new(Vec::new())),
        pasted_files: Arc::new(Mutex::new(Vec::new())),
        change_token: Arc::new(AtomicU64::new(1)),
        fail_copy_file: true,
        fail_paste_shortcut: false,
    }));
    let permissions: Arc<dyn PermissionsChecker> = Arc::new(StaticPermissions {
        mic: MicrophonePermissionStatus::Authorized,
    });
    let platform = DaemonPlatform {
        app_detector: Arc::new(StaticAppDetector {
            app_id: None,
            app_label: None,
        }),
        sound: Arc::new(NoopSoundPlayer),
        hotkeys: Arc::new(NoopHotkeyBackend),
        permissions: Arc::clone(&permissions),
        clipboard,
        platform_kind: PlatformKind::MacOs,
    };
    let audio_factory = Arc::new(SyntheticAudioFactory::new(16_000, 1600, 1));
    let backend = LiveDictationBackend::with_components(
        dir.path(),
        permissions,
        audio_factory,
        None,
        ProviderEndpoints::default(),
    )
    .unwrap();
    backend.set_clipboard_audio_dir(clip_dir.path());

    let config = DaemonConfig {
        recording_mode: RecordingMode::AudioClipboard,
        ..DaemonConfig::default()
    };
    let runtime = DaemonRuntime::spawn(
        store,
        config,
        platform,
        Arc::new(backend.clone()),
        DaemonRuntimeOptions {
            enable_ipc: false,
            enable_reload_watcher: false,
            ..DaemonRuntimeOptions::default()
        },
    )
    .await;
    let handle = runtime.handle();
    let mut events = handle.subscribe();

    handle.start_recording();
    next_matching_event(&mut events, |e| {
        matches!(
            e,
            DaemonEvent::StateChanged {
                state: AppState::Recording,
                ..
            }
        )
    })
    .await;
    handle.stop_recording();

    let err_evt = next_matching_event(&mut events, |e| {
        matches!(
            e,
            DaemonEvent::StateChanged {
                state: AppState::Error,
                ..
            }
        )
    })
    .await;
    match err_evt {
        DaemonEvent::StateChanged { detail, .. } => {
            assert_eq!(
                detail.as_deref(),
                Some(pulsescribe_core::transcript_delivery::AUDIO_COPY_FAILED)
            );
        }
        other => panic!("unexpected event: {other:?}"),
    }

    let remaining: Vec<_> = fs::read_dir(clip_dir.path()).unwrap().flatten().collect();
    assert!(
        remaining.is_empty(),
        "failed clipboard copy must not leave temp WAV files behind: {remaining:?}"
    );

    runtime.shutdown().await;
    backend.shutdown().await;
}

#[tokio::test]
async fn daemon_adopts_preserved_clipboard_audio_on_startup_and_deletes_on_change() {
    let dir = TempDir::new("audio-clipboard-adopt");
    let clip_dir = pulsescribe_daemon::clipboard_audio_dir_for_config(dir.path());
    let (preserved, mut w1) =
        pulsescribe_daemon::create_clipboard_audio_wav_writer(&clip_dir).unwrap();
    w1.push_samples(&[0.2_f32; 800]).unwrap();
    w1.finalize().unwrap();
    let (orphan, mut w2) =
        pulsescribe_daemon::create_clipboard_audio_wav_writer(&clip_dir).unwrap();
    w2.push_samples(&[0.2_f32; 800]).unwrap();
    w2.finalize().unwrap();

    // Startup cleanup deletes orphan while keeping the file still on the clipboard.
    let removed =
        pulsescribe_daemon::cleanup_orphaned_clipboard_audio_files(&clip_dir, Some(&preserved));
    assert_eq!(removed, 1);
    assert!(!orphan.exists());
    assert!(preserved.exists());

    let store = Arc::new(PreferencesStore::new(dir.path()));
    let change_token = Arc::new(AtomicU64::new(42));
    let clipboard: SharedClipboard = Arc::new(Mutex::new(FileTrackingClipboard {
        pasted: Arc::new(Mutex::new(Vec::new())),
        copied_files: Arc::new(Mutex::new(vec![preserved.clone()])),
        pasted_files: Arc::new(Mutex::new(Vec::new())),
        change_token: Arc::clone(&change_token),
        fail_copy_file: false,
        fail_paste_shortcut: false,
    }));
    let permissions: Arc<dyn PermissionsChecker> = Arc::new(StaticPermissions {
        mic: MicrophonePermissionStatus::Authorized,
    });
    let platform = DaemonPlatform {
        app_detector: Arc::new(StaticAppDetector {
            app_id: None,
            app_label: None,
        }),
        sound: Arc::new(NoopSoundPlayer),
        hotkeys: Arc::new(NoopHotkeyBackend),
        permissions: Arc::clone(&permissions),
        clipboard,
        platform_kind: PlatformKind::MacOs,
    };
    let audio_factory = Arc::new(SyntheticAudioFactory::new(16_000, 1600, 1));
    let backend = LiveDictationBackend::with_components(
        dir.path(),
        permissions,
        audio_factory,
        None,
        ProviderEndpoints::default(),
    )
    .unwrap();

    let runtime = DaemonRuntime::spawn(
        store,
        DaemonConfig::default(),
        platform,
        Arc::new(backend.clone()),
        DaemonRuntimeOptions {
            enable_ipc: false,
            enable_reload_watcher: false,
            clipboard_watch_interval: Duration::from_millis(20),
            clipboard_audio_delete_delay: Duration::from_millis(20),
            ..DaemonRuntimeOptions::default()
        },
    )
    .await;

    // Preserved file stays alive while token is unchanged, then deletes once clipboard changes.
    tokio::time::sleep(Duration::from_millis(70)).await;
    assert!(preserved.exists());

    change_token.fetch_add(1, Ordering::SeqCst);
    let mut deleted = false;
    for _ in 0..40 {
        if !preserved.exists() {
            deleted = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    assert!(
        deleted,
        "adopted clipboard audio file must delete automatically when clipboard changes"
    );

    runtime.shutdown().await;
    backend.shutdown().await;
    let _ = fs::remove_dir_all(&clip_dir);
}

#[tokio::test]
async fn audio_clipboard_auto_paste_pastes_file_and_preserves_until_clipboard_changes() {
    let dir = TempDir::new("audio-auto-paste-ok");
    let clip_dir = TempDir::new("audio-auto-paste-files");
    let store = Arc::new(PreferencesStore::new(dir.path()));
    let copied_files = Arc::new(Mutex::new(Vec::new()));
    let pasted_files = Arc::new(Mutex::new(Vec::new()));
    let change_token = Arc::new(AtomicU64::new(5));
    let clipboard: SharedClipboard = Arc::new(Mutex::new(FileTrackingClipboard {
        pasted: Arc::new(Mutex::new(Vec::new())),
        copied_files: Arc::clone(&copied_files),
        pasted_files: Arc::clone(&pasted_files),
        change_token: Arc::clone(&change_token),
        fail_copy_file: false,
        fail_paste_shortcut: false,
    }));
    let permissions: Arc<dyn PermissionsChecker> = Arc::new(StaticPermissions {
        mic: MicrophonePermissionStatus::Authorized,
    });
    let platform = DaemonPlatform {
        app_detector: Arc::new(StaticAppDetector {
            app_id: Some("com.apple.Safari".into()),
            app_label: Some("Safari".into()),
        }),
        sound: Arc::new(NoopSoundPlayer),
        hotkeys: Arc::new(NoopHotkeyBackend),
        permissions: Arc::clone(&permissions),
        clipboard,
        platform_kind: PlatformKind::MacOs,
    };
    let audio_factory = Arc::new(SyntheticAudioFactory::new(16_000, 1600, 2));
    let backend = LiveDictationBackend::with_components(
        dir.path(),
        permissions,
        audio_factory,
        None,
        ProviderEndpoints::default(),
    )
    .unwrap();
    backend.set_clipboard_audio_dir(clip_dir.path());

    let mut config = DaemonConfig {
        recording_mode: RecordingMode::AudioClipboard,
        audio_auto_paste: true,
        ..DaemonConfig::default()
    };
    config.timings.done_display_hold = Duration::from_millis(20);

    let runtime = DaemonRuntime::spawn(
        store,
        config,
        platform,
        Arc::new(backend.clone()),
        DaemonRuntimeOptions {
            enable_ipc: false,
            enable_reload_watcher: false,
            clipboard_watch_interval: Duration::from_millis(20),
            clipboard_audio_delete_delay: Duration::from_millis(20),
            ..DaemonRuntimeOptions::default()
        },
    )
    .await;
    let handle = runtime.handle();
    let mut events = handle.subscribe();

    handle.start_recording();
    next_matching_event(&mut events, |e| {
        matches!(
            e,
            DaemonEvent::StateChanged {
                state: AppState::Recording,
                ..
            }
        )
    })
    .await;
    handle.stop_recording();

    let done_evt = next_matching_event(&mut events, |e| {
        matches!(
            e,
            DaemonEvent::StateChanged {
                state: AppState::Done,
                ..
            }
        )
    })
    .await;
    match done_evt {
        DaemonEvent::StateChanged { detail, .. } => {
            assert_eq!(detail.as_deref(), Some("Audio pasted into Safari"));
        }
        other => panic!("unexpected event: {other:?}"),
    }

    let pasted_path = {
        let files = pasted_files.lock().unwrap();
        assert_eq!(files.len(), 1);
        files[0].clone()
    };
    assert!(
        pasted_path.exists(),
        "auto-pasted WAV must stay on disk while referenced by the clipboard"
    );

    change_token.fetch_add(1, Ordering::SeqCst);
    let mut deleted = false;
    for _ in 0..40 {
        if !pasted_path.exists() {
            deleted = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    assert!(
        deleted,
        "auto-pasted WAV must be deleted once clipboard contents change"
    );

    runtime.shutdown().await;
    backend.shutdown().await;
}

#[tokio::test]
async fn audio_clipboard_auto_paste_shortcut_failure_keeps_file_tracked_for_manual_paste() {
    let dir = TempDir::new("audio-auto-paste-fallback");
    let clip_dir = TempDir::new("audio-auto-paste-fallback-files");
    let store = Arc::new(PreferencesStore::new(dir.path()));
    let copied_files = Arc::new(Mutex::new(Vec::new()));
    let change_token = Arc::new(AtomicU64::new(7));
    let clipboard: SharedClipboard = Arc::new(Mutex::new(FileTrackingClipboard {
        pasted: Arc::new(Mutex::new(Vec::new())),
        copied_files: Arc::clone(&copied_files),
        pasted_files: Arc::new(Mutex::new(Vec::new())),
        change_token: Arc::clone(&change_token),
        fail_copy_file: false,
        fail_paste_shortcut: true,
    }));
    let permissions: Arc<dyn PermissionsChecker> = Arc::new(StaticPermissions {
        mic: MicrophonePermissionStatus::Authorized,
    });
    let platform = DaemonPlatform {
        app_detector: Arc::new(StaticAppDetector {
            app_id: None,
            app_label: None,
        }),
        sound: Arc::new(NoopSoundPlayer),
        hotkeys: Arc::new(NoopHotkeyBackend),
        permissions: Arc::clone(&permissions),
        clipboard,
        platform_kind: PlatformKind::MacOs,
    };
    let audio_factory = Arc::new(SyntheticAudioFactory::new(16_000, 1600, 1));
    let backend = LiveDictationBackend::with_components(
        dir.path(),
        permissions,
        audio_factory,
        None,
        ProviderEndpoints::default(),
    )
    .unwrap();
    backend.set_clipboard_audio_dir(clip_dir.path());

    let config = DaemonConfig {
        recording_mode: RecordingMode::AudioClipboard,
        audio_auto_paste: true,
        ..DaemonConfig::default()
    };
    let runtime = DaemonRuntime::spawn(
        store,
        config,
        platform,
        Arc::new(backend.clone()),
        DaemonRuntimeOptions {
            enable_ipc: false,
            enable_reload_watcher: false,
            clipboard_watch_interval: Duration::from_millis(20),
            clipboard_audio_delete_delay: Duration::from_millis(20),
            ..DaemonRuntimeOptions::default()
        },
    )
    .await;
    let handle = runtime.handle();
    let mut events = handle.subscribe();

    handle.start_recording();
    next_matching_event(&mut events, |e| {
        matches!(
            e,
            DaemonEvent::StateChanged {
                state: AppState::Recording,
                ..
            }
        )
    })
    .await;
    handle.stop_recording();

    let err_evt = next_matching_event(&mut events, |e| {
        matches!(
            e,
            DaemonEvent::StateChanged {
                state: AppState::Error,
                ..
            }
        )
    })
    .await;
    match err_evt {
        DaemonEvent::StateChanged { detail, .. } => {
            assert_eq!(
                detail.as_deref(),
                Some(pulsescribe_core::transcript_delivery::AUDIO_PASTE_FAILED_MACOS)
            );
            assert_eq!(
                detail
                    .as_deref()
                    .and_then(pulsescribe_core::transcript_delivery::delivery_hint),
                Some(pulsescribe_core::transcript_delivery::AUDIO_PASTE_FAILED_HINT)
            );
        }
        other => panic!("unexpected event: {other:?}"),
    }

    let copied_path = {
        let files = copied_files.lock().unwrap();
        assert_eq!(files.len(), 1);
        files[0].clone()
    };
    assert!(
        copied_path.exists(),
        "WAV must remain available for manual Cmd+V after paste-shortcut failure"
    );

    change_token.fetch_add(1, Ordering::SeqCst);
    let mut deleted = false;
    for _ in 0..40 {
        if !copied_path.exists() {
            deleted = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    assert!(
        deleted,
        "fallback WAV must still auto-delete once clipboard contents change"
    );

    runtime.shutdown().await;
    backend.shutdown().await;
}

#[tokio::test]
async fn secondary_hotkey_triggers_audio_clipboard_when_primary_mode_is_transcribe() {
    struct ManualHotkeyBackend {
        callback: Mutex<Option<pulsescribe_platform::HotkeyCallback>>,
    }
    struct NoopReg;
    impl pulsescribe_platform::HotkeyRegistration for NoopReg {
        fn unregister(&mut self) -> Result<(), pulsescribe_platform::PlatformError> {
            Ok(())
        }
    }
    impl pulsescribe_platform::HotkeyBackend for ManualHotkeyBackend {
        fn register(
            &self,
            _binding: &pulsescribe_platform::HotkeyBinding,
            on_event: pulsescribe_platform::HotkeyCallback,
        ) -> Result<
            Box<dyn pulsescribe_platform::HotkeyRegistration>,
            pulsescribe_platform::PlatformError,
        > {
            *self.callback.lock().unwrap() = Some(on_event);
            Ok(Box::new(NoopReg))
        }
    }
    impl ManualHotkeyBackend {
        fn emit(&self, event: pulsescribe_platform::HotkeyEvent) {
            let cb = self.callback.lock().unwrap().clone().expect("registered");
            cb(event);
        }
    }

    let dir = TempDir::new("secondary-hotkey-audio");
    let clip_dir = TempDir::new("secondary-hotkey-audio-files");
    let store = Arc::new(PreferencesStore::new(dir.path()));
    let copied_files = Arc::new(Mutex::new(Vec::new()));
    let pasted_files = Arc::new(Mutex::new(Vec::new()));
    let change_token = Arc::new(AtomicU64::new(300));
    let clipboard: SharedClipboard = Arc::new(Mutex::new(FileTrackingClipboard {
        pasted: Arc::new(Mutex::new(Vec::new())),
        copied_files: Arc::clone(&copied_files),
        pasted_files: Arc::clone(&pasted_files),
        change_token: Arc::clone(&change_token),
        fail_copy_file: false,
        fail_paste_shortcut: false,
    }));
    let hotkeys = Arc::new(ManualHotkeyBackend {
        callback: Mutex::new(None),
    });
    let permissions: Arc<dyn PermissionsChecker> = Arc::new(StaticPermissions {
        mic: MicrophonePermissionStatus::Authorized,
    });
    let platform = DaemonPlatform {
        app_detector: Arc::new(StaticAppDetector {
            app_id: None,
            app_label: Some("Safari".to_owned()),
        }),
        sound: Arc::new(NoopSoundPlayer),
        hotkeys: Arc::clone(&hotkeys) as Arc<dyn pulsescribe_platform::HotkeyBackend>,
        permissions: Arc::clone(&permissions),
        clipboard,
        platform_kind: PlatformKind::MacOs,
    };
    let audio_factory = Arc::new(SyntheticAudioFactory::new(16_000, 1600, 1));
    let backend = LiveDictationBackend::with_components(
        dir.path(),
        permissions,
        audio_factory,
        None,
        ProviderEndpoints::default(),
    )
    .unwrap();
    backend.set_clipboard_audio_dir(clip_dir.path());

    // Primary mode is Transcribe (with NO API keys!) while secondary hotkey triggers AudioClipboard.
    let config = DaemonConfig {
        recording_mode: RecordingMode::Transcribe,
        audio_auto_paste: true,
        hotkeys: pulsescribe_platform::HotkeyBinding::with_secondary(
            None,
            Some("fn".into()),
            Some("f18".into()),
            None,
        ),
        ..DaemonConfig::default()
    };
    let runtime = DaemonRuntime::spawn(
        store,
        config,
        platform,
        Arc::new(backend.clone()),
        DaemonRuntimeOptions {
            enable_ipc: false,
            enable_reload_watcher: false,
            clipboard_watch_interval: Duration::from_millis(20),
            clipboard_audio_delete_delay: Duration::from_millis(20),
            ..DaemonRuntimeOptions::default()
        },
    )
    .await;
    let handle = runtime.handle();
    let mut events = handle.subscribe();

    hotkeys.emit(pulsescribe_platform::HotkeyEvent::SecondaryToggle);
    next_matching_event(&mut events, |e| {
        matches!(
            e,
            DaemonEvent::StateChanged {
                state: AppState::Recording,
                ..
            }
        )
    })
    .await;
    hotkeys.emit(pulsescribe_platform::HotkeyEvent::SecondaryToggle);

    let done_evt = next_matching_event(&mut events, |e| {
        matches!(
            e,
            DaemonEvent::StateChanged {
                state: AppState::Done,
                ..
            }
        )
    })
    .await;
    match done_evt {
        DaemonEvent::StateChanged { detail, .. } => {
            assert_eq!(detail.as_deref(), Some("Audio pasted into Safari"));
        }
        other => panic!("unexpected event: {other:?}"),
    }

    let pasted_path = {
        let files = pasted_files.lock().unwrap();
        assert_eq!(files.len(), 1);
        files[0].clone()
    };
    assert!(pasted_path.exists());

    change_token.fetch_add(1, Ordering::SeqCst);
    let mut deleted = false;
    for _ in 0..40 {
        if !pasted_path.exists() {
            deleted = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    assert!(
        deleted,
        "secondary-hotkey WAV must auto-delete once clipboard changes"
    );

    runtime.shutdown().await;
    backend.shutdown().await;
}

/// Yields one speech chunk and then reports a lost device, like an unplugged headset.
struct DisconnectingAudioSource {
    chunk: Option<Vec<f32>>,
}

impl AudioSource for DisconnectingAudioSource {
    fn sample_rate(&self) -> u32 {
        16_000
    }

    fn drain_into(&mut self, out: &mut Vec<f32>) -> usize {
        self.chunk.take().map_or(0, |chunk| {
            out.extend_from_slice(&chunk);
            chunk.len()
        })
    }

    fn latest_rms(&self) -> f32 {
        0.0
    }

    fn take_error(&self) -> Option<String> {
        self.chunk.is_none().then(|| "device disconnected".into())
    }
}

struct DisconnectingAudioFactory;

impl AudioSourceFactory for DisconnectingAudioFactory {
    fn open(&self, _device_name: Option<&str>) -> Result<Box<dyn AudioSource>, AudioError> {
        Ok(Box::new(DisconnectingAudioSource {
            chunk: Some(vec![0.25; 1600]),
        }))
    }
}

#[tokio::test]
async fn audio_clipboard_keeps_recording_when_microphone_disconnects() {
    let dir = TempDir::new("audio-clipboard-interrupted");
    let clip_dir = TempDir::new("audio-clipboard-interrupted-files");
    let copied_files = Arc::new(Mutex::new(Vec::new()));
    let pasted_files = Arc::new(Mutex::new(Vec::new()));
    let change_token = Arc::new(AtomicU64::new(1));
    let clipboard: SharedClipboard = Arc::new(Mutex::new(FileTrackingClipboard {
        pasted: Arc::new(Mutex::new(Vec::new())),
        copied_files: Arc::clone(&copied_files),
        pasted_files: Arc::clone(&pasted_files),
        change_token: Arc::clone(&change_token),
        fail_copy_file: false,
        fail_paste_shortcut: false,
    }));
    let permissions: Arc<dyn PermissionsChecker> = Arc::new(StaticPermissions {
        mic: MicrophonePermissionStatus::Authorized,
    });
    let platform = DaemonPlatform {
        app_detector: Arc::new(StaticAppDetector {
            app_id: None,
            app_label: None,
        }),
        sound: Arc::new(NoopSoundPlayer),
        hotkeys: Arc::new(NoopHotkeyBackend),
        permissions: Arc::clone(&permissions),
        clipboard,
        platform_kind: PlatformKind::MacOs,
    };
    let backend = LiveDictationBackend::with_components(
        dir.path(),
        permissions,
        Arc::new(DisconnectingAudioFactory),
        None,
        ProviderEndpoints::default(),
    )
    .unwrap();
    backend.set_clipboard_audio_dir(clip_dir.path());

    let runtime = DaemonRuntime::spawn(
        Arc::new(PreferencesStore::new(dir.path())),
        DaemonConfig {
            recording_mode: RecordingMode::AudioClipboard,
            audio_auto_paste: true,
            ..DaemonConfig::default()
        },
        platform,
        Arc::new(backend.clone()),
        DaemonRuntimeOptions {
            enable_ipc: false,
            enable_reload_watcher: false,
            clipboard_watch_interval: Duration::from_millis(10),
            clipboard_audio_delete_delay: Duration::from_secs(60),
            ..DaemonRuntimeOptions::default()
        },
    )
    .await;
    let handle = runtime.handle();
    let mut events = handle.subscribe();

    // The recording is never stopped by the user; the device error ends it.
    handle.start_recording();
    let evt = next_matching_event(&mut events, |e| {
        matches!(
            e,
            DaemonEvent::StateChanged {
                state: AppState::Error,
                ..
            }
        )
    })
    .await;
    match evt {
        DaemonEvent::StateChanged { detail, .. } => assert_eq!(
            detail.as_deref(),
            Some(pulsescribe_core::transcript_delivery::AUDIO_INTERRUPTED)
        ),
        other => panic!("unexpected event: {other:?}"),
    }
    assert!(
        pasted_files.lock().unwrap().is_empty(),
        "an interrupted recording must never be pasted automatically"
    );
    let path = copied_files.lock().unwrap()[0].clone();
    let decoded = pulsescribe_audio::read_wav(&path).expect("partial WAV must be valid");
    assert_eq!(decoded.samples().len(), 1600);

    // Still readable after leaving the clipboard, but removed when the daemon exits.
    change_token.fetch_add(1, Ordering::SeqCst);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(path.exists());
    runtime.shutdown().await;
    backend.shutdown().await;
    assert!(!path.exists());
}

/// Clipboard contents, files, and history after one audio-clipboard run with `audio_refine`.
struct AudioRefineRun {
    final_state: AppState,
    detail: Option<String>,
    pasted: Vec<String>,
    copied_files: Vec<PathBuf>,
    pasted_files: Vec<PathBuf>,
    temp_files: usize,
    history: Vec<pulsescribe_core::TranscriptEntry>,
}

/// `local` is the configured transcription provider; without it, Deepgram has no key and fails.
async fn run_audio_refine(
    tag: &str,
    refine_url: &str,
    local: Option<Arc<dyn LocalTranscriber>>,
) -> AudioRefineRun {
    let dir = TempDir::new(tag);
    let clip_dir = TempDir::new(&format!("{tag}-files"));
    let pasted = Arc::new(Mutex::new(Vec::new()));
    let copied_files = Arc::new(Mutex::new(Vec::new()));
    let pasted_files = Arc::new(Mutex::new(Vec::new()));
    let clipboard: SharedClipboard = Arc::new(Mutex::new(FileTrackingClipboard {
        pasted: Arc::clone(&pasted),
        copied_files: Arc::clone(&copied_files),
        pasted_files: Arc::clone(&pasted_files),
        change_token: Arc::new(AtomicU64::new(1)),
        fail_copy_file: false,
        fail_paste_shortcut: false,
    }));
    let permissions: Arc<dyn PermissionsChecker> = Arc::new(StaticPermissions {
        mic: MicrophonePermissionStatus::Authorized,
    });
    let platform = DaemonPlatform {
        app_detector: Arc::new(StaticAppDetector {
            app_id: Some("Mail".to_owned()),
            app_label: Some("Apple Mail".to_owned()),
        }),
        sound: Arc::new(NoopSoundPlayer),
        hotkeys: Arc::new(NoopHotkeyBackend),
        permissions: Arc::clone(&permissions),
        clipboard,
        platform_kind: PlatformKind::MacOs,
    };
    let backend = LiveDictationBackend::with_components(
        dir.path(),
        permissions,
        Arc::new(SyntheticAudioFactory::new(16_000, 1600, 2)),
        local.clone(),
        ProviderEndpoints::default(),
    )
    .unwrap();
    backend.set_clipboard_audio_dir(clip_dir.path());

    let config = DaemonConfig {
        mode: if local.is_some() {
            DaemonMode::Local
        } else {
            DaemonMode::Deepgram
        },
        recording_mode: RecordingMode::AudioClipboard,
        audio_auto_paste: true,
        audio_refine: true,
        refine_provider: Some("openai_compatible".to_owned()),
        refine_model: Some("audio-model".to_owned()),
        ..DaemonConfig::default()
    }
    .with_provider_env("PULSESCRIBE_REFINE_BASE_URL", refine_url)
    .with_provider_env("PULSESCRIBE_REFINE_REASONING_EFFORT", "low");
    let runtime = DaemonRuntime::spawn(
        Arc::new(PreferencesStore::new(dir.path())),
        config,
        platform,
        Arc::new(backend.clone()),
        DaemonRuntimeOptions {
            enable_ipc: false,
            enable_reload_watcher: false,
            ..DaemonRuntimeOptions::default()
        },
    )
    .await;
    let handle = runtime.handle();
    let mut events = handle.subscribe();

    handle.start_recording();
    next_matching_event(&mut events, |e| {
        matches!(
            e,
            DaemonEvent::StateChanged {
                state: AppState::Recording,
                ..
            }
        )
    })
    .await;
    handle.stop_recording();
    next_matching_event(&mut events, |e| {
        matches!(
            e,
            DaemonEvent::StateChanged {
                state: AppState::Refining,
                ..
            }
        )
    })
    .await;
    let finished = next_matching_event(&mut events, |e| {
        matches!(
            e,
            DaemonEvent::StateChanged {
                state: AppState::Done | AppState::Error | AppState::NoSpeech,
                ..
            }
        )
    })
    .await;
    let DaemonEvent::StateChanged {
        state: final_state,
        detail,
        ..
    } = finished
    else {
        unreachable!("filtered above");
    };
    let temp_files = fs::read_dir(clip_dir.path()).unwrap().count();
    runtime.shutdown().await;
    backend.shutdown().await;

    let run = AudioRefineRun {
        final_state,
        detail,
        pasted: pasted.lock().unwrap().clone(),
        copied_files: copied_files.lock().unwrap().clone(),
        pasted_files: pasted_files.lock().unwrap().clone(),
        temp_files,
        history: HistoryStore::new(dir.path()).get_recent_transcripts(5),
    };
    run
}

#[tokio::test]
async fn audio_refine_sends_recording_with_app_prompt_and_pastes_text() {
    let (url, req_rx) = spawn_http_mock(
        r#"{"choices":[{"finish_reason":"stop","message":{"content":"Hallo Welt."}}]}"#,
    )
    .await;
    let run = run_audio_refine("audio-refine-ok", &url, None).await;

    assert_eq!(run.final_state, AppState::Done);
    assert_eq!(run.pasted, ["Hallo Welt."]);
    assert!(run.copied_files.is_empty());
    assert_eq!(run.temp_files, 0, "the recording is deleted after success");
    assert_eq!(run.history.len(), 1);
    assert_eq!(run.history[0].text, "Hallo Welt.");
    assert_eq!(run.history[0].mode.as_deref(), Some("audio_clipboard"));
    assert!(run.history[0].refined);

    let request = req_rx.await.unwrap();
    assert!(request.starts_with("POST /v1/chat/completions HTTP/1.1"));
    assert!(
        request.contains("E-Mail"),
        "frontmost Mail selects the email prompt"
    );
    assert!(request.contains(r#""reasoning_effort":"low""#));
    // "OggS" + version byte, base64-encoded.
    assert!(request.contains(r#""format":"ogg""#) && request.contains("T2dnUw"));
}

#[tokio::test]
async fn audio_refine_copies_recording_when_no_provider_can_transcribe_it() {
    let (url, _req_rx) = spawn_http_mock(r#"{"error":{"message":"audio not supported"}}"#).await;
    let run = run_audio_refine("audio-refine-err", &url, None).await;

    assert_eq!(run.final_state, AppState::Error);
    assert_eq!(
        run.detail.as_deref(),
        Some(RefineFailure::NoAnswer.audio_copied_status().as_str())
    );
    assert_eq!(run.copied_files.len(), 1);
    assert_eq!(run.temp_files, 1, "the recording stays available");
    assert!(run.pasted.is_empty() && run.history.is_empty());
    assert!(
        run.pasted_files.is_empty(),
        "the fallback file must never be pasted automatically"
    );
}

/// Base URL of a local port nobody listens on.
async fn unreachable_url() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    format!("http://{}/v1", listener.local_addr().unwrap())
}

#[tokio::test]
async fn audio_refine_transcribes_with_the_configured_provider_when_the_server_is_unreachable() {
    let seen_sample_counts = Arc::new(Mutex::new(Vec::new()));
    let local = Arc::new(MockLocalEngine {
        seen_sample_counts: Arc::clone(&seen_sample_counts),
        response: "Hallo Welt".to_owned(),
    });
    let run = run_audio_refine(
        "audio-refine-offline",
        &unreachable_url().await,
        Some(local),
    )
    .await;

    assert_eq!(run.final_state, AppState::Done);
    assert_eq!(
        run.detail.as_deref(),
        Some(RefineFailure::Unreachable.transcribed_status().as_str())
    );
    assert_eq!(seen_sample_counts.lock().unwrap().len(), 1);
    assert_eq!(run.pasted, ["Hallo Welt"]);
    assert!(run.copied_files.is_empty());
    assert_eq!(run.temp_files, 0, "the text replaces the recording");
    assert_eq!(run.history.len(), 1);
    assert_eq!(run.history[0].mode.as_deref(), Some("local"));
    assert!(!run.history[0].refined);
}

#[tokio::test]
async fn audio_refine_keeps_the_recording_when_the_fallback_hears_nothing() {
    let local = Arc::new(MockLocalEngine {
        seen_sample_counts: Arc::default(),
        response: " ".to_owned(),
    });
    let run = run_audio_refine(
        "audio-refine-empty-fallback",
        &unreachable_url().await,
        Some(local),
    )
    .await;

    assert_eq!(run.final_state, AppState::Error);
    assert_eq!(
        run.detail.as_deref(),
        Some(RefineFailure::Unreachable.audio_copied_status().as_str())
    );
    assert_eq!(run.copied_files.len(), 1);
    assert!(run.pasted.is_empty());
}

/// Local engine whose model was never downloaded.
struct MissingModelEngine;

impl LocalTranscriber for MissingModelEngine {
    fn transcribe(&self, _request: LocalTranscriptionRequest) -> Result<String, DaemonStatusError> {
        panic!("a missing model must not be used");
    }

    fn missing_download_spec(
        &self,
        _model: Option<&str>,
    ) -> Result<Option<&'static ModelSpec>, DaemonStatusError> {
        Ok(Some(resolve_model_spec(None).unwrap()))
    }
}

#[tokio::test]
async fn audio_refine_fallback_never_downloads_a_missing_local_model() {
    let run = run_audio_refine(
        "audio-refine-missing-model",
        &unreachable_url().await,
        Some(Arc::new(MissingModelEngine)),
    )
    .await;

    assert_eq!(run.final_state, AppState::Error);
    assert_eq!(run.copied_files.len(), 1);
}
