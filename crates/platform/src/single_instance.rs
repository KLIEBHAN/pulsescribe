//! Per-config-dir OS single-instance lock with second-launch activation.
//!
//! - **Unix (macOS/Linux):** Binds a `0600` Unix domain socket (`pulsescribe.sock`, falling back
//!   to `$TMPDIR` when `config_dir` approaches macOS's 104-byte `SUN_LEN` limit). A second launch
//!   connects, sends `"open\n"` to focus the running instance's window, and exits cleanly.
//! - **Windows:** Acquires a per-config-dir named kernel mutex (`Local\PulseScribeSingleInstance_<hash>`)
//!   paired with a latched auto-reset activation event (`Local\PulseScribeSingleInstanceActivate_<hash>`).
//!   A second launch signals the activation event and exits cleanly; the kernel preserves early signals
//!   until the primary instance starts listening and releases all objects automatically on crash.

use std::path::Path;

/// Result of attempting to acquire the desktop single-instance lock.
pub enum SingleInstanceOutcome {
    /// Lock acquired; keep the guard alive for the lifetime of the desktop process.
    Acquired(SingleInstanceGuard),
    /// Another PulseScribe instance already owns this `config_dir` and has been signaled to activate.
    AlreadyRunning,
}

/// Return `true` when an OS process with `pid` is currently alive.
pub fn is_process_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }

    #[cfg(unix)]
    {
        let Ok(raw_pid) = i32::try_from(pid) else {
            return false;
        };
        #[allow(unsafe_code)]
        let res = {
            extern "C" {
                fn kill(pid: i32, sig: i32) -> i32;
            }
            // SAFETY: POSIX `kill(pid, 0)` checks process existence without sending a signal
            // and is valid for any positive `pid <= i32::MAX`.
            unsafe { kill(raw_pid, 0) }
        };
        res == 0 || std::io::Error::last_os_error().kind() == std::io::ErrorKind::PermissionDenied
    }

    #[cfg(windows)]
    {
        use windows::Win32::Foundation::{ERROR_ACCESS_DENIED, WIN32_ERROR};
        use windows::Win32::System::Threading::{
            GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
        };

        const STILL_ACTIVE: u32 = 259;

        #[allow(unsafe_code)]
        // SAFETY: `OpenProcess` requests read-only query rights and the returned handle is
        // immediately wrapped in `OwnedHandle`, which closes it on drop via `CloseHandle`.
        let open_result = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) };
        match open_result {
            Ok(raw_handle) => {
                let handle = crate::windows::OwnedHandle(raw_handle);
                let mut exit_code: u32 = 0;
                #[allow(unsafe_code)]
                // SAFETY: `handle.0` is a valid process handle opened with
                // `PROCESS_QUERY_LIMITED_INFORMATION` and `&mut exit_code` is writable.
                let ok = unsafe { GetExitCodeProcess(handle.0, &mut exit_code) }.is_ok();
                ok && exit_code == STILL_ACTIVE
            }
            Err(err) => WIN32_ERROR::from_error(&err) == Some(ERROR_ACCESS_DENIED),
        }
    }

    #[cfg(not(any(unix, windows)))]
    {
        false
    }
}

/// Deterministic 64-bit FNV-1a hash used to scope single-instance names to `config_dir`.
pub(crate) fn hash_config_dir(config_dir: &Path) -> u64 {
    let normalized = std::fs::canonicalize(config_dir).unwrap_or_else(|_| config_dir.to_path_buf());
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in normalized.as_os_str().as_encoded_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

#[cfg(unix)]
mod imp {
    use std::ffi::OsString;
    use std::fs::{self, OpenOptions};
    use std::io::{self, Read, Write};
    use std::os::unix::fs::{
        DirBuilderExt, FileTypeExt, MetadataExt, OpenOptionsExt, PermissionsExt,
    };
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use std::thread::{self, JoinHandle};
    use std::time::{Duration, SystemTime};

    use super::{hash_config_dir, SingleInstanceOutcome};
    use crate::PlatformError;

    /// Conservative ceiling below macOS's 104-byte `sockaddr_un.sun_path` limit.
    const MAX_UNIX_SOCKET_PATH_BYTES: usize = 96;
    const SOCKET_IO_TIMEOUT: Duration = Duration::from_millis(250);
    const STALE_CLEANUP_LOCK_AGE: Duration = Duration::from_secs(5);
    const OPEN_CMD: &[u8] = b"open\n";
    const WAKE_CMD: &[u8] = b"quit\n";

    #[allow(unsafe_code)]
    fn current_euid() -> u32 {
        extern "C" {
            fn geteuid() -> u32;
        }
        // SAFETY: POSIX `geteuid(2)` is thread-safe, takes no arguments, and cannot fail.
        unsafe { geteuid() }
    }

    pub(crate) fn resolve_socket_path(config_dir: &Path) -> PathBuf {
        let direct = config_dir.join("pulsescribe.sock");
        if direct.as_os_str().len() <= MAX_UNIX_SOCKET_PATH_BYTES {
            return direct;
        }
        let hash = hash_config_dir(config_dir);
        let uid = current_euid();
        std::env::temp_dir()
            .join(format!("ps-{uid}-{hash:016x}"))
            .join("s.sock")
    }

    /// Create or verify a private `0700` fallback directory under `$TMPDIR` without ever
    /// following symlinks or accepting directories owned by another local user.
    fn ensure_private_fallback_dir(path: &Path) -> io::Result<()> {
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            fs::create_dir_all(parent)?;
        }

        let expected_uid = current_euid();
        let mut builder = fs::DirBuilder::new();
        builder.mode(0o700);
        match builder.create(path) {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
                let meta = fs::symlink_metadata(path)?;
                if meta.file_type().is_symlink() || !meta.is_dir() {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        format!(
                            "refusing to use symlink or non-directory as fallback socket dir: {}",
                            path.display()
                        ),
                    ));
                }
                if meta.uid() != expected_uid {
                    return Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        format!(
                            "fallback socket directory is not owned by current user: {}",
                            path.display()
                        ),
                    ));
                }
                let mode = meta.permissions().mode();
                if mode & 0o7077 != 0 {
                    fs::set_permissions(path, fs::Permissions::from_mode(mode & 0o700))?;
                    let after = fs::symlink_metadata(path)?;
                    if after.file_type().is_symlink()
                        || !after.is_dir()
                        || after.uid() != expected_uid
                        || after.ino() != meta.ino()
                        || after.permissions().mode() & 0o7077 != 0
                    {
                        return Err(io::Error::new(
                            io::ErrorKind::PermissionDenied,
                            format!(
                                "fallback socket directory changed during permission tightening: {}",
                                path.display()
                            ),
                        ));
                    }
                }
                Ok(())
            }
            Err(err) => Err(err),
        }
    }

    fn cleanup_lock_path(socket_path: &Path) -> PathBuf {
        let mut s = OsString::from(socket_path.as_os_str());
        s.push(".lock");
        PathBuf::from(s)
    }

    fn is_existing_socket(path: &Path) -> bool {
        fs::symlink_metadata(path)
            .map(|meta| meta.file_type().is_socket())
            .unwrap_or(false)
    }

    fn socket_inode(path: &Path) -> Option<u64> {
        let meta = fs::symlink_metadata(path).ok()?;
        meta.file_type().is_socket().then_some(meta.ino())
    }

    fn signal_running_instance(path: &Path) -> bool {
        let Ok(mut stream) = UnixStream::connect(path) else {
            return false;
        };
        let _ = stream.set_write_timeout(Some(SOCKET_IO_TIMEOUT));
        let _ = stream.write_all(OPEN_CMD);
        true
    }

    /// Short-lived atomic `O_CREAT | O_EXCL` guard serializing stale socket recovery so two
    /// concurrently starting processes can never unlink each other's freshly bound socket.
    struct StaleCleanupLock(PathBuf);

    impl StaleCleanupLock {
        fn try_acquire(socket_path: &Path) -> Option<Self> {
            let lock_path = cleanup_lock_path(socket_path);
            let try_create = || {
                OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .mode(0o600)
                    .open(&lock_path)
            };
            match try_create() {
                Ok(_) => Some(Self(lock_path)),
                Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
                    // Reclaim only if the lockfile was abandoned by a crashed process.
                    let is_stale = fs::symlink_metadata(&lock_path)
                        .ok()
                        .and_then(|m| m.modified().ok())
                        .and_then(|t| SystemTime::now().duration_since(t).ok())
                        .is_some_and(|age| age > STALE_CLEANUP_LOCK_AGE);
                    if is_stale {
                        let _ = fs::remove_file(&lock_path);
                        try_create().ok().map(|_| Self(lock_path))
                    } else {
                        None
                    }
                }
                Err(_) => None,
            }
        }
    }

    impl Drop for StaleCleanupLock {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.0);
        }
    }

    pub struct SingleInstanceGuard {
        socket_path: PathBuf,
        bound_inode: u64,
        listener: Option<UnixListener>,
        shutdown: Arc<AtomicBool>,
        worker: Option<JoinHandle<()>>,
    }

    impl SingleInstanceGuard {
        pub fn acquire(config_dir: &Path) -> Result<SingleInstanceOutcome, PlatformError> {
            pulsescribe_core::paths::ensure_private_dir(config_dir)?;

            let socket_path = resolve_socket_path(config_dir);
            if let Some(parent) = socket_path.parent() {
                if parent != config_dir {
                    ensure_private_fallback_dir(parent)?;
                }
            }

            // Always attempt atomic kernel `bind()` first — never unlink before probing.
            for attempt in 0..4 {
                match UnixListener::bind(&socket_path) {
                    Ok(listener) => {
                        if let Err(err) =
                            fs::set_permissions(&socket_path, fs::Permissions::from_mode(0o600))
                        {
                            drop(listener);
                            let _ = fs::remove_file(&socket_path);
                            return Err(PlatformError::Io(err));
                        }
                        let bound_inode = socket_inode(&socket_path).unwrap_or(0);
                        return Ok(SingleInstanceOutcome::Acquired(Self {
                            socket_path,
                            bound_inode,
                            listener: Some(listener),
                            shutdown: Arc::new(AtomicBool::new(false)),
                            worker: None,
                        }));
                    }
                    Err(err) if err.kind() == io::ErrorKind::AddrInUse => {
                        if signal_running_instance(&socket_path) {
                            return Ok(SingleInstanceOutcome::AlreadyRunning);
                        }
                        // Serialize stale socket removal with an atomic O_CREAT|O_EXCL lockfile,
                        // and re-verify `connect` while holding it so a live peer is never unlinked.
                        if let Some(_cleanup_guard) = StaleCleanupLock::try_acquire(&socket_path) {
                            if signal_running_instance(&socket_path) {
                                return Ok(SingleInstanceOutcome::AlreadyRunning);
                            }
                            if is_existing_socket(&socket_path) {
                                let _ = fs::remove_file(&socket_path);
                            }
                        } else if attempt < 3 {
                            thread::sleep(Duration::from_millis(25));
                        } else {
                            return Err(PlatformError::Io(err));
                        }
                    }
                    Err(err) => return Err(PlatformError::Io(err)),
                }
            }

            if signal_running_instance(&socket_path) {
                return Ok(SingleInstanceOutcome::AlreadyRunning);
            }
            Err(PlatformError::Io(io::Error::new(
                io::ErrorKind::AddrInUse,
                "failed to bind single-instance socket after retries",
            )))
        }

        /// Spawn a zero-polling listener thread invoking `on_activate` when a second launch connects.
        pub fn start_activation_listener<F>(&mut self, on_activate: F)
        where
            F: Fn() + Send + 'static,
        {
            if self.worker.is_some() {
                return;
            }
            let Some(listener) = self.listener.take() else {
                return;
            };
            let shutdown = Arc::clone(&self.shutdown);
            let handle = thread::Builder::new()
                .name("pulsescribe-instance".to_owned())
                .spawn(move || {
                    for incoming in listener.incoming() {
                        if shutdown.load(Ordering::Acquire) {
                            break;
                        }
                        let mut stream = match incoming {
                            Ok(stream) => stream,
                            Err(err) => {
                                tracing::warn!(
                                    error = %err,
                                    "single-instance listener accept failed"
                                );
                                thread::sleep(Duration::from_millis(50));
                                continue;
                            }
                        };
                        let _ = stream.set_read_timeout(Some(SOCKET_IO_TIMEOUT));
                        let mut buf = [0u8; 32];
                        let n = stream.read(&mut buf).unwrap_or(0);
                        if shutdown.load(Ordering::Acquire) {
                            break;
                        }
                        if (n == 0 || buf[..n].starts_with(b"open"))
                            && std::panic::catch_unwind(std::panic::AssertUnwindSafe(&on_activate))
                                .is_err()
                        {
                            tracing::error!("single-instance activation callback panicked");
                        }
                    }
                });
            match handle {
                Ok(worker) => self.worker = Some(worker),
                Err(err) => {
                    tracing::warn!(
                        error = %err,
                        "failed to spawn single-instance activation listener"
                    );
                }
            }
        }

        #[cfg(test)]
        pub(crate) fn socket_path(&self) -> &Path {
            &self.socket_path
        }
    }

    impl Drop for SingleInstanceGuard {
        fn drop(&mut self) {
            self.shutdown.store(true, Ordering::Release);
            let owns_path =
                self.bound_inode != 0 && socket_inode(&self.socket_path) == Some(self.bound_inode);

            // Only self-connect, join, and unlink when our bound socket inode is still in place;
            // if externally deleted/replaced, avoid waking another instance or hanging in `accept()`.
            if owns_path {
                let mut woke = false;
                if self.worker.is_some() {
                    if let Ok(mut stream) = UnixStream::connect(&self.socket_path) {
                        let _ = stream.set_write_timeout(Some(SOCKET_IO_TIMEOUT));
                        let _ = stream.write_all(WAKE_CMD);
                        woke = true;
                    }
                }
                if woke {
                    if let Some(worker) = self.worker.take() {
                        let _ = worker.join();
                    }
                }
                self.listener.take();
                let _ = fs::remove_file(&self.socket_path);
            } else {
                self.listener.take();
            }
        }
    }
}

#[cfg(target_os = "windows")]
mod imp {
    use std::path::Path;
    use std::thread::{self, JoinHandle};

    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{
        GetLastError, ERROR_ALREADY_EXISTS, HANDLE, WAIT_EVENT, WAIT_OBJECT_0,
    };
    use windows::Win32::System::Threading::{
        CreateEventW, CreateMutexW, SetEvent, WaitForMultipleObjects, INFINITE,
    };

    use super::{hash_config_dir, SingleInstanceOutcome};
    use crate::windows::{encode_wide_nul, OwnedHandle};
    use crate::PlatformError;

    #[derive(Clone, Copy)]
    struct SendHandle(HANDLE);

    impl SendHandle {
        fn raw(self) -> HANDLE {
            self.0
        }
    }

    #[allow(unsafe_code)]
    // SAFETY: Non-owning copy passed exclusively to the activation listener thread, which is
    // joined in `SingleInstanceGuard::drop` before the owning `OwnedHandle`s are closed.
    unsafe impl Send for SendHandle {}

    pub struct SingleInstanceGuard {
        worker: Option<JoinHandle<()>>,
        shutdown_event: OwnedHandle,
        activate_event: OwnedHandle,
        _mutex: OwnedHandle,
    }

    impl SingleInstanceGuard {
        pub fn acquire(config_dir: &Path) -> Result<SingleInstanceOutcome, PlatformError> {
            let _ = std::fs::create_dir_all(config_dir);
            let hash = hash_config_dir(config_dir);
            let activate_name = encode_wide_nul(format!(
                "Local\\PulseScribeSingleInstanceActivate_{hash:016x}"
            ));
            let mutex_name =
                encode_wide_nul(format!("Local\\PulseScribeSingleInstance_{hash:016x}"));

            // Create/open the named auto-reset activation event BEFORE acquiring the mutex so
            // whichever process wins the mutex already holds an open handle to the event.
            // Any second launch that observes `ERROR_ALREADY_EXISTS` can immediately signal the
            // event and exit without racing against startup initialization.
            #[allow(unsafe_code)]
            // SAFETY: `activate_name` is NUL-terminated for the duration of `CreateEventW`.
            let activate_event = OwnedHandle(
                unsafe { CreateEventW(None, false, false, PCWSTR(activate_name.as_ptr())) }
                    .map_err(|err| PlatformError::Io(std::io::Error::other(err.to_string())))?,
            );

            #[allow(unsafe_code)]
            // SAFETY: `mutex_name` is NUL-terminated for the duration of `CreateMutexW`.
            let mutex = OwnedHandle(
                unsafe { CreateMutexW(None, false, PCWSTR(mutex_name.as_ptr())) }
                    .map_err(|err| PlatformError::Io(std::io::Error::other(err.to_string())))?,
            );

            #[allow(unsafe_code)]
            // SAFETY: `GetLastError` immediately inspects the `CreateMutexW` status on this thread.
            let already_exists = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
            if already_exists {
                // Signal the existing instance; because `activate_event` is auto-reset and kept
                // open by the primary instance, this signal is latched even during early startup.
                #[allow(unsafe_code)]
                // SAFETY: `activate_event.0` is a valid event handle.
                unsafe {
                    let _ = SetEvent(activate_event.0);
                }
                return Ok(SingleInstanceOutcome::AlreadyRunning);
            }

            // Unnamed manual-reset event used to wake and join the activation listener cleanly.
            #[allow(unsafe_code)]
            // SAFETY: Passing `None` creates an unnamed manual-reset event with no pointer args.
            let shutdown_event = OwnedHandle(
                unsafe { CreateEventW(None, true, false, None) }
                    .map_err(|err| PlatformError::Io(std::io::Error::other(err.to_string())))?,
            );

            Ok(SingleInstanceOutcome::Acquired(Self {
                worker: None,
                shutdown_event,
                activate_event,
                _mutex: mutex,
            }))
        }

        /// Spawn a zero-polling listener thread invoking `on_activate` whenever a second launch
        /// signals the per-`config_dir` activation event (including signals latched during startup).
        pub fn start_activation_listener<F>(&mut self, on_activate: F)
        where
            F: Fn() + Send + 'static,
        {
            if self.worker.is_some() {
                return;
            }
            let shutdown_h = SendHandle(self.shutdown_event.0);
            let activate_h = SendHandle(self.activate_event.0);
            let handle = thread::Builder::new()
                .name("pulsescribe-instance".to_owned())
                .spawn(move || {
                    let handles = [shutdown_h.raw(), activate_h.raw()];
                    let activate_wait = WAIT_EVENT(WAIT_OBJECT_0.0 + 1);
                    loop {
                        #[allow(unsafe_code)]
                        // SAFETY: Both handles remain valid until `SingleInstanceGuard::drop`
                        // signals `shutdown_event` and joins this thread.
                        let wait = unsafe { WaitForMultipleObjects(&handles, false, INFINITE) };
                        if wait == WAIT_OBJECT_0 {
                            break;
                        }
                        if wait == activate_wait {
                            if std::panic::catch_unwind(std::panic::AssertUnwindSafe(&on_activate))
                                .is_err()
                            {
                                tracing::error!("single-instance activation callback panicked");
                            }
                            continue;
                        }
                        break;
                    }
                });
            match handle {
                Ok(worker) => self.worker = Some(worker),
                Err(err) => {
                    tracing::warn!(
                        error = %err,
                        "failed to spawn single-instance activation listener"
                    );
                }
            }
        }
    }

    impl Drop for SingleInstanceGuard {
        fn drop(&mut self) {
            #[allow(unsafe_code)]
            // SAFETY: `shutdown_event.0` is a valid event handle owned by `self`.
            unsafe {
                let _ = SetEvent(self.shutdown_event.0);
            }
            if let Some(worker) = self.worker.take() {
                let _ = worker.join();
            }
            // Fields drop after `drop()` in declaration order: `shutdown_event`, `activate_event`,
            // then `_mutex` last so no replacement can acquire the mutex while teardown runs.
        }
    }
}

pub use imp::SingleInstanceGuard;

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use std::fs;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::time::Duration;

    #[test]
    fn is_process_alive_reports_current_process_and_rejects_pid_zero() {
        assert!(is_process_alive(std::process::id()));
        assert!(!is_process_alive(0));
    }

    #[test]
    fn single_instance_blocks_duplicate_signals_existing_and_releases_on_drop() {
        let dir_a = tempfile::tempdir().unwrap();
        let dir_b = tempfile::tempdir().unwrap();

        let mut guard_a = match SingleInstanceGuard::acquire(dir_a.path()).unwrap() {
            SingleInstanceOutcome::Acquired(g) => g,
            SingleInstanceOutcome::AlreadyRunning => panic!("first acquire should succeed"),
        };

        let activations = Arc::new(AtomicUsize::new(0));
        let activations_clone = Arc::clone(&activations);
        guard_a.start_activation_listener(move || {
            activations_clone.fetch_add(1, Ordering::SeqCst);
        });

        // Distinct config dir must acquire independently.
        let guard_b = match SingleInstanceGuard::acquire(dir_b.path()).unwrap() {
            SingleInstanceOutcome::Acquired(g) => g,
            SingleInstanceOutcome::AlreadyRunning => panic!("distinct config dir should acquire"),
        };

        // Second launch against `dir_a` must detect the running instance.
        assert!(matches!(
            SingleInstanceGuard::acquire(dir_a.path()).unwrap(),
            SingleInstanceOutcome::AlreadyRunning
        ));

        for _ in 0..40 {
            if activations.load(Ordering::SeqCst) > 0 {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(activations.load(Ordering::SeqCst), 1);

        drop(guard_a);
        drop(guard_b);

        // After clean drop, `dir_a` can be acquired again.
        let reacquired = SingleInstanceGuard::acquire(dir_a.path()).unwrap();
        assert!(matches!(reacquired, SingleInstanceOutcome::Acquired(_)));
        drop(reacquired);
    }

    #[test]
    fn early_activation_before_listener_start_is_preserved() {
        let dir = tempfile::tempdir().unwrap();
        let mut guard = match SingleInstanceGuard::acquire(dir.path()).unwrap() {
            SingleInstanceOutcome::Acquired(g) => g,
            SingleInstanceOutcome::AlreadyRunning => panic!("first acquire should succeed"),
        };

        // Signal from a second launch BEFORE the listener thread starts.
        assert!(matches!(
            SingleInstanceGuard::acquire(dir.path()).unwrap(),
            SingleInstanceOutcome::AlreadyRunning
        ));

        let activations = Arc::new(AtomicUsize::new(0));
        let activations_clone = Arc::clone(&activations);
        guard.start_activation_listener(move || {
            activations_clone.fetch_add(1, Ordering::SeqCst);
        });

        for _ in 0..40 {
            if activations.load(Ordering::SeqCst) > 0 {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(activations.load(Ordering::SeqCst), 1);

        drop(guard);
    }

    #[cfg(unix)]
    #[test]
    fn long_config_dir_fallback_uses_private_0700_dir_and_0600_socket() {
        use std::os::unix::fs::PermissionsExt;

        let mode_of =
            |path: &std::path::Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;

        let base = tempfile::tempdir().unwrap();
        let long_dir = base
            .path()
            .join("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa")
            .join("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb")
            .join("cfg");

        let guard = match SingleInstanceGuard::acquire(&long_dir).unwrap() {
            SingleInstanceOutcome::Acquired(g) => g,
            SingleInstanceOutcome::AlreadyRunning => panic!("first acquire should succeed"),
        };

        let socket_path = guard.socket_path().to_path_buf();
        let fallback_dir = socket_path.parent().unwrap().to_path_buf();
        assert_ne!(fallback_dir, long_dir);
        assert_eq!(mode_of(&long_dir), 0o700);
        assert_eq!(mode_of(&fallback_dir), 0o700);
        assert_eq!(mode_of(&socket_path), 0o600);

        assert!(matches!(
            SingleInstanceGuard::acquire(&long_dir).unwrap(),
            SingleInstanceOutcome::AlreadyRunning
        ));

        drop(guard);
        assert!(!socket_path.exists());
        let _ = fs::remove_dir_all(&fallback_dir);
    }

    #[cfg(unix)]
    #[test]
    fn long_config_dir_fallback_rejects_symlink_without_modifying_target() {
        use std::os::unix::fs::{symlink, PermissionsExt};

        let mode_of =
            |path: &std::path::Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;

        let base = tempfile::tempdir().unwrap();
        let long_dir = base
            .path()
            .join("cccccccccccccccccccccccccccccccccccccccc")
            .join("dddddddddddddddddddddddddddddddddddddddd")
            .join("cfg");
        fs::create_dir_all(&long_dir).unwrap();

        let victim_dir = base.path().join("victim");
        fs::create_dir_all(&victim_dir).unwrap();
        fs::set_permissions(&victim_dir, fs::Permissions::from_mode(0o755)).unwrap();

        let fallback_socket = imp::resolve_socket_path(&long_dir);
        let fallback_dir = fallback_socket.parent().unwrap().to_path_buf();
        assert_ne!(fallback_dir, long_dir);
        let _ = fs::remove_dir_all(&fallback_dir);
        let _ = fs::remove_file(&fallback_dir);
        symlink(&victim_dir, &fallback_dir).unwrap();

        let err = SingleInstanceGuard::acquire(&long_dir)
            .err()
            .expect("symlinked fallback dir must be rejected");
        assert!(
            matches!(
                err,
                crate::PlatformError::Io(ref io_err) if io_err.kind() == std::io::ErrorKind::InvalidInput
            ),
            "expected InvalidInput for symlinked fallback dir, got: {err:?}"
        );
        assert_eq!(mode_of(&victim_dir), 0o755);
        assert!(!victim_dir.join("s.sock").exists());

        let _ = fs::remove_file(&fallback_dir);
    }
}
