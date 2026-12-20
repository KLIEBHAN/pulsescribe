//! Private temporary WAV file storage and cleanup for Audio-to-Clipboard mode.
//!
//! Creates owner-only (`0700` dir / `0600` file on Unix) timestamped `.wav` files scoped per
//! `config_dir` so recordings can stream directly to disk, be pasted into AI chats as real files,
//! and be cleaned up cleanly once the OS clipboard moves on.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::Local;
use pulsescribe_audio::{
    encode_wav_i16_bytes, AudioError, WavI16StreamWriter, TARGET_CHANNELS, TARGET_SAMPLE_RATE,
};
use pulsescribe_core::paths::ensure_private_dir;

const CLIPBOARD_AUDIO_DIR_NAME: &str = "pulsescribe-clipboard";
const FILE_PREFIX: &str = "pulsescribe-";
const FILE_EXTENSION: &str = "wav";

/// Base per-user temporary directory holding active clipboard audio subdirectories.
pub fn default_clipboard_audio_dir() -> PathBuf {
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        if let Some(runtime) = std::env::var_os("XDG_RUNTIME_DIR").filter(|v| !v.is_empty()) {
            return PathBuf::from(runtime).join(CLIPBOARD_AUDIO_DIR_NAME);
        }
    }
    std::env::temp_dir().join(CLIPBOARD_AUDIO_DIR_NAME)
}

/// Derive a `config_dir`-scoped temporary audio directory so separate PulseScribe instances
/// (e.g., distinct `PULSESCRIBE_CONFIG_DIR` profiles) never delete each other's live recordings.
pub fn clipboard_audio_dir_for_config(config_dir: &Path) -> PathBuf {
    let canonical = fs::canonicalize(config_dir).unwrap_or_else(|_| config_dir.to_path_buf());
    let hash = fnv1a_64(canonical.to_string_lossy().as_bytes());
    default_clipboard_audio_dir().join(format!("{hash:016x}"))
}

fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &byte in bytes {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

fn open_unique_wav_file(dir: &Path) -> Result<(PathBuf, fs::File), AudioError> {
    ensure_private_dir(dir)?;

    let stamp = Local::now().format("%Y-%m-%d_%H-%M-%S").to_string();
    for suffix in 0u32..1000 {
        let filename = if suffix == 0 {
            format!("{FILE_PREFIX}{stamp}.{FILE_EXTENSION}")
        } else {
            format!("{FILE_PREFIX}{stamp}-{suffix}.{FILE_EXTENSION}")
        };
        let path = dir.join(filename);
        let mut opts = OpenOptions::new();
        opts.create_new(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        match opts.open(&path) {
            Ok(file) => return Ok((path, file)),
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(AudioError::Io(err)),
        }
    }

    Err(AudioError::Io(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        "could not allocate unique clipboard audio filename",
    )))
}

/// Create a private timestamped WAV file and return its path alongside a streaming 16 kHz mono
/// 16-bit PCM writer so recordings stream to disk in constant memory without truncation.
pub fn create_clipboard_audio_wav_writer(
    dir: &Path,
) -> Result<(PathBuf, WavI16StreamWriter), AudioError> {
    let (path, file) = open_unique_wav_file(dir)?;
    match WavI16StreamWriter::from_file(file, TARGET_SAMPLE_RATE, TARGET_CHANNELS) {
        Ok(writer) => Ok((path, writer)),
        Err(err) => {
            remove_clipboard_audio_file(&path);
            Err(err)
        }
    }
}

/// Encode `samples_16k` (16 kHz mono `f32`) as a 16-bit PCM WAV file inside `dir` with an
/// AI-chat-friendly timestamped filename (e.g. `pulsescribe-2026-12-20_14-37-18.wav`).
pub fn write_clipboard_audio_wav(dir: &Path, samples_16k: &[f32]) -> Result<PathBuf, AudioError> {
    let wav_bytes = encode_wav_i16_bytes(samples_16k, TARGET_SAMPLE_RATE, TARGET_CHANNELS)?;
    let (path, mut file) = open_unique_wav_file(dir)?;
    if let Err(err) = file.write_all(&wav_bytes).and_then(|()| file.flush()) {
        drop(file);
        remove_clipboard_audio_file(&path);
        return Err(AudioError::Io(err));
    }
    Ok(path)
}

/// Delete a temporary clipboard audio file with bounded retries for transient Windows file locks.
pub fn remove_clipboard_audio_file(path: &Path) {
    for attempt in 0..8 {
        match fs::remove_file(path) {
            Ok(()) => return,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return,
            Err(err) if is_retryable_remove_error(&err) && attempt < 7 => {
                std::thread::sleep(Duration::from_millis(25 * (attempt + 1)));
            }
            Err(err) => {
                tracing::debug!(
                    path = %path.display(),
                    error = %err,
                    "failed to delete temporary clipboard audio file"
                );
                return;
            }
        }
    }
}

fn paths_match(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    match (fs::canonicalize(a), fs::canonicalize(b)) {
        (Ok(ca), Ok(cb)) => ca == cb,
        _ => false,
    }
}

/// Return `true` when `candidate` is a regular `pulsescribe-*.wav` file directly inside `dir`.
pub fn is_clipboard_audio_file_in_dir(dir: &Path, candidate: &Path) -> bool {
    let Some(name) = candidate.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    if !name.starts_with(FILE_PREFIX) || !name.ends_with(".wav") {
        return false;
    }
    let Some(parent) = candidate.parent() else {
        return false;
    };
    paths_match(parent, dir) && candidate.is_file()
}

/// Remove orphaned `pulsescribe-*.wav` regular files inside `dir` left behind by a prior
/// process, excluding `preserve_path` (for example a file still referenced by the OS clipboard).
/// Never follows symlinks.
pub fn cleanup_orphaned_clipboard_audio_files(dir: &Path, preserve_path: Option<&Path>) -> usize {
    let Ok(entries) = fs::read_dir(dir) else {
        return 0;
    };
    let mut removed = 0usize;
    for entry in entries.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if !file_type.is_file() {
            continue;
        }
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if name_str.starts_with(FILE_PREFIX) && name_str.ends_with(".wav") {
            let path = entry.path();
            if preserve_path.is_some_and(|keep| paths_match(&path, keep)) {
                continue;
            }
            if fs::remove_file(&path).is_ok() {
                removed += 1;
            }
        }
    }
    removed
}

fn is_retryable_remove_error(err: &std::io::Error) -> bool {
    err.kind() == std::io::ErrorKind::PermissionDenied
        || matches!(err.raw_os_error(), Some(32) | Some(33))
}

#[cfg(test)]
mod tests {
    use super::*;
    use pulsescribe_audio::read_wav;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    static DIR_SEQ: AtomicU64 = AtomicU64::new(0);

    fn unique_dir(tag: &str) -> PathBuf {
        let seq = DIR_SEQ.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!(
            "pulsescribe-clip-audio-test-{tag}-{}-{nanos}-{seq}",
            std::process::id()
        ))
    }

    #[test]
    fn writes_valid_private_wav_and_preserves_active_file_during_orphan_cleanup() {
        let dir = unique_dir("wav");
        let samples = vec![0.1_f32, -0.1, 0.25, -0.25, 0.0];

        let p1 = write_clipboard_audio_wav(&dir, &samples).expect("write first wav");
        let (p2, mut stream) =
            create_clipboard_audio_wav_writer(&dir).expect("create streaming wav");
        stream.push_samples(&samples).unwrap();
        stream.finalize().unwrap();
        assert_ne!(p1, p2);
        assert!(p1.exists());
        assert!(p2.exists());
        assert!(is_clipboard_audio_file_in_dir(&dir, &p2));

        let decoded = read_wav(&p2).expect("streamed file must be valid WAV");
        assert_eq!(decoded.sample_rate(), TARGET_SAMPLE_RATE);
        assert_eq!(decoded.channels(), TARGET_CHANNELS);
        assert_eq!(decoded.samples().len(), samples.len());

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let dir_mode = fs::metadata(&dir).unwrap().permissions().mode() & 0o777;
            let file_mode = fs::metadata(&p1).unwrap().permissions().mode() & 0o777;
            assert_eq!(dir_mode, 0o700);
            assert_eq!(file_mode, 0o600);
        }

        // Unrelated files and the preserved active clipboard file must survive startup cleanup.
        let unrelated = dir.join("keep-me.txt");
        fs::write(&unrelated, "keep").unwrap();

        let removed = cleanup_orphaned_clipboard_audio_files(&dir, Some(&p2));
        assert_eq!(removed, 1);
        assert!(!p1.exists());
        assert!(p2.exists());
        assert!(unrelated.exists());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn clipboard_audio_dir_is_scoped_per_config_dir() {
        let a = clipboard_audio_dir_for_config(Path::new("/tmp/pulsescribe-profile-a"));
        let b = clipboard_audio_dir_for_config(Path::new("/tmp/pulsescribe-profile-b"));
        assert_ne!(a, b);
    }
}
