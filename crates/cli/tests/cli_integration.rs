//! End-to-end integration tests running the compiled `pulsescribe` CLI binary against local
//! HTTP/1.1 mock servers and isolated temporary `.env` directories.

use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use pulsescribe_audio::{
    decode_bytes, write_wav_i16, TARGET_CHANNELS, TARGET_SAMPLE_RATE, TEMP_RECORDING_FILENAME,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(prefix: &str) -> Self {
        let id = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "pulsescribe_cli_test_{prefix}_{}_{}",
            std::process::id(),
            id
        ));
        std::fs::create_dir_all(&path).unwrap();
        Self { path }
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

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

struct CapturedRequest {
    method: String,
    target: String,
    headers: HashMap<String, String>,
    body: Vec<u8>,
}

async fn spawn_mock_json_server(
    body: &'static str,
) -> (String, oneshot::Receiver<CapturedRequest>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (tx, rx) = oneshot::channel();

    tokio::spawn(async move {
        let Ok((mut socket, _)) = listener.accept().await else {
            return;
        };
        let req = read_http_request(&mut socket).await;
        let _ = tx.send(req);

        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let _ = socket.write_all(resp.as_bytes()).await;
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

async fn read_until_crlf(socket: &mut TcpStream, buf: &mut Vec<u8>, cursor: usize) -> usize {
    let mut tmp = [0_u8; 4096];
    loop {
        if let Some(rel) = buf[cursor..].windows(2).position(|w| w == b"\r\n") {
            return cursor + rel;
        }
        let n = socket.read(&mut tmp).await.unwrap();
        assert!(n > 0, "unexpected EOF reading chunked request");
        buf.extend_from_slice(&tmp[..n]);
    }
}

async fn read_http_request(socket: &mut TcpStream) -> CapturedRequest {
    let mut raw = Vec::new();
    let mut chunk = [0u8; 4096];
    let header_end = loop {
        if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos + 4;
        }
        let n = socket.read(&mut chunk).await.unwrap();
        assert!(n > 0);
        raw.extend_from_slice(&chunk[..n]);
    };

    let head = String::from_utf8_lossy(&raw[..header_end]);
    let mut lines = head.split("\r\n");
    let first = lines.next().unwrap();
    let mut parts = first.split_whitespace();
    let method = parts.next().unwrap().to_string();
    let target = parts.next().unwrap().to_string();

    let mut headers = HashMap::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }

    let is_chunked = headers
        .get("transfer-encoding")
        .is_some_and(|v| v.to_ascii_lowercase().contains("chunked"));
    let mut body = raw[header_end..].to_vec();
    if is_chunked {
        let mut decoded = Vec::new();
        let mut cursor = 0_usize;
        loop {
            let line_end = read_until_crlf(socket, &mut body, cursor).await;
            let size_str = std::str::from_utf8(&body[cursor..line_end])
                .unwrap()
                .split(';')
                .next()
                .unwrap()
                .trim();
            let chunk_size = usize::from_str_radix(size_str, 16).unwrap();
            cursor = line_end + 2;
            if chunk_size == 0 {
                loop {
                    let end = read_until_crlf(socket, &mut body, cursor).await;
                    let empty = end == cursor;
                    cursor = end + 2;
                    if empty {
                        break;
                    }
                }
                break;
            }
            while body.len() < cursor + chunk_size + 2 {
                let n = socket.read(&mut chunk).await.unwrap();
                assert!(n > 0);
                body.extend_from_slice(&chunk[..n]);
            }
            decoded.extend_from_slice(&body[cursor..cursor + chunk_size]);
            cursor += chunk_size + 2;
        }
        body = decoded;
    } else {
        let content_length: usize = headers
            .get("content-length")
            .and_then(|v| v.parse().ok())
            .unwrap_or(0);
        while body.len() < content_length {
            let n = socket.read(&mut chunk).await.unwrap();
            if n == 0 {
                break;
            }
            body.extend_from_slice(&chunk[..n]);
        }
        body.truncate(content_length);
    }

    CapturedRequest {
        method,
        target,
        headers,
        body,
    }
}

fn extract_multipart_file_part(req: &CapturedRequest) -> (String, &[u8]) {
    let ct = req
        .headers
        .get("content-type")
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

fn build_minimal_ogg_opus_bytes() -> Vec<u8> {
    fn ogg_crc(data: &[u8]) -> u32 {
        let mut crc: u32 = 0;
        for &byte in data {
            crc ^= u32::from(byte) << 24;
            for _ in 0..8 {
                crc = if (crc & 0x8000_0000) != 0 {
                    (crc << 1) ^ 0x04c1_1db7
                } else {
                    crc << 1
                };
            }
        }
        crc
    }
    fn page(header_type: u8, granule: u64, seq: u32, packets: &[&[u8]]) -> Vec<u8> {
        let segs: Vec<u8> = packets.iter().map(|p| p.len() as u8).collect();
        let mut out =
            Vec::with_capacity(27 + segs.len() + packets.iter().map(|p| p.len()).sum::<usize>());
        out.extend_from_slice(b"OggS");
        out.push(0);
        out.push(header_type);
        out.extend_from_slice(&granule.to_le_bytes());
        out.extend_from_slice(&0x1122_3344u32.to_le_bytes());
        out.extend_from_slice(&seq.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.push(segs.len() as u8);
        out.extend_from_slice(&segs);
        for pkt in packets {
            out.extend_from_slice(pkt);
        }
        let crc = ogg_crc(&out);
        out[22..26].copy_from_slice(&crc.to_le_bytes());
        out
    }
    let opus_head: [u8; 19] = [
        b'O', b'p', b'u', b's', b'H', b'e', b'a', b'd', 1, 1, 0, 0, 0x80, 0xBB, 0, 0, 0, 0, 0,
    ];
    let mut opus_tags = b"OpusTags".to_vec();
    opus_tags.extend_from_slice(&4u32.to_le_bytes());
    opus_tags.extend_from_slice(b"test");
    opus_tags.extend_from_slice(&0u32.to_le_bytes());
    let pkt: [u8; 3] = [0xF8, 0xFF, 0xFE];
    let packets: [&[u8]; 5] = [&pkt; 5];
    let mut out = Vec::new();
    out.extend_from_slice(&page(0x02, 0, 0, &[&opus_head]));
    out.extend_from_slice(&page(0x00, 0, 1, &[&opus_tags]));
    out.extend_from_slice(&page(0x04, 960 * 5, 2, &packets));
    out
}

#[test]
fn help_lists_expected_flags_and_env_variables() {
    let tmp = TempDir::new("help");
    let output = bin_command(&tmp.path, &tmp.path)
        .arg("--help")
        .output()
        .unwrap();

    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("Audio transkribieren"));
    assert!(stdout.contains("-r, --record"));
    assert!(stdout.contains("-c, --copy"));
    assert!(stdout.contains("--mode"));
    assert!(stdout.contains("PULSESCRIBE_MODE"));
    assert!(stdout.contains("--refine"));
    assert!(stdout.contains("PULSESCRIBE_REFINE"));
    assert!(stdout.contains("--no-refine"));
    assert!(stdout.contains("--format"));
    assert!(stdout.contains("--context"));
}

#[test]
fn argument_validation_rejects_missing_conflicting_and_nonexistent_audio() {
    let tmp = TempDir::new("args");

    // Neither file nor --record
    let empty = bin_command(&tmp.path, &tmp.path).output().unwrap();
    assert!(!empty.status.success());
    assert!(String::from_utf8_lossy(&empty.stderr).contains("Audiodatei"));

    // Both file and --record
    let conflict = bin_command(&tmp.path, &tmp.path)
        .args(["sample.wav", "--record"])
        .output()
        .unwrap();
    assert!(!conflict.status.success());
    assert!(String::from_utf8_lossy(&conflict.stderr).contains("schliessen sich aus"));

    // Missing file fails cleanly with exit code 1
    let missing = bin_command(&tmp.path, &tmp.path)
        .arg(tmp.path.join("missing.wav"))
        .output()
        .unwrap();
    assert_eq!(missing.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&missing.stderr).contains("Datei nicht gefunden"));
}

#[tokio::test]
async fn end_to_end_dotenv_mode_transcribes_wav_and_writes_only_transcript_to_stdout() {
    let tmp = TempDir::new("e2e");
    let wav_path = tmp.path.join("clip.wav");
    write_wav_i16(&wav_path, &vec![0.0_f32; 1_600], 16_000, 1).unwrap();

    let (base_url, req_rx) = spawn_mock_json_server(r#"{"text":"Hallo aus Rust."}"#).await;

    // Put mode + base URL into local .env to verify runtime .env loading & precedence.
    std::fs::write(
        tmp.path.join(".env"),
        format!("PULSESCRIBE_MODE=openai_compatible\nOPENAI_COMPATIBLE_BASE_URL={base_url}\n"),
    )
    .unwrap();

    let tmp_path = tmp.path.clone();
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
    let body_text = String::from_utf8_lossy(&req.body);
    assert!(body_text.contains("name=\"language\"\r\n\r\nde"));
}

#[test]
fn invalid_dotenv_mode_exits_with_clear_error() {
    let tmp = TempDir::new("bad_env");
    let wav_path = tmp.path.join("clip.wav");
    write_wav_i16(&wav_path, &vec![0.0_f32; 160], 16_000, 1).unwrap();
    std::fs::write(tmp.path.join(".env"), "PULSESCRIBE_MODE=invalid_backend\n").unwrap();

    let output = bin_command(&tmp.path, &tmp.path)
        .arg(&wav_path)
        .output()
        .unwrap();

    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("PULSESCRIBE_MODE"));
    assert!(stderr.contains("invalid_backend"));
}

#[tokio::test]
async fn refine_missing_api_key_falls_back_to_raw_transcript_with_exit_zero() {
    let tmp = TempDir::new("refine_fallback");
    let wav_path = tmp.path.join("clip.wav");
    write_wav_i16(&wav_path, &vec![0.0_f32; 1_600], 16_000, 1).unwrap();

    let (base_url, _req_rx) =
        spawn_mock_json_server(r#"{"text":"Rohtext bleibt erhalten."}"#).await;

    let tmp_path = tmp.path.clone();
    let wav_clone = wav_path.clone();
    let output = tokio::task::spawn_blocking(move || {
        bin_command(&tmp_path, &tmp_path)
            .env("OPENAI_COMPATIBLE_BASE_URL", &base_url)
            .args([
                wav_clone.to_str().unwrap(),
                "--mode",
                "openai_compatible",
                "--refine",
            ])
            .output()
            .unwrap()
    })
    .await
    .unwrap();

    assert!(output.status.success());
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).trim(),
        "Rohtext bleibt erhalten."
    );
    assert!(String::from_utf8_lossy(&output.stderr).contains("GROQ_API_KEY"));
}

#[tokio::test]
async fn openai_compatible_transcodes_opus_to_16khz_wav_before_upload() {
    let tmp = TempDir::new("opus_transcode");
    let opus_path = tmp.path.join("voice.opus");
    std::fs::write(&opus_path, build_minimal_ogg_opus_bytes()).unwrap();

    let (base_url, req_rx) = spawn_mock_json_server(r#"{"text":"Transkribiert aus Opus."}"#).await;

    let tmp_path = tmp.path.clone();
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
    let decoded = decode_bytes(wav_bytes.to_vec(), Some("wav")).unwrap();
    assert_eq!(decoded.sample_rate(), TARGET_SAMPLE_RATE);
    assert_eq!(decoded.channels(), TARGET_CHANNELS);
    assert!(!decoded.samples().is_empty());
}

#[tokio::test]
async fn openai_compatible_passes_wav_directly_byte_for_byte_without_reencoding() {
    let tmp = TempDir::new("wav_passthrough");
    let wav_path = tmp.path.join("clip_24k.wav");
    // Use 24 kHz non-constant WAV so any accidental 16 kHz transcoding changes the bytes.
    let samples: Vec<f32> = (0..2_400).map(|i| ((i % 73) as f32 / 73.0) - 0.5).collect();
    write_wav_i16(&wav_path, &samples, 24_000, 1).unwrap();
    let source_bytes = std::fs::read(&wav_path).unwrap();

    let (base_url, req_rx) = spawn_mock_json_server(r#"{"text":"Direkt hochgeladen."}"#).await;

    let tmp_path = tmp.path.clone();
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
    let tmp = TempDir::new("corrupt_m4a");
    let bad_m4a = tmp.path.join("broken.m4a");
    std::fs::write(&bad_m4a, b"not-a-valid-m4a-container").unwrap();

    let (base_url, mut req_rx) = spawn_mock_json_server(r#"{"text":"must not be reached"}"#).await;

    let tmp_path = tmp.path.clone();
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
