//! End-to-end integration tests running the compiled `pulsescribe` CLI binary against local
//! HTTP/1.1 mock servers and isolated temporary `.env` directories.

use std::process::Command;

use pulsescribe_audio::{
    encode_ogg_opus_16k_mono, read_wav, write_wav_i16, TARGET_CHANNELS, TARGET_SAMPLE_RATE,
    TEMP_RECORDING_FILENAME,
};
use pulsescribe_providers::test_support::{spawn_http_mock, CapturedHttpRequest, MockHttpResponse};

fn bin_command(home: &std::path::Path, cwd: &std::path::Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_pulsescribe"));
    cmd.current_dir(cwd)
        .env("HOME", home)
        .env("USERPROFILE", home)
        .env_remove("PULSESCRIBE_MODE")
        .env_remove("PULSESCRIBE_MODEL")
        .env_remove("PULSESCRIBE_LANGUAGE")
        .env_remove("PULSESCRIBE_DEBUG")
        .env_remove("PULSESCRIBE_REFINE")
        .env_remove("PULSESCRIBE_REFINE_MODEL")
        .env_remove("PULSESCRIBE_REFINE_PROVIDER")
        .env_remove("OPENAI_COMPATIBLE_BASE_URL")
        .env_remove("OPENAI_COMPATIBLE_API_KEY")
        .env_remove("OPENAI_API_KEY")
        .env_remove("DEEPGRAM_API_KEY")
        .env_remove("GROQ_API_KEY");
    cmd
}

fn extract_multipart_file_part(req: &CapturedHttpRequest) -> (String, &[u8]) {
    let ct = req
        .header("content-type")
        .expect("multipart request must include Content-Type");
    let boundary = ct
        .split(';')
        .find_map(|param| {
            let (k, v) = param.trim().split_once('=')?;
            k.eq_ignore_ascii_case("boundary")
                .then(|| v.trim().trim_matches('"').to_owned())
        })
        .expect("Content-Type must specify multipart boundary");
    let delimiter = format!("--{boundary}");
    let delim = delimiter.as_bytes();
    let mut pos = 0_usize;
    while let Some(rel) = req.body[pos..]
        .windows(delim.len())
        .position(|w| w == delim)
    {
        let mut part_start = pos + rel + delim.len();
        if req.body[part_start..].starts_with(b"--") {
            break;
        }
        if req.body[part_start..].starts_with(b"\r\n") {
            part_start += 2;
        }
        let next_rel = req.body[part_start..]
            .windows(delim.len())
            .position(|w| w == delim)
            .expect("multipart part must end with next boundary");
        let part = &req.body[part_start..part_start + next_rel];
        let part = part.strip_suffix(b"\r\n").unwrap_or(part);
        if let Some(hdr_end) = part.windows(4).position(|w| w == b"\r\n\r\n") {
            let part_headers = String::from_utf8_lossy(&part[..hdr_end]).into_owned();
            if part_headers.contains("name=\"file\"") {
                return (part_headers, &part[hdr_end + 4..]);
            }
        }
        pos = part_start + next_rel;
    }
    panic!("multipart body missing file part");
}

#[test]
fn argument_validation_rejects_missing_conflicting_and_nonexistent_audio() {
    let tmp = tempfile::tempdir().unwrap();

    // Neither file nor --record
    let empty = bin_command(tmp.path(), tmp.path()).output().unwrap();
    assert!(!empty.status.success());
    assert!(String::from_utf8_lossy(&empty.stderr).contains("Audiodatei"));

    // Both file and --record
    let conflict = bin_command(tmp.path(), tmp.path())
        .args(["sample.wav", "--record"])
        .output()
        .unwrap();
    assert!(!conflict.status.success());
    assert!(String::from_utf8_lossy(&conflict.stderr).contains("schliessen sich aus"));

    // Missing file fails cleanly with exit code 1
    let missing = bin_command(tmp.path(), tmp.path())
        .arg(tmp.path().join("missing.wav"))
        .output()
        .unwrap();
    assert_eq!(missing.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&missing.stderr).contains("Datei nicht gefunden"));
}

/// A recording is deleted when transcription fails, so an unusable configuration must be reported
/// before the user starts speaking.
#[test]
fn record_reports_unusable_configuration_before_prompting() {
    let tmp = tempfile::tempdir().unwrap();
    for (args, expected) in [
        (vec!["--record"], "DEEPGRAM_API_KEY"),
        (
            vec!["--record", "--mode", "local", "--model", "no-such-model"],
            "no-such-model",
        ),
        (
            vec!["--record", "--mode", "openai", "--format", "srt"],
            "whisper-1",
        ),
    ] {
        let mut cmd = bin_command(tmp.path(), tmp.path());
        if args.contains(&"openai") {
            cmd.env("OPENAI_API_KEY", "sk-test");
        }
        let output = cmd
            .args(&args)
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(1), "{args:?}: {stderr}");
        assert!(stderr.contains(expected), "{args:?}: {stderr}");
        assert!(!stderr.contains("ENTER"), "{args:?}: {stderr}");
    }
}

#[cfg(unix)]
#[tokio::test]
async fn ctrl_c_during_transcription_removes_private_temp_audio() {
    let tmp = tempfile::tempdir().unwrap();
    let scratch = tmp.path().join("scratch");
    std::fs::create_dir(&scratch).unwrap();
    let opus_path = tmp.path().join("voice.opus");
    let ogg_opus = encode_ogg_opus_16k_mono(&vec![0.0_f32; 1_600]).unwrap();
    std::fs::write(&opus_path, ogg_opus).unwrap();

    // Accepts the upload but never answers.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}/v1", listener.local_addr().unwrap());
    let mut child = bin_command(tmp.path(), tmp.path())
        .env("OPENAI_COMPATIBLE_BASE_URL", &base_url)
        .env("TMPDIR", &scratch)
        .args([opus_path.to_str().unwrap(), "--mode", "openai_compatible"])
        .spawn()
        .unwrap();
    let _upload = listener.accept().await.unwrap();
    assert_eq!(std::fs::read_dir(&scratch).unwrap().count(), 1);

    let killed = Command::new("kill")
        .args(["-INT", &child.id().to_string()])
        .status()
        .unwrap();
    assert!(killed.success());
    let status = tokio::task::spawn_blocking(move || child.wait().unwrap())
        .await
        .unwrap();

    assert!(!status.success());
    assert_eq!(
        std::fs::read_dir(&scratch).unwrap().count(),
        0,
        "temporary audio must not outlive an interrupted run"
    );
}

#[tokio::test]
async fn end_to_end_dotenv_mode_transcribes_wav_and_writes_only_transcript_to_stdout() {
    let tmp = tempfile::tempdir().unwrap();
    let wav_path = tmp.path().join("clip.wav");
    write_wav_i16(&wav_path, &vec![0.0_f32; 1_600], 16_000, 1).unwrap();

    let (base_url, req_rx) =
        spawn_http_mock(MockHttpResponse::ok_json(r#"{"text":"Hallo aus Rust."}"#)).await;

    // Put mode + base URL into local .env to verify runtime .env loading & precedence.
    std::fs::write(
        tmp.path().join(".env"),
        format!("PULSESCRIBE_MODE=openai_compatible\nOPENAI_COMPATIBLE_BASE_URL={base_url}\n"),
    )
    .unwrap();

    let tmp_path = tmp.path().to_path_buf();
    let wav_clone = wav_path.clone();
    let output = tokio::task::spawn_blocking(move || {
        bin_command(&tmp_path, &tmp_path)
            .args([
                wav_clone.to_str().unwrap(),
                "--language",
                "de",
                "--format",
                "json",
                "--refine",
            ])
            .output()
            .unwrap()
    })
    .await
    .unwrap();

    assert!(
        output.status.success(),
        "CLI failed: stderr={}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).trim(),
        "Hallo aus Rust."
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("--format wird im openai_compatible-Modus ignoriert"));
    // Non-OpenAI providers ignore --format and return plain text, so refine runs (and falls back
    // cleanly here because GROQ_API_KEY is unset) instead of falsely claiming structured output.
    assert!(!stderr.contains("LLM-Nachbearbeitung wird für --format json übersprungen"));
    assert!(stderr.contains("GROQ_API_KEY"));

    let req = req_rx.await.unwrap();
    assert_eq!(req.method, "POST");
    assert_eq!(req.target, "/v1/audio/transcriptions");
    let body_text = req.body_text();
    assert!(body_text.contains("name=\"language\"\r\n\r\nde"));
}

#[tokio::test]
async fn openai_compatible_transcodes_opus_to_16khz_wav_before_upload() {
    let tmp = tempfile::tempdir().unwrap();
    let opus_path = tmp.path().join("voice.opus");
    let ogg_opus = encode_ogg_opus_16k_mono(&vec![0.0_f32; 1_600]).unwrap();
    std::fs::write(&opus_path, ogg_opus).unwrap();

    let (base_url, req_rx) = spawn_http_mock(MockHttpResponse::ok_json(
        r#"{"text":"Transkribiert aus Opus."}"#,
    ))
    .await;

    let tmp_path = tmp.path().to_path_buf();
    let opus_clone = opus_path.clone();
    let output = tokio::task::spawn_blocking(move || {
        bin_command(&tmp_path, &tmp_path)
            .env("OPENAI_COMPATIBLE_BASE_URL", &base_url)
            .args([
                opus_clone.to_str().unwrap(),
                "--mode",
                "openai_compatible",
                "--no-refine",
            ])
            .output()
            .unwrap()
    })
    .await
    .unwrap();

    assert!(
        output.status.success(),
        "CLI failed: stderr={}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).trim(),
        "Transkribiert aus Opus."
    );

    let req = req_rx.await.unwrap();
    assert_eq!(req.method, "POST");
    assert_eq!(req.target, "/v1/audio/transcriptions");
    let (file_headers, wav_bytes) = extract_multipart_file_part(&req);
    let expected_filename = format!("filename=\"{TEMP_RECORDING_FILENAME}\"");
    assert!(
        file_headers.contains(&expected_filename) && file_headers.contains("audio/wav"),
        "expected transcoded WAV part headers, got: {file_headers}"
    );
    assert!(wav_bytes.starts_with(b"RIFF") && &wav_bytes[8..12] == b"WAVE");
    let uploaded_wav = tmp.path().join("uploaded.wav");
    std::fs::write(&uploaded_wav, wav_bytes).unwrap();
    let decoded = read_wav(&uploaded_wav).unwrap();
    assert_eq!(decoded.sample_rate(), TARGET_SAMPLE_RATE);
    assert_eq!(decoded.channels(), TARGET_CHANNELS);
    assert!(!decoded.samples().is_empty());
}

#[tokio::test]
async fn openai_compatible_passes_wav_directly_byte_for_byte_without_reencoding() {
    let tmp = tempfile::tempdir().unwrap();
    let wav_path = tmp.path().join("clip_24k.wav");
    // Use 24 kHz non-constant WAV so any accidental 16 kHz transcoding changes the bytes.
    let samples: Vec<f32> = (0..2_400).map(|i| ((i % 73) as f32 / 73.0) - 0.5).collect();
    write_wav_i16(&wav_path, &samples, 24_000, 1).unwrap();
    let source_bytes = std::fs::read(&wav_path).unwrap();

    let (base_url, req_rx) = spawn_http_mock(MockHttpResponse::ok_json(
        r#"{"text":"Direkt hochgeladen."}"#,
    ))
    .await;

    let tmp_path = tmp.path().to_path_buf();
    let wav_clone = wav_path.clone();
    let output = tokio::task::spawn_blocking(move || {
        bin_command(&tmp_path, &tmp_path)
            .env("OPENAI_COMPATIBLE_BASE_URL", &base_url)
            .args([
                wav_clone.to_str().unwrap(),
                "--mode",
                "openai_compatible",
                "--no-refine",
            ])
            .output()
            .unwrap()
    })
    .await
    .unwrap();

    assert!(
        output.status.success(),
        "CLI failed: stderr={}",
        String::from_utf8_lossy(&output.stderr)
    );
    let req = req_rx.await.unwrap();
    let (file_headers, uploaded_bytes) = extract_multipart_file_part(&req);
    assert!(
        file_headers.contains("filename=\"clip_24k.wav\""),
        "expected original WAV filename, got: {file_headers}"
    );
    assert_eq!(uploaded_bytes, source_bytes.as_slice());
}

#[tokio::test]
async fn openai_compatible_transcodes_m4a_locally_and_fails_before_upload_on_corrupt_input() {
    let tmp = tempfile::tempdir().unwrap();
    let bad_m4a = tmp.path().join("broken.m4a");
    std::fs::write(&bad_m4a, b"not-a-valid-m4a-container").unwrap();

    let (base_url, mut req_rx) = spawn_http_mock(MockHttpResponse::ok_json(
        r#"{"text":"must not be reached"}"#,
    ))
    .await;

    let tmp_path = tmp.path().to_path_buf();
    let bad_clone = bad_m4a.clone();
    let output = tokio::task::spawn_blocking(move || {
        bin_command(&tmp_path, &tmp_path)
            .env("OPENAI_COMPATIBLE_BASE_URL", &base_url)
            .args([
                bad_clone.to_str().unwrap(),
                "--mode",
                "openai_compatible",
                "--no-refine",
            ])
            .output()
            .unwrap()
    })
    .await
    .unwrap();

    assert_eq!(output.status.code(), Some(1));
    assert!(
        req_rx.try_recv().is_err(),
        "corrupt .m4a must fail during local decoding before making any HTTP upload"
    );
}
