//! Recording files named `pulsescribe-<timestamp>.wav`, and the 7-day retention of recordings
//! that could not be delivered ([`AppPaths::kept_recordings_dir`](crate::paths::AppPaths)).

use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use chrono::Local;

use crate::atomic_io::create_new_private_file;
use crate::paths::ensure_private_dir;

const FILE_PREFIX: &str = "pulsescribe-";
const FILE_EXTENSION: &str = ".wav";
const KEPT_RECORDING_MAX_AGE: Duration = Duration::from_secs(7 * 24 * 60 * 60);

pub fn is_recording_file_name(name: &str) -> bool {
    name.starts_with(FILE_PREFIX) && name.ends_with(FILE_EXTENSION)
}

/// Create an empty, owner-only recording file with a free name in the private folder `dir`.
pub fn create_recording_file(dir: &Path) -> io::Result<(PathBuf, File)> {
    ensure_private_dir(dir)?;

    let stamp = Local::now().format("%Y-%m-%d_%H-%M-%S").to_string();
    for attempt in 0u32..1000 {
        let suffix = if attempt == 0 {
            String::new()
        } else {
            format!("-{attempt}")
        };
        let path = dir.join(format!("{FILE_PREFIX}{stamp}{suffix}{FILE_EXTENSION}"));
        match create_new_private_file(&path) {
            Ok(file) => return Ok((path, file)),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        }
    }

    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "could not allocate unique recording filename",
    ))
}

/// Move the recording at `path` into `kept_dir` and return its new path. It stays there until
/// [`delete_expired_recordings`] finds it older than 7 days.
pub fn keep_recording(path: &Path, kept_dir: &Path) -> io::Result<PathBuf> {
    if kept_dir.is_symlink() {
        return Err(io::Error::other("folder is a symbolic link"));
    }
    // The new empty file reserves a free name, so no kept recording is ever overwritten.
    let (target, placeholder) = create_recording_file(kept_dir)?;
    drop(placeholder);
    // Renaming fails across volumes.
    if let Err(err) = fs::rename(path, &target).or_else(|_| fs::copy(path, &target).map(drop)) {
        let _ = fs::remove_file(&target);
        return Err(err);
    }
    let _ = fs::remove_file(path);
    // Both take over the permissions of the source. The folder itself is private in any case.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&target, fs::Permissions::from_mode(0o600));
    }
    Ok(target)
}

/// Delete recordings in `kept_dir` that are older than 7 days and return how many.
pub fn delete_expired_recordings(kept_dir: &Path) -> usize {
    if kept_dir.is_symlink() {
        return 0;
    }
    remove_recordings(kept_dir, |entry| {
        entry
            .metadata()
            .and_then(|meta| meta.modified())
            .is_ok_and(|modified| {
                SystemTime::now()
                    .duration_since(modified)
                    .is_ok_and(|age| age > KEPT_RECORDING_MAX_AGE)
            })
    })
}

/// Remove the recordings directly inside `dir` that `should_remove` selects.
/// Never follows symlinks.
pub fn remove_recordings(dir: &Path, should_remove: impl Fn(&fs::DirEntry) -> bool) -> usize {
    let Ok(entries) = fs::read_dir(dir) else {
        return 0;
    };
    let mut removed = 0usize;
    for entry in entries.flatten() {
        if entry.file_type().is_ok_and(|file_type| file_type.is_file())
            && entry
                .file_name()
                .to_str()
                .is_some_and(is_recording_file_name)
            && should_remove(&entry)
            && fs::remove_file(entry.path()).is_ok()
        {
            removed += 1;
        }
    }
    removed
}
