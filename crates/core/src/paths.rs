//! Standard `~/.pulsescribe/` directory layout and file metadata signatures.
//!
//! Mirrors `utils/paths.py` and `utils/file_signatures.py`.

use std::env;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// Stable file metadata tuple `(mtime_ns, size, ctime_ns)` for lightweight cache invalidation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct FileSignature {
    pub mtime_ns: i128,
    pub size: u64,
    pub ctime_ns: i128,
}

/// Convert a `SystemTime` into signed nanoseconds relative to `UNIX_EPOCH`,
/// preserving negative timestamps for valid pre-1970 file times.
fn system_time_to_ns(time: SystemTime) -> i128 {
    match time.duration_since(UNIX_EPOCH) {
        Ok(duration) => duration.as_nanos() as i128,
        Err(err) => -(err.duration().as_nanos() as i128),
    }
}

/// Build a stable file signature from already-fetched filesystem metadata
/// (for example from an open `File::metadata()` handle to avoid stat/open TOCTOU).
pub fn file_signature_from_metadata(meta: &fs::Metadata) -> FileSignature {
    let mtime_ns = meta.modified().map(system_time_to_ns).unwrap_or(0);
    let ctime_ns = metadata_ctime_ns(meta);

    FileSignature {
        mtime_ns,
        size: meta.len(),
        ctime_ns,
    }
}

/// Build a stable file signature from filesystem metadata.
pub fn build_file_signature(path: &Path) -> io::Result<FileSignature> {
    let meta = fs::metadata(path)?;
    Ok(file_signature_from_metadata(&meta))
}

#[cfg(unix)]
fn metadata_ctime_ns(meta: &fs::Metadata) -> i128 {
    use std::os::unix::fs::MetadataExt;
    i128::from(meta.ctime()) * 1_000_000_000 + i128::from(meta.ctime_nsec())
}

#[cfg(not(unix))]
fn metadata_ctime_ns(meta: &fs::Metadata) -> i128 {
    meta.created().map(system_time_to_ns).unwrap_or(0)
}

/// Return `true` when `meta` already represents an owner-only (`0600`) regular file
/// without any group, other, or special mode bits on Unix (always `true` on non-Unix).
pub fn is_owner_only_file_mode(meta: &fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o7777 == 0o600
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        true
    }
}

/// Create a private directory (and any missing parent directories) and enforce
/// owner-only (`0700`) permissions on Unix.
///
/// Creates the leaf directory directly with mode `0700` via `DirBuilderExt::mode`
/// (avoiding any `0755 -> 0700` race window) and tightens pre-existing directories
/// that grant group/other or special bits while preserving narrower owner permissions
/// (such as `0500`). Fails closed if permissions cannot be inspected or tightened
/// (for example when an existing directory is owned by another local user).
pub fn ensure_private_dir(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};

        fn tighten_existing_dir(path: &Path, meta: &fs::Metadata) -> io::Result<()> {
            if !meta.is_dir() {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    format!("path exists and is not a directory: {}", path.display()),
                ));
            }
            let mode = meta.permissions().mode();
            if mode & 0o7077 != 0 {
                fs::set_permissions(path, fs::Permissions::from_mode(mode & 0o700))?;
            }
            Ok(())
        }

        match fs::metadata(path) {
            Ok(meta) => return tighten_existing_dir(path, &meta),
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => return Err(err),
        }

        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            fs::create_dir_all(parent)?;
        }

        let mut builder = fs::DirBuilder::new();
        builder.mode(0o700);
        match builder.create(path) {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
                let meta = fs::metadata(path)?;
                tighten_existing_dir(path, &meta)
            }
            Err(err) => Err(err),
        }
    }

    #[cfg(not(unix))]
    {
        fs::create_dir_all(path)
    }
}

/// Resolve the current user's home directory from standard OS environment variables.
pub fn home_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        if let Some(profile) = env::var_os("USERPROFILE").filter(|v| !v.is_empty()) {
            return Some(PathBuf::from(profile));
        }
        let drive = env::var_os("HOMEDRIVE").filter(|v| !v.is_empty())?;
        let path = env::var_os("HOMEPATH").filter(|v| !v.is_empty())?;
        let mut combined = drive;
        combined.push(path);
        Some(PathBuf::from(combined))
    }
    #[cfg(not(windows))]
    {
        env::var_os("HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    }
}

/// Canonical paths under `~/.pulsescribe/` plus resource path resolution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppPaths {
    config_dir: PathBuf,
}

impl AppPaths {
    /// Create an `AppPaths` rooted at an explicit configuration directory.
    pub fn new(config_dir: impl Into<PathBuf>) -> Self {
        Self {
            config_dir: config_dir.into(),
        }
    }

    /// Derive `~/.pulsescribe` from an explicit home directory.
    pub fn from_home(home: &Path) -> Self {
        Self::new(home.join(".pulsescribe"))
    }

    /// Derive `~/.pulsescribe` from the current user's home directory.
    pub fn default_user() -> Option<Self> {
        home_dir().map(|home| Self::from_home(&home))
    }

    pub fn config_dir(&self) -> &Path {
        &self.config_dir
    }

    pub fn env_file(&self) -> PathBuf {
        self.config_dir.join(".env")
    }

    pub fn preferences_file(&self) -> PathBuf {
        self.config_dir.join("preferences.json")
    }

    pub fn history_file(&self) -> PathBuf {
        self.config_dir.join("history.jsonl")
    }

    pub fn vocabulary_file(&self) -> PathBuf {
        self.config_dir.join("vocabulary.json")
    }

    pub fn prompts_file(&self) -> PathBuf {
        self.config_dir.join("prompts.toml")
    }

    pub fn logs_dir(&self) -> PathBuf {
        self.config_dir.join("logs")
    }

    pub fn log_file(&self) -> PathBuf {
        self.logs_dir().join("pulsescribe.log")
    }

    /// Create `~/.pulsescribe` if needed and enforce owner-only (`0700`) permissions on Unix.
    pub fn ensure_config_dir(&self) -> io::Result<()> {
        ensure_private_dir(&self.config_dir)
    }

    /// Create `~/.pulsescribe` and `~/.pulsescribe/logs` with owner-only (`0700`) permissions on Unix.
    pub fn ensure_logs_dir(&self) -> io::Result<()> {
        self.ensure_config_dir()?;
        ensure_private_dir(&self.logs_dir())
    }

    /// Resolve a relative resource path under a bundle or checkout base directory.
    pub fn resolve_resource(base_dir: &Path, relative_path: &str) -> PathBuf {
        base_dir.join(relative_path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_paths_match_pulsescribe_layout() {
        let paths = AppPaths::from_home(Path::new("/tmp/test-home"));
        assert_eq!(paths.config_dir(), Path::new("/tmp/test-home/.pulsescribe"));
        assert_eq!(
            paths.env_file(),
            Path::new("/tmp/test-home/.pulsescribe/.env")
        );
        assert_eq!(
            paths.preferences_file(),
            Path::new("/tmp/test-home/.pulsescribe/preferences.json")
        );
        assert_eq!(
            paths.history_file(),
            Path::new("/tmp/test-home/.pulsescribe/history.jsonl")
        );
        assert_eq!(
            paths.vocabulary_file(),
            Path::new("/tmp/test-home/.pulsescribe/vocabulary.json")
        );
        assert_eq!(
            paths.prompts_file(),
            Path::new("/tmp/test-home/.pulsescribe/prompts.toml")
        );
        assert_eq!(
            paths.log_file(),
            Path::new("/tmp/test-home/.pulsescribe/logs/pulsescribe.log")
        );
        assert_eq!(
            AppPaths::resolve_resource(Path::new("/app"), "ui/assets/check.svg"),
            Path::new("/app/ui/assets/check.svg")
        );
    }

    #[test]
    fn system_time_to_ns_preserves_signed_pre_epoch_timestamps() {
        use std::time::Duration;

        // Use 100 ns multiples to match Windows FILETIME tick granularity.
        let post = UNIX_EPOCH + Duration::new(42, 500);
        assert_eq!(system_time_to_ns(post), 42_000_000_500);

        let pre = UNIX_EPOCH - Duration::new(10, 200);
        assert_eq!(system_time_to_ns(pre), -10_000_000_200);
    }

    #[cfg(unix)]
    #[test]
    fn ensure_private_dir_sets_0700_tightens_loose_modes_and_preserves_0500() {
        use std::os::unix::fs::PermissionsExt;

        let mode_of = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;

        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "pulsescribe-core-paths-{}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&root).unwrap();
        fs::set_permissions(&root, fs::Permissions::from_mode(0o755)).unwrap();

        let paths = AppPaths::from_home(&root);
        let config_dir = paths.config_dir();

        // 1. Fresh creation creates ~/.pulsescribe with 0700 without altering parent permissions.
        paths.ensure_config_dir().unwrap();
        assert_eq!(mode_of(config_dir), 0o700);
        assert_eq!(mode_of(&root), 0o755);

        // 2. Existing 0755 directory is tightened to 0700.
        fs::set_permissions(config_dir, fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(mode_of(config_dir), 0o755);
        paths.ensure_config_dir().unwrap();
        assert_eq!(mode_of(config_dir), 0o700);

        // 3. Narrower owner-only mode (0500) is preserved; 0555 tightens to 0500 without granting write.
        fs::set_permissions(config_dir, fs::Permissions::from_mode(0o500)).unwrap();
        paths.ensure_config_dir().unwrap();
        assert_eq!(mode_of(config_dir), 0o500);

        fs::set_permissions(config_dir, fs::Permissions::from_mode(0o555)).unwrap();
        paths.ensure_config_dir().unwrap();
        assert_eq!(mode_of(config_dir), 0o500);
        fs::set_permissions(config_dir, fs::Permissions::from_mode(0o700)).unwrap();

        // 4. ensure_logs_dir secures both config_dir and logs_dir.
        let logs_root = root.join("nested-home");
        let logs_paths = AppPaths::from_home(&logs_root);
        logs_paths.ensure_logs_dir().unwrap();
        assert_eq!(mode_of(logs_paths.config_dir()), 0o700);
        assert_eq!(mode_of(&logs_paths.logs_dir()), 0o700);

        // 5. Existing regular file at target path fails with AlreadyExists.
        let file_obstacle = root.join("not-a-dir");
        fs::write(&file_obstacle, "obstacle").unwrap();
        let err = ensure_private_dir(&file_obstacle).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);

        let _ = fs::remove_dir_all(&root);
    }
}
