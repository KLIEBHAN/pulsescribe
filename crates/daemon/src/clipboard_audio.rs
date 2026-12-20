//! Private temporary WAV file storage and cleanup for Audio-to-Clipboard mode.
//!
//! Creates owner-only (`0700` dir / `0600` file on Unix) timestamped `.wav` files so the user
//! can paste recorded audio directly into AI chats as a real file, then cleans them up cleanly
//! once the OS clipboard moves on.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::Local;
use pulsescribe_audio::{encode_wav_i16_bytes, AudioError, TARGET_CHANNELS, TARGET_SAMPLE_RATE};
use pulsescribe_core::paths::ensure_private_dir;

const CLIPBOARD_AUDIO_DIR_NAME: &str = "pulsescribe-clipboard";
const FILE_PREFIX: &str = "pulsescribe-";
const FILE_EXTENSION: &str = "wav";

/// Default per-user temporary directory holding active clipboard audio files.
pub fn default_clipboard_audio_dir() -> PathBuf {
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        if let Some(runtime) = std::env::var_os("XDG_RUNTIME_DIR").filter(|v| !v.is_empty()) {
            return PathBuf::from(runtime).join(CLIPBOARD_AUDIO_DIR_NAME);
        }
    }
    std::env::temp_dir().join(CLIPBOARD_AUDIO_DIR_NAME)
}

/// Encode `samples_16k` (16 kHz mono `f32`) as a 16-bit PCM WAV file inside `dir` with an
/// AI-chat-friendly timestamped filename (e.g. `pulsescribe-2026-12-20_14-37-18.wav`).
pub fn write_clipboard_audio_wav(dir: &Path, samples_16k: &[f32]) -> Result<PathBuf, AudioError> {
    let wav_bytes = encode_wav_i16_bytes(samples_16k, TARGET_SAMPLE_RATE, TARGET_CHANNELS)?;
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
            Ok(mut file) => {
                if let Err(err) = file.write_all(&wav_bytes).and_then(|()| file.flush()) {
                    drop(file);
                    remove_clipboard_audio_file(&path);
                    return Err(AudioError::Io(err));
                }
                return Ok(path);
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(AudioError::Io(err)),
        }
    }

    Err(AudioError::Io(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        "could not allocate unique clipboard audio filename",
    )))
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

/// Remove orphaned `pulsescribe-*.wav` regular files left in the clipboard audio temp directory
/// from a prior crashed or terminated process. Never follows symlinks.
pub fn cleanup_orphaned_clipboard_audio_files(dir: Option<&Path>) -> usize {
    let target = dir
        .map(Path::to_path_buf)
        .unwrap_or_else(default_clipboard_audio_dir);
    let Ok(entries) = fs::read_dir(&target) else {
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
    fn writes_valid_private_wav_and_cleans_up_orphans() {
        let dir = unique_dir("wav");
        let samples = vec![0.1_f32, -0.1, 0.25, -0.25, 0.0];

        let p1 = write_clipboard_audio_wav(&dir, &samples).expect("write first wav");
        let p2 = write_clipboard_audio_wav(&dir, &samples).expect("write second wav");
        assert_ne!(p1, p2);
        assert!(p1.exists());
        assert!(p2.exists());

        let decoded = read_wav(&p1).expect("written file must be valid WAV");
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

        // Unrelated files in the same directory must not be touched by orphan cleanup.
        let unrelated = dir.join("keep-me.txt");
        fs::write(&unrelated, "keep").unwrap();

        let removed = cleanup_orphaned_clipboard_audio_files(Some(&dir));
        assert_eq!(removed, 2);
        assert!(!p1.exists());
        assert!(!p2.exists());
        assert!(unrelated.exists());

        let _ = fs::remove_dir_all(&dir);
    }
}
