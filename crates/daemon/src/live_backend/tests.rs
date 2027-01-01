use std::collections::VecDeque;
use std::fs;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bytes::Bytes;
use pulsescribe_audio::{encode_ogg_opus_16k_mono, AudioError, TARGET_SAMPLE_RATE};
use pulsescribe_core::daemon_status_feedback::{PRO_LICENSE_INVALID, PRO_QUOTA_EXHAUSTED};
use pulsescribe_core::transcript_delivery::RefineFailure;
use pulsescribe_core::{DaemonErrorCode, DaemonStatusError};
use pulsescribe_local_asr::{LocalAsrError, DEFAULT_LOCAL_MODEL_ID};
use pulsescribe_platform::{MicrophonePermissionStatus, PermissionsChecker};
use pulsescribe_providers::{
    build_http_client, CloudProvider, GroqProvider, OpenAiCompatibleProvider, ProviderError,
    DEFAULT_DEEPGRAM_MODEL, DEFAULT_GROQ_MODEL, DEFAULT_OPENAI_COMPATIBLE_MODEL,
    DEFAULT_OPENAI_MODEL,
};
use reqwest::Client;
use tokio::sync::{mpsc, oneshot, watch};

use crate::config::{DaemonConfig, DaemonMode};

use super::audio_io::{
    capture_batch_loop_with_limit, capture_streaming_loop, write_private_temp_recording,
    CaptureControl,
};
use super::deepgram::STREAM_AUDIO_CHANNEL_CAPACITY;
use super::local::transcribe_despite_unload;
use super::refine::{
    classify_refine_failure, map_openai_compatible_config_error, map_provider_error,
    map_transcription_error,
};
use super::*;

#[test]
fn temp_recording_is_ogg_opus_only_when_requested_and_removed_on_drop() {
    let samples = vec![0.1_f32; TARGET_SAMPLE_RATE as usize];
    for (ogg_opus, ext, magic) in [(true, "ogg", b"OggS"), (false, "wav", b"RIFF")] {
        let guard = write_private_temp_recording(&samples, ogg_opus).unwrap();
        let path = guard.path().to_path_buf();
        assert_eq!(path.extension().and_then(|e| e.to_str()), Some(ext));
        assert_eq!(&fs::read(&path).unwrap()[..4], magic);
        drop(guard);
        assert!(!path.exists(), "temp {ext} must be deleted");
    }
}

#[test]
fn debug_and_error_mappings_redact_tokens_and_response_bodies() {
    let endpoints = ProviderEndpoints {
        openai_base_url: Some("https://proxy.example/v1?token=super-secret-token".to_owned()),
        ..ProviderEndpoints::default()
    };
    let debug = format!("{endpoints:?}");
    assert!(debug.contains("openai_override: true"));
    assert!(!debug.contains("super-secret-token"));

    let api_err = ProviderError::ApiStatus {
        provider: "openai",
        status: 401,
        body: "invalid api key sk-secret-leak".to_owned(),
    };
    let mapped = map_provider_error(&api_err);
    assert_eq!(mapped.code, DaemonErrorCode::MissingApiKey);
    let detail = mapped.detail.unwrap_or_default();
    assert!(detail.contains("openai") && detail.contains("401"));
    assert!(!detail.contains("sk-secret-leak"));

    let url_err =
        ProviderError::InvalidInput("invalid url https://host?token=url-secret".to_owned());
    let mapped_url = map_openai_compatible_config_error(&url_err);
    assert_eq!(mapped_url.code, DaemonErrorCode::InvalidProvider);
    let url_detail = mapped_url.detail.unwrap_or_default();
    assert!(url_detail.contains("OPENAI_COMPATIBLE_BASE_URL"));
    assert!(!url_detail.contains("url-secret"));
}

#[test]
fn deepgram_invalid_auth_websocket_error_maps_to_missing_api_key() {
    for detail in [
        "INVALID_AUTH: Invalid credentials",
        "INVALID_AUTH",
        "Invalid credentials",
    ] {
        let err = ProviderError::WebSocket {
            provider: "deepgram",
            detail: detail.to_owned(),
        };
        let mapped = map_provider_error(&err);
        assert_eq!(mapped.code, DaemonErrorCode::MissingApiKey, "{detail}");
        assert_eq!(
            mapped.detail.as_deref(),
            Some("deepgram WebSocket authentication failed")
        );
    }

    let timeout = map_provider_error(&ProviderError::WebSocket {
        provider: "deepgram",
        detail: "WebSocket connect timed out after 10s".to_owned(),
    });
    assert_eq!(timeout.code, DaemonErrorCode::Timeout);
    assert_eq!(
        timeout.detail.as_deref(),
        Some("deepgram WebSocket connection timed out")
    );

    let conn = map_provider_error(&ProviderError::WebSocket {
        provider: "deepgram",
        detail: "connection reset by peer".to_owned(),
    });
    assert_eq!(conn.code, DaemonErrorCode::Connection);
    assert_eq!(
        conn.detail.as_deref(),
        Some("deepgram WebSocket connection failed")
    );
}

#[test]
fn pulsescribe_pro_401_and_429_map_to_license_and_quota_messages() {
    let client = build_http_client().unwrap();
    let compatible = |base_url: &str| {
        CloudProvider::OpenAiCompatible(
            OpenAiCompatibleProvider::new(client.clone(), base_url, None, None).unwrap(),
        )
    };
    let pro = compatible("https://pulsescribe.me/v1");
    let lan = compatible("http://mac-mini:7860/v1");
    let groq = CloudProvider::Groq(GroqProvider::new(client.clone(), "gsk").unwrap());
    let status = |status| ProviderError::ApiStatus {
        provider: OpenAiCompatibleProvider::NAME,
        status,
        body: "body".to_owned(),
    };

    let license = map_transcription_error(&pro, &status(401));
    assert_eq!(license.code, DaemonErrorCode::Unknown);
    assert_eq!(license.detail.as_deref(), Some(PRO_LICENSE_INVALID));
    let quota = map_transcription_error(&pro, &status(429));
    assert_eq!(quota.code, DaemonErrorCode::Unknown);
    assert_eq!(quota.detail.as_deref(), Some(PRO_QUOTA_EXHAUSTED));
    assert_eq!(
        map_transcription_error(&pro, &status(503)).code,
        DaemonErrorCode::Connection
    );

    // Every other provider keeps the generic mapping.
    for other in [&lan, &groq] {
        assert_eq!(
            map_transcription_error(other, &status(401)),
            map_provider_error(&status(401))
        );
        assert_eq!(
            map_transcription_error(other, &status(429)),
            map_provider_error(&status(429))
        );
    }
    assert_eq!(
        map_provider_error(&status(401)).code,
        DaemonErrorCode::MissingApiKey
    );
    assert_eq!(
        map_provider_error(&status(429)).code,
        DaemonErrorCode::Connection
    );
}

#[test]
fn effective_model_name_resolves_defaults_and_aliases_across_modes() {
    let mut cfg = DaemonConfig {
        mode: DaemonMode::Deepgram,
        ..DaemonConfig::default()
    };
    assert_eq!(effective_model_name(&cfg), DEFAULT_DEEPGRAM_MODEL);

    cfg.mode = DaemonMode::OpenAi;
    assert_eq!(effective_model_name(&cfg), DEFAULT_OPENAI_MODEL);

    cfg.mode = DaemonMode::Groq;
    assert_eq!(effective_model_name(&cfg), DEFAULT_GROQ_MODEL);

    cfg.mode = DaemonMode::OpenAiCompatible;
    assert_eq!(effective_model_name(&cfg), DEFAULT_OPENAI_COMPATIBLE_MODEL);
    cfg.provider_env
        .insert("OPENAI_COMPATIBLE_MODEL", "mlx-whisper");
    assert_eq!(effective_model_name(&cfg), "mlx-whisper");

    cfg.mode = DaemonMode::Local;
    cfg.model = None;
    assert_eq!(effective_model_name(&cfg), DEFAULT_LOCAL_MODEL_ID);
    cfg.model = Some("turbo".to_owned());
    assert_eq!(effective_model_name(&cfg), "large-v3-turbo");
    cfg.model = Some("parakeet-ultra".to_owned());
    assert_eq!(effective_model_name(&cfg), "parakeet-ultra");
}

struct StubPermissions;
impl PermissionsChecker for StubPermissions {
    fn microphone_status(&self) -> MicrophonePermissionStatus {
        MicrophonePermissionStatus::Authorized
    }
    fn has_accessibility(&self) -> bool {
        true
    }
    fn has_input_monitoring(&self) -> bool {
        true
    }
}

#[test]
fn unloading_the_model_mid_load_does_not_turn_a_recording_into_no_speech() {
    let cancel = AtomicBool::new(false);
    // `LocalAsrManager` reports `Cancelled` to a queued load when `unload()` runs meanwhile.
    let mut results = VecDeque::from([Err(LocalAsrError::Cancelled), Ok("Hallo".to_owned())]);
    assert_eq!(
        transcribe_despite_unload(&cancel, || results.pop_front().unwrap()),
        Ok("Hallo".to_owned())
    );

    // Repeated unloads end in an error instead of an endless loop or an empty transcript.
    let err = transcribe_despite_unload(&cancel, || Err(LocalAsrError::Cancelled)).unwrap_err();
    assert_eq!(err.code, DaemonErrorCode::Unknown);

    // A cancelled run still ends quietly and without another attempt.
    cancel.store(true, Ordering::Release);
    let mut calls = 0;
    let cancelled = transcribe_despite_unload(&cancel, || {
        calls += 1;
        Err(LocalAsrError::Cancelled)
    });
    assert_eq!(cancelled, Ok(String::new()));
    assert_eq!(calls, 1);
}

struct StubLocalTranscriber {
    seen_samples: Arc<Mutex<usize>>,
    response: String,
}
impl LocalTranscriber for StubLocalTranscriber {
    fn transcribe(&self, request: LocalTranscriptionRequest) -> Result<String, DaemonStatusError> {
        *self.seen_samples.lock().unwrap() = request.samples_16k.len();
        Ok(self.response.clone())
    }
}

#[test]
fn refine_failures_name_the_server_key_limit_or_model() {
    let status = |status| {
        classify_refine_failure(&ProviderError::ApiStatus {
            provider: "test",
            status,
            body: String::new(),
        })
    };
    assert_eq!(status(400), RefineFailure::RecordingRejected);
    assert_eq!(status(401), RefineFailure::KeyRejected);
    assert_eq!(status(429), RefineFailure::LimitReached);
    assert_eq!(status(500), RefineFailure::Unexpected);
    assert_eq!(status(504), RefineFailure::TimedOut);
    assert_eq!(
        classify_refine_failure(&ProviderError::MissingConfig(String::new())),
        RefineFailure::NotConfigured
    );
}

#[tokio::test]
async fn connecting_to_a_closed_loopback_port_counts_as_unreachable() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    drop(listener);

    let client = Client::builder().no_proxy().build().unwrap();
    let err = client
        .get(format!("http://{addr}/"))
        .send()
        .await
        .unwrap_err();
    assert!(err.is_connect(), "expected connect error, got: {err}");
    assert_eq!(
        classify_refine_failure(&ProviderError::Http(err)),
        RefineFailure::Unreachable
    );
}

#[tokio::test]
async fn silent_loopback_response_after_connect_counts_as_timed_out() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (release_tx, release_rx) = oneshot::channel::<()>();
    let server = tokio::spawn(async move {
        if let Ok((_socket, _)) = listener.accept().await {
            let _ = release_rx.await;
        }
    });

    let client = Client::builder()
        .no_proxy()
        .timeout(Duration::from_millis(80))
        .build()
        .unwrap();
    let err = client
        .get(format!("http://{addr}/"))
        .send()
        .await
        .unwrap_err();
    let _ = release_tx.send(());
    let _ = server.await;

    assert!(
        err.is_timeout() && !err.is_connect(),
        "expected read timeout, got: {err}"
    );
    assert_eq!(
        classify_refine_failure(&ProviderError::Http(err)),
        RefineFailure::TimedOut
    );
}

#[tokio::test]
async fn transcribe_audio_file_decodes_opus_for_local_model_and_applies_vocabulary() {
    let tmp = tempfile::tempdir().unwrap();
    let opus_path = tmp.path().join("voice.opus");
    fs::write(
        &opus_path,
        encode_ogg_opus_16k_mono(&vec![0.1_f32; 1600]).unwrap(),
    )
    .unwrap();
    fs::write(
        tmp.path().join("vocabulary.json"),
        r#"{"keywords":["PulseScribe"]}"#,
    )
    .unwrap();

    let seen_samples = Arc::new(Mutex::new(0usize));
    let backend = LiveDictationBackend::with_components(
        tmp.path(),
        Arc::new(StubPermissions),
        Arc::new(CpalAudioSourceFactory),
        Some(Arc::new(StubLocalTranscriber {
            seen_samples: Arc::clone(&seen_samples),
            response: "Hallo von Pulses Kriebe".to_owned(),
        })),
        ProviderEndpoints::default(),
    )
    .unwrap();

    let config = DaemonConfig {
        mode: DaemonMode::Local,
        model: Some("parakeet-ultra".to_owned()),
        language: Some("de".to_owned()),
        refine: false,
        ..DaemonConfig::default()
    };

    let stages = Arc::new(Mutex::new(Vec::new()));
    let stages_cb = Arc::clone(&stages);
    let (_cancel_tx, cancel_rx) = watch::channel(false);
    let result = backend
        .transcribe_audio_file(&opus_path, &config, cancel_rx, move |p| {
            stages_cb.lock().unwrap().push(p);
        })
        .await
        .unwrap();

    assert_eq!(result.text, "Hallo von PulseScribe");
    assert_eq!(result.provider, "local");
    assert_eq!(result.model, "parakeet-ultra");
    assert_eq!(result.language.as_deref(), Some("de"));
    assert!(!result.refined);
    assert!(*seen_samples.lock().unwrap() > 1000);
    let observed = stages.lock().unwrap().clone();
    assert_eq!(
        observed,
        vec![
            FileTranscriptionProgress::Decoding,
            FileTranscriptionProgress::Transcribing
        ]
    );

    // Verify cancellation triggered during `on_progress(Refining)` returns `Cancelled`
    // even when refinement provider setup fails (missing API key).
    let (refine_cancel_tx, refine_cancel_rx) = watch::channel(false);
    let refine_config = DaemonConfig {
        mode: DaemonMode::Local,
        model: Some("parakeet-ultra".to_owned()),
        refine: true,
        ..DaemonConfig::default()
    };
    let cancelled_on_refine = backend
        .transcribe_audio_file(&opus_path, &refine_config, refine_cancel_rx, move |p| {
            if matches!(p, FileTranscriptionProgress::Refining) {
                let _ = refine_cancel_tx.send(true);
            }
        })
        .await;
    assert!(matches!(
        cancelled_on_refine,
        Err(FileTranscriptionError::Cancelled)
    ));
}

fn extract_multipart_file_part(
    req: &pulsescribe_providers::test_support::CapturedHttpRequest,
) -> &[u8] {
    let boundary = req
        .header("content-type")
        .and_then(|v| {
            v.split(';').find_map(|param| {
                let (pk, pv) = param.trim().split_once('=')?;
                pk.eq_ignore_ascii_case("boundary")
                    .then(|| pv.trim().trim_matches('"').to_owned())
            })
        })
        .expect("multipart Content-Type must specify boundary");
    let body = &req.body;
    let delimiter = format!("--{boundary}");
    let delim = delimiter.as_bytes();
    let mut pos = 0_usize;
    while let Some(rel) = body[pos..].windows(delim.len()).position(|w| w == delim) {
        let mut part_start = pos + rel + delim.len();
        if body[part_start..].starts_with(b"--") {
            break;
        }
        if body[part_start..].starts_with(b"\r\n") {
            part_start += 2;
        }
        let next_rel = body[part_start..]
            .windows(delim.len())
            .position(|w| w == delim)
            .expect("multipart part must end with next boundary");
        let part = &body[part_start..part_start + next_rel];
        let part = part.strip_suffix(b"\r\n").unwrap_or(part);
        if let Some(hdr_end) = part.windows(4).position(|w| w == b"\r\n\r\n") {
            if String::from_utf8_lossy(&part[..hdr_end]).contains("name=\"file\"") {
                return &part[hdr_end + 4..];
            }
        }
        pos = part_start + next_rel;
    }
    panic!("multipart body missing file part");
}

#[tokio::test]
async fn transcribe_audio_file_openai_compatible_transcodes_opus_retries_503_and_passes_large_wav()
{
    use pulsescribe_providers::test_support::{spawn_http_sequence_mock, MockHttpResponse};

    // Expect 3 requests total:
    // 1. Opus->WAV upload -> HTTP 503 (busy)
    // 2. Opus->WAV retry  -> HTTP 200
    // 3. Large >160 KB WAV direct passthrough -> HTTP 200
    let (base_url, captured_requests, server) = spawn_http_sequence_mock(vec![
        MockHttpResponse::error(503, r#"{"error":{"message":"Whisper is busy"}}"#),
        MockHttpResponse::ok_json(r#"{"text":"Transcribed after 503 retry"}"#),
        MockHttpResponse::ok_json(r#"{"text":"Direct large WAV upload"}"#),
    ])
    .await;

    let tmp = tempfile::tempdir().unwrap();
    let opus_path = tmp.path().join("memo.opus");
    fs::write(
        &opus_path,
        encode_ogg_opus_16k_mono(&vec![0.1_f32; 1600]).unwrap(),
    )
    .unwrap();

    // Build a non-constant 5 s 16 kHz mono WAV (~160 KB, spanning >2 streaming upload chunks)
    // to verify multi-packet uploads drain completely without truncation or Winsock resets.
    let large_wav_path = tmp.path().join("long.wav");
    let samples: Vec<f32> = (0..16_000 * 5)
        .map(|i| ((i % 97) as f32 / 97.0) - 0.5)
        .collect();
    pulsescribe_audio::write_wav_i16(&large_wav_path, &samples, 16_000, 1).unwrap();
    let large_wav_bytes = fs::read(&large_wav_path).unwrap();
    assert!(large_wav_bytes.len() > 150_000);

    let backend = LiveDictationBackend::with_components(
        tmp.path(),
        Arc::new(StubPermissions),
        Arc::new(CpalAudioSourceFactory),
        None,
        ProviderEndpoints::default(),
    )
    .unwrap();

    let mut config = DaemonConfig {
        mode: DaemonMode::OpenAiCompatible,
        model: Some("parakeet-ultra".to_owned()),
        refine: false,
        ..DaemonConfig::default()
    };
    config
        .provider_env
        .insert("OPENAI_COMPATIBLE_BASE_URL", base_url);

    // 1. Non-passthrough `.opus` transcodes to WAV and recovers from HTTP 503.
    let opus_stages = Arc::new(Mutex::new(Vec::new()));
    let opus_stages_cb = Arc::clone(&opus_stages);
    let (_tx1, rx1) = watch::channel(false);
    let opus_result = backend
        .transcribe_audio_file(&opus_path, &config, rx1, move |p| {
            opus_stages_cb.lock().unwrap().push(p);
        })
        .await
        .unwrap();

    assert_eq!(opus_result.text, "Transcribed after 503 retry");
    assert_eq!(opus_result.provider, "openai_compatible");
    assert_eq!(opus_result.model, "parakeet-ultra");
    assert_eq!(
        *opus_stages.lock().unwrap(),
        vec![
            FileTranscriptionProgress::Decoding,
            FileTranscriptionProgress::Transcribing
        ]
    );

    // 2. Native `.wav` skips decoding and uploads all >160 KB intact.
    let wav_stages = Arc::new(Mutex::new(Vec::new()));
    let wav_stages_cb = Arc::clone(&wav_stages);
    let (_tx2, rx2) = watch::channel(false);
    let wav_result = backend
        .transcribe_audio_file(&large_wav_path, &config, rx2, move |p| {
            wav_stages_cb.lock().unwrap().push(p);
        })
        .await
        .unwrap();
    server.await.unwrap();

    assert_eq!(wav_result.text, "Direct large WAV upload");
    assert_eq!(
        *wav_stages.lock().unwrap(),
        vec![FileTranscriptionProgress::Transcribing]
    );

    let requests = captured_requests.lock().unwrap();
    assert_eq!(requests.len(), 3);
    let attempt0_wav = extract_multipart_file_part(&requests[0]);
    let attempt1_wav = extract_multipart_file_part(&requests[1]);
    assert_eq!(
        attempt0_wav, attempt1_wav,
        "HTTP 503 retry must upload byte-identical WAV payload"
    );
    assert!(attempt0_wav.starts_with(b"RIFF") && &attempt0_wav[8..12] == b"WAVE");
    for attempt in &requests[..2] {
        let text = attempt.body_text();
        assert!(text.contains(".wav\"") && text.contains("audio/wav"));
    }
    let direct_wav = extract_multipart_file_part(&requests[2]);
    assert_eq!(
        direct_wav,
        large_wav_bytes.as_slice(),
        "direct WAV upload must match source file byte-for-byte"
    );
    assert!(requests[2].body_text().contains("filename=\"long.wav\""));
}

struct BackpressureFakeState {
    chunks: VecDeque<Vec<f32>>,
    drained_chunks: usize,
    disarmed: bool,
}

struct BackpressureFakeSource {
    state: Arc<Mutex<BackpressureFakeState>>,
    disarmed_flag: Arc<AtomicBool>,
}

impl AudioSource for BackpressureFakeSource {
    fn sample_rate(&self) -> u32 {
        TARGET_SAMPLE_RATE
    }

    fn drain_into(&mut self, out: &mut Vec<f32>) -> usize {
        let mut st = self.state.lock().unwrap();
        let Some(chunk) = st.chunks.pop_front() else {
            return 0;
        };
        st.drained_chunks += 1;
        let len = chunk.len();
        out.extend_from_slice(&chunk);
        len
    }

    fn latest_rms(&self) -> f32 {
        0.2
    }

    fn take_error(&self) -> Option<String> {
        None
    }

    fn disarm(&mut self) {
        self.disarmed_flag.store(true, Ordering::Release);
        self.state.lock().unwrap().disarmed = true;
    }
}

struct BackpressureFakeFactory {
    state: Arc<Mutex<BackpressureFakeState>>,
    disarmed_flag: Arc<AtomicBool>,
}

impl AudioSourceFactory for BackpressureFakeFactory {
    fn open(&self, _device_name: Option<&str>) -> Result<Box<dyn AudioSource>, AudioError> {
        Ok(Box::new(BackpressureFakeSource {
            state: Arc::clone(&self.state),
            disarmed_flag: Arc::clone(&self.disarmed_flag),
        }))
    }
}

#[test]
fn streaming_backpressure_disarms_source_immediately_on_stop_and_drops_post_stop_samples() {
    let state = Arc::new(Mutex::new(BackpressureFakeState {
        chunks: VecDeque::from([
            // Chunk 1 fills the capacity-1 audio channel.
            vec![0.1_f32; 320],
            // Chunk 2 blocks inside `send_pcm_chunk` waiting on backpressure.
            vec![0.1_f32; 320],
        ]),
        drained_chunks: 0,
        disarmed: false,
    }));
    let disarmed_flag = Arc::new(AtomicBool::new(false));
    let factory = BackpressureFakeFactory {
        state: Arc::clone(&state),
        disarmed_flag: Arc::clone(&disarmed_flag),
    };
    let control = Arc::new(CaptureControl::new());
    let (event_tx, _event_rx) = mpsc::unbounded_channel();
    let (ready_tx, ready_rx) = oneshot::channel();
    let (audio_tx, mut audio_rx) = mpsc::channel::<Bytes>(1);

    let capture_control = Arc::clone(&control);
    let capture_thread = std::thread::spawn(move || {
        capture_streaming_loop(
            &factory,
            None,
            &capture_control,
            1,
            &event_tx,
            ready_tx,
            audio_tx,
        )
    });

    ready_rx.blocking_recv().unwrap().unwrap();

    // Wait until chunk 1 filled `audio_tx` and chunk 2 was drained into the blocked send path.
    let wait_deadline = Instant::now() + Duration::from_secs(2);
    while state.lock().unwrap().drained_chunks < 2 {
        assert!(
            Instant::now() < wait_deadline,
            "capture loop did not reach backpressured send state"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(!disarmed_flag.load(Ordering::Acquire));

    // Signal Stop while `audio_tx` is still completely full; `disarm()` must fire promptly
    // before any channel capacity is freed.
    control.signal_stop();
    let disarm_deadline = Instant::now() + Duration::from_millis(500);
    while !disarmed_flag.load(Ordering::Acquire) {
        assert!(
            Instant::now() < disarm_deadline,
            "microphone was not disarmed promptly on Stop during streaming backpressure"
        );
        std::thread::sleep(Duration::from_millis(2));
    }

    // Simulate a post-Stop audio callback attempting to push loud marker samples (`0.9`).
    // Because `disarm()` already ran, a well-behaved source rejects them.
    {
        let mut st = state.lock().unwrap();
        assert!(st.disarmed);
        if !st.disarmed {
            st.chunks.push_back(vec![0.9_f32; 320]);
        }
    }

    // Drain the channel so capture finishes cleanly and verify zero post-Stop marker samples.
    let mut received_pcm = Vec::new();
    while let Some(chunk) = audio_rx.blocking_recv() {
        received_pcm.extend_from_slice(&chunk);
    }
    capture_thread.join().unwrap().unwrap();

    assert_eq!(received_pcm.len(), 640 * 2);
    for &pair in received_pcm.as_chunks::<2>().0 {
        let sample = i16::from_le_bytes(pair);
        assert!(
            sample.abs() < 10_000,
            "unexpected post-Stop marker sample transmitted: {sample}"
        );
    }
}

/// Delivers audio in real time out of a bounded ring, like the real microphone callback.
struct RealtimeRingSource {
    last_drain: Instant,
    ring_samples: usize,
    overflowed: Arc<std::sync::atomic::AtomicUsize>,
}

impl AudioSource for RealtimeRingSource {
    fn sample_rate(&self) -> u32 {
        TARGET_SAMPLE_RATE
    }

    fn drain_into(&mut self, out: &mut Vec<f32>) -> usize {
        let elapsed = self.last_drain.elapsed();
        self.last_drain += elapsed;
        let captured = (elapsed.as_secs_f64() * f64::from(TARGET_SAMPLE_RATE)) as usize;
        let kept = captured.min(self.ring_samples);
        self.overflowed.fetch_add(captured - kept, Ordering::AcqRel);
        out.extend(std::iter::repeat_n(0.1_f32, kept));
        kept
    }

    fn latest_rms(&self) -> f32 {
        0.1
    }

    fn take_error(&self) -> Option<String> {
        None
    }
}

struct RealtimeRingFactory {
    ring_samples: usize,
    overflowed: Arc<std::sync::atomic::AtomicUsize>,
}

impl AudioSourceFactory for RealtimeRingFactory {
    fn open(&self, _device_name: Option<&str>) -> Result<Box<dyn AudioSource>, AudioError> {
        Ok(Box::new(RealtimeRingSource {
            last_drain: Instant::now(),
            ring_samples: self.ring_samples,
            overflowed: Arc::clone(&self.overflowed),
        }))
    }
}

#[test]
fn streaming_capture_keeps_all_audio_while_deepgram_is_still_connecting() {
    // Scaled down: the real ring holds 5 s and a connect may take 10 s; here 1 s and 4 s.
    let overflowed = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let factory = RealtimeRingFactory {
        ring_samples: TARGET_SAMPLE_RATE as usize,
        overflowed: Arc::clone(&overflowed),
    };
    let control = Arc::new(CaptureControl::new());
    let (event_tx, _event_rx) = mpsc::unbounded_channel();
    let (ready_tx, ready_rx) = oneshot::channel();
    let (audio_tx, mut audio_rx) = mpsc::channel::<Bytes>(STREAM_AUDIO_CHANNEL_CAPACITY);

    let capture_control = Arc::clone(&control);
    let capture_thread = std::thread::spawn(move || {
        capture_streaming_loop(
            &factory,
            None,
            &capture_control,
            1,
            &event_tx,
            ready_tx,
            audio_tx,
        )
    });
    ready_rx.blocking_recv().unwrap().unwrap();

    // Nobody reads the channel until the connection is up.
    std::thread::sleep(Duration::from_secs(4));
    control.signal_stop();
    let mut received_bytes = 0;
    while let Some(chunk) = audio_rx.blocking_recv() {
        received_bytes += chunk.len();
    }
    capture_thread.join().unwrap().unwrap();

    assert_eq!(
        overflowed.load(Ordering::Acquire),
        0,
        "speech was lost while waiting for the connection"
    );
    assert!(received_bytes >= 3 * TARGET_SAMPLE_RATE as usize * 2);
}

struct ContinuousBatchSource {
    chunk_len: usize,
    disarmed_flag: Arc<AtomicBool>,
}

impl AudioSource for ContinuousBatchSource {
    fn sample_rate(&self) -> u32 {
        TARGET_SAMPLE_RATE
    }

    fn drain_into(&mut self, out: &mut Vec<f32>) -> usize {
        if self.disarmed_flag.load(Ordering::Acquire) {
            return 0;
        }
        out.extend(std::iter::repeat_n(0.25_f32, self.chunk_len));
        self.chunk_len
    }

    fn latest_rms(&self) -> f32 {
        0.25
    }

    fn take_error(&self) -> Option<String> {
        None
    }

    fn disarm(&mut self) {
        self.disarmed_flag.store(true, Ordering::Release);
    }
}

struct ContinuousBatchFactory {
    chunk_len: usize,
    disarmed_flag: Arc<AtomicBool>,
}

impl AudioSourceFactory for ContinuousBatchFactory {
    fn open(&self, _device_name: Option<&str>) -> Result<Box<dyn AudioSource>, AudioError> {
        Ok(Box::new(ContinuousBatchSource {
            chunk_len: self.chunk_len,
            disarmed_flag: Arc::clone(&self.disarmed_flag),
        }))
    }
}

#[test]
fn batch_capture_stops_at_sample_cap_and_disarms_source() {
    let disarmed_flag = Arc::new(AtomicBool::new(false));
    let factory = ContinuousBatchFactory {
        chunk_len: 1_000,
        disarmed_flag: Arc::clone(&disarmed_flag),
    };
    let control = CaptureControl::new();
    let (event_tx, _event_rx) = mpsc::unbounded_channel();

    let batch =
        capture_batch_loop_with_limit(&factory, None, &control, 1, &event_tx, None, None, 2_400)
            .unwrap();

    assert!(batch.reached_limit);
    assert!(batch.had_speech);
    assert_eq!(batch.samples_16k.len(), 2_400);
    assert!(disarmed_flag.load(Ordering::Acquire));
}

struct TrackingLocalTranscriber {
    preloads: Arc<Mutex<Vec<Option<String>>>>,
    unloads: Arc<std::sync::atomic::AtomicUsize>,
}

impl LocalTranscriber for TrackingLocalTranscriber {
    fn transcribe(&self, _request: LocalTranscriptionRequest) -> Result<String, DaemonStatusError> {
        Ok(String::new())
    }

    fn preload(
        &self,
        model: Option<&str>,
        _language: Option<&str>,
        _cancel_flag: &AtomicBool,
    ) -> Result<bool, DaemonStatusError> {
        self.preloads
            .lock()
            .unwrap()
            .push(model.map(ToOwned::to_owned));
        Ok(true)
    }

    fn unload(&self) {
        self.unloads.fetch_add(1, Ordering::AcqRel);
    }
}

#[tokio::test]
async fn sync_local_preload_keeps_local_model_warm_for_audio_clipboard_with_audio_refine() {
    let tmp = tempfile::tempdir().unwrap();
    let preloads = Arc::new(Mutex::new(Vec::new()));
    let unloads = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let backend = LiveDictationBackend::with_components(
        tmp.path(),
        Arc::new(StubPermissions),
        Arc::new(CpalAudioSourceFactory),
        Some(Arc::new(TrackingLocalTranscriber {
            preloads: Arc::clone(&preloads),
            unloads: Arc::clone(&unloads),
        })),
        ProviderEndpoints::default(),
    )
    .unwrap();

    let fallback_cfg = DaemonConfig {
        recording_mode: crate::config::RecordingMode::AudioClipboard,
        mode: DaemonMode::Local,
        model: Some("large-v3-turbo".to_owned()),
        audio_refine: true,
        ..DaemonConfig::default()
    };
    backend.sync_local_preload_state(&fallback_cfg);

    let deadline = Instant::now() + Duration::from_secs(2);
    while preloads.lock().unwrap().is_empty() {
        assert!(
            Instant::now() < deadline,
            "expected local fallback model preload to run for AudioClipboard + audio_refine"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(
        *preloads.lock().unwrap(),
        vec![Some("large-v3-turbo".to_owned())]
    );
    assert_eq!(unloads.load(Ordering::Acquire), 0);

    // Turning `audio_refine` off without secondary hotkeys unloads the local model.
    let audio_only_cfg = DaemonConfig {
        audio_refine: false,
        ..fallback_cfg
    };
    backend.sync_local_preload_state(&audio_only_cfg);
    assert_eq!(unloads.load(Ordering::Acquire), 1);

    backend.shutdown().await;
}
