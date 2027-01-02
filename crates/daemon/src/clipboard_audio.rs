//! Private temporary WAV file storage and cleanup for Audio-to-Clipboard mode.
//!
//! Creates owner-only (`0700` dir / `0600` file on Unix) timestamped `.wav` files scoped per
//! `config_dir` so recordings can stream directly to disk, be pasted into AI chats as real files,
//! and be cleaned up cleanly once the OS clipboard moves on. Recordings that could not be copied
//! move to the config directory and stay there for 7 days.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use pulsescribe_audio::{AudioError, WavI16StreamWriter, TARGET_CHANNELS, TARGET_SAMPLE_RATE};
use pulsescribe_core::paths::AppPaths;
use pulsescribe_core::recordings;

const CLIPBOARD_AUDIO_DIR_NAME: &str = "pulsescribe-clipboard";
/// Folder inside the temporary audio directory for recordings that cannot be moved to
/// [`AppPaths::kept_recordings_dir`]. The cleanup of orphaned files skips it.
const KEPT_FALLBACK_DIR_NAME: &str = "kept";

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

/// Create a private timestamped WAV file and return its path alongside a streaming 16 kHz mono
/// 16-bit PCM writer so recordings stream to disk in constant memory without truncation.
pub fn create_clipboard_audio_wav_writer(
    dir: &Path,
) -> Result<(PathBuf, WavI16StreamWriter), AudioError> {
    let (path, file) = recordings::create_recording_file(dir)?;
    match WavI16StreamWriter::from_file(file, TARGET_SAMPLE_RATE, TARGET_CHANNELS) {
        Ok(writer) => Ok((path, writer)),
        Err(err) => {
            remove_clipboard_audio_file(&path);
            Err(err)
        }
    }
}

/// Delete a temporary file with bounded retries for transient Windows file locks.
pub(crate) fn remove_file_with_retry(path: &Path) {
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
                    "failed to delete temporary file"
                );
                return;
            }
        }
    }
}

/// Delete a temporary clipboard audio file with bounded retries for transient Windows file locks.
pub(crate) fn remove_clipboard_audio_file(path: &Path) {
    remove_file_with_retry(path);
}

/// Keep a recording that could not be copied to the clipboard for 7 days and log where it is.
pub(crate) fn keep_recording(path: &Path, kept_dir: &Path) {
    let fallback_dir = path.with_file_name(KEPT_FALLBACK_DIR_NAME);
    for dir in [kept_dir, &fallback_dir] {
        match recordings::keep_recording(path, dir) {
            Ok(kept) => {
                tracing::warn!(path = %kept.display(), "recording kept on disk for 7 days");
                return;
            }
            Err(err) => tracing::warn!(
                dir = %dir.display(),
                error = %err,
                "could not move recording"
            ),
        }
    }
    tracing::error!(
        path = %path.display(),
        "recording stays in the temporary folder; the next app start deletes it"
    );
}

/// Delete recordings kept by [`keep_recording`] for more than 7 days.
pub(crate) fn delete_expired_kept_recordings(paths: &AppPaths) {
    let fallback_dir =
        clipboard_audio_dir_for_config(paths.config_dir()).join(KEPT_FALLBACK_DIR_NAME);
    for dir in [paths.kept_recordings_dir(), fallback_dir] {
        let removed = recordings::delete_expired_recordings(&dir);
        if removed > 0 {
            tracing::info!(removed, dir = %dir.display(), "deleted recordings kept for 7 days");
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
    if !recordings::is_recording_file_name(name) {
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
    recordings::remove_recordings(dir, |entry| {
        !preserve_path.is_some_and(|keep| paths_match(&entry.path(), keep))
    })
}

#[cfg(windows)]
fn is_retryable_remove_error(err: &std::io::Error) -> bool {
    err.kind() == std::io::ErrorKind::PermissionDenied
        || matches!(err.raw_os_error(), Some(32 | 33))
}

#[cfg(not(windows))]
fn is_retryable_remove_error(err: &std::io::Error) -> bool {
    err.kind() == std::io::ErrorKind::PermissionDenied
}

#[cfg(test)]
mod tests {
    use super::*;
    use pulsescribe_audio::read_wav;

    #[test]
    fn writes_valid_private_wav_and_preserves_active_file_during_orphan_cleanup() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("wav");
        let samples = vec![0.1_f32, -0.1, 0.25, -0.25, 0.0];

        let (p1, mut s1) =
            create_clipboard_audio_wav_writer(&dir).expect("create first streaming wav");
        s1.push_samples(&samples).unwrap();
        s1.finalize().unwrap();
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
    }

    #[test]
    fn clipboard_audio_dir_is_scoped_per_config_dir() {
        let a = clipboard_audio_dir_for_config(Path::new("/tmp/pulsescribe-profile-a"));
        let b = clipboard_audio_dir_for_config(Path::new("/tmp/pulsescribe-profile-b"));
        assert_ne!(a, b);
    }
}
