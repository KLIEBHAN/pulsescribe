//! Damage checks and backups for files that users also edit by hand
//! (`prompts.toml`, `vocabulary.json`).

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use chrono::Local;
use serde::Serialize;

use crate::atomic_io::create_new_private_file;

const MAX_BACKUP_ATTEMPTS: u32 = 1000;

/// Why PulseScribe cannot use a file, or parts of it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum FileProblem {
    /// Reading failed, for example because of missing permissions.
    Unreadable { message: String },
    /// The text is not valid TOML or JSON.
    Syntax { line: usize },
    /// The file is valid, but this entry has the wrong form and is ignored.
    Structure { entry: String },
}

impl FileProblem {
    pub(crate) fn syntax_at(raw: &[u8], offset: usize) -> Self {
        let before = &raw[..offset.min(raw.len())];
        Self::Syntax {
            line: 1 + before.iter().filter(|&&byte| byte == b'\n').count(),
        }
    }
}

/// Read `path`, returning `None` if it does not exist.
pub(crate) fn read_if_exists(path: &Path) -> io::Result<Option<Vec<u8>>> {
    match fs::read(path) {
        Ok(raw) => Ok(Some(raw)),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(read_error(path, &err)),
    }
}

pub(crate) fn read_error(path: &Path, err: &io::Error) -> io::Error {
    io::Error::new(
        err.kind(),
        format!(
            "Could not read {}, so nothing was changed: {err}",
            file_name(path)
        ),
    )
}

/// Inspect `path` with the format's own `find_problem`. A missing file is fine.
pub(crate) fn check_file(
    path: &Path,
    find_problem: fn(&[u8]) -> Option<FileProblem>,
) -> Option<FileProblem> {
    match fs::read(path) {
        Ok(raw) => find_problem(&raw),
        Err(err) if err.kind() == io::ErrorKind::NotFound => None,
        Err(err) => Some(FileProblem::Unreadable {
            message: err.to_string(),
        }),
    }
}

/// Store `raw`, the content of the damaged file at `path`, next to it as
/// `<name>.backup-YYYYMMDD-HHMMSS.<ext>` (`0600` on Unix). Never replaces a file.
pub(crate) fn back_up(path: &Path, raw: &[u8]) -> io::Result<()> {
    let stamp = Local::now().format("%Y%m%d-%H%M%S").to_string();
    write_backup(path, raw, &stamp).map(drop).map_err(|err| {
        io::Error::new(
            err.kind(),
            format!(
                "Could not back up {}, so nothing was changed: {err}",
                file_name(path)
            ),
        )
    })
}

fn write_backup(path: &Path, raw: &[u8], stamp: &str) -> io::Result<PathBuf> {
    let part = |value: Option<&std::ffi::OsStr>| value.unwrap_or_default().display().to_string();
    let (stem, extension) = (part(path.file_stem()), part(path.extension()));
    for attempt in 1..=MAX_BACKUP_ATTEMPTS {
        let suffix = if attempt == 1 {
            String::new()
        } else {
            format!("-{attempt}")
        };
        let backup = path.with_file_name(format!("{stem}.backup-{stamp}{suffix}.{extension}"));
        let mut file = match create_new_private_file(&backup) {
            Ok(file) => file,
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        };
        if let Err(err) = file.write_all(raw).and_then(|()| file.sync_all()) {
            drop(file);
            let _ = fs::remove_file(&backup);
            return Err(err);
        }
        return Ok(backup);
    }
    Err(io::ErrorKind::AlreadyExists.into())
}

fn file_name(path: &Path) -> std::path::Display<'_> {
    Path::new(path.file_name().unwrap_or_default()).display()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backups_keep_the_bytes_and_never_replace_an_older_one() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("prompts.toml");

        let first = write_backup(&path, b"first \xff", "20270102-093000").unwrap();
        let second = write_backup(&path, b"second", "20270102-093000").unwrap();

        assert_eq!(
            first,
            dir.path().join("prompts.backup-20270102-093000.toml")
        );
        assert_eq!(
            second,
            dir.path().join("prompts.backup-20270102-093000-2.toml")
        );
        assert_eq!(fs::read(&first).unwrap(), b"first \xff");
        assert_eq!(fs::read(&second).unwrap(), b"second");

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&first).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
    }
}
