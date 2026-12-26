//! Verified update preparation, detached macOS/Windows installation helpers,
//! and the single-flight [`UpdateController`] background state machine.

use std::fs;
#[cfg(any(target_os = "macos", test))]
use std::fs::OpenOptions;
#[cfg(any(target_os = "windows", test))]
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
#[cfg(target_os = "macos")]
use std::time::Instant;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use pulsescribe_core::lock_unpoisoned;
use tokio::sync::Notify;

use crate::updates::{
    download_verified_asset, fetch_latest_offer, is_newer_version, UpdateErrorContext, UpdateOffer,
    UpdatePhase, UpdateStateSnapshot, UpdaterHttpClient, IS_FULL_VARIANT,
};

#[cfg(any(target_os = "macos", test))]
const BUNDLE_IDENTIFIER: &str = "com.kliebhan.pulsescribe";

/// Pinned leaf signing certificate SHA-1 (must match `MACOS_SIGNING_CERT_SHA1` in
/// `.github/workflows/rust-installers.yml`).
#[cfg(any(target_os = "macos", test))]
const MACOS_SIGNING_CERT_SHA1: &str = "7241EB994E2F876853BEEE24D56EF802F9AE2AB0";

#[cfg(any(target_os = "macos", test))]
fn macos_codesign_requirement() -> String {
    format!(
        "=identifier \"{BUNDLE_IDENTIFIER}\" and certificate leaf = H\"{}\"",
        MACOS_SIGNING_CERT_SHA1.to_ascii_lowercase()
    )
}

const ORPHAN_STAGING_MAX_AGE: Duration = Duration::from_secs(15 * 60);
const ORPHAN_ERROR_LOG_MAX_AGE: Duration = Duration::from_secs(24 * 60 * 60);

/// Detached POSIX shell helper waiting for the running PulseScribe PID to exit,
/// atomically swapping the verified `.app` bundle with automatic rollback on failure,
/// and relaunching the updated app.
#[cfg(target_os = "macos")]
pub const MAC_SWAP_SCRIPT: &str = r#"trap '' HUP
pid="$1"; new="$2"; target="$3"; work="$4"; opener="$5"
i=0
while kill -0 "$pid" 2>/dev/null; do
    i=$((i + 1))
    [ "$i" -gt 600 ] && exit 1
    /bin/sleep 0.1
done
backup="$work/previous.app"
failed() {
    printf '%s\n' "$1" > "$work/error.txt"
    "$opener" "$target"
    "$opener" "$work/error.txt"
    exit 1
}
/bin/mv "$target" "$backup" || failed "PulseScribe could not move the installed app. The update remains in $work."
if ! /bin/mv "$new" "$target"; then
    /bin/mv "$backup" "$target" || failed "PulseScribe could not restore the app. The previous app remains in $backup."
    failed "PulseScribe could not install the update. The previous app was restored."
fi
/bin/rm -rf "$backup"
"$opener" "$target"
/bin/rm -rf "$work"
"#;

/// Detached PowerShell helper waiting for the running PulseScribe PID to exit,
/// invoking the verified Tauri v2 NSIS installer with `/S /UPDATE /D=<dir>`,
/// and relaunching `pulsescribe-desktop.exe` even if waiting times out or the installer fails.
#[cfg(any(target_os = "windows", test))]
pub const WINDOWS_INSTALL_SCRIPT: &str = r#"param([int]$AppPid, [string]$Installer, [string]$Target)
$ErrorActionPreference = "Stop"
$directory = Split-Path -Parent $Target
$workDir = Split-Path -Parent $Installer
$succeeded = $false
try {
    $deadline = (Get-Date).AddSeconds(60)
    while ($true) {
        $running = Get-Process -Id $AppPid -ErrorAction SilentlyContinue
        if (-not $running) {
            break
        }
        if ((Get-Date) -ge $deadline) {
            throw "Timed out waiting for PulseScribe (PID $AppPid) to exit."
        }
        Start-Sleep -Milliseconds 100
    }
    $process = Start-Process -FilePath $Installer -ArgumentList "/S /UPDATE /D=$directory" -Wait -PassThru
    if ($process.ExitCode -ne 0) {
        throw "Installer failed with exit code $($process.ExitCode)"
    }
    $succeeded = $true
} catch {
    $errorFile = Join-Path $workDir "error.txt"
    $_ | Out-String | Set-Content -Path $errorFile -Encoding utf8
    Start-Process -FilePath $errorFile -ErrorAction SilentlyContinue
} finally {
    Start-Process -FilePath $Target
}
if ($succeeded) {
    Remove-Item -LiteralPath $workDir -Recurse -Force -ErrorAction SilentlyContinue
}
"#;

/// Verified update artifact staged on disk and ready to launch.
#[derive(Debug, Clone)]
pub struct PreparedUpdate {
    pub package: PathBuf,
    pub target: PathBuf,
    pub work: PathBuf,
    pub automatic: bool,
}

impl PreparedUpdate {
    pub fn hint_key(&self) -> &'static str {
        if self.automatic {
            "automatic"
        } else {
            "manual_dmg"
        }
    }
}

fn unix_time_ms() -> Option<u64> {
    let elapsed = SystemTime::now().duration_since(UNIX_EPOCH).ok()?;
    u64::try_from(elapsed.as_millis()).ok()
}

fn unique_suffix() -> String {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    format!("{}-{nanos}-{seq}", std::process::id())
}

fn create_unique_dir(parent: &Path, prefix: &str) -> Result<PathBuf, String> {
    let dir = parent.join(format!("{prefix}{}", unique_suffix()));
    fs::create_dir(&dir).map_err(|err| {
        format!(
            "Could not create staging directory {}: {err}",
            dir.display()
        )
    })?;
    Ok(dir)
}

/// Download directory that is deleted on drop unless the staged update still needs it.
struct DownloadDir {
    path: PathBuf,
    keep: bool,
}

impl DownloadDir {
    fn create() -> Result<Self, String> {
        let path = create_unique_dir(&std::env::temp_dir(), "pulsescribe-update-")?;
        Ok(Self { path, keep: false })
    }
}

impl Drop for DownloadDir {
    fn drop(&mut self) {
        if !self.keep {
            let _ = fs::remove_dir_all(&self.path);
        }
    }
}

/// Detect the installed application target that an in-app update is allowed to replace.
///
/// Returns `None` for source/dev runs (`cargo run`, `cargo test`) so development builds never
/// overwrite an installed application or trigger unsolicited background downloads.
pub fn detect_installed_target() -> Option<PathBuf> {
    detect_installed_target_from_exe(&running_executable()?)
}

/// Path of the running executable, with symlinks resolved except on Windows: `canonicalize` adds a
/// `\\?\` prefix there, which the installer would write into the autostart and uninstall entries.
fn running_executable() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    if cfg!(target_os = "windows") {
        Some(exe)
    } else {
        exe.canonicalize().ok()
    }
}

pub fn detect_installed_target_from_exe(executable: &Path) -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        let macos_dir = executable.parent()?;
        if macos_dir.file_name()?.to_str()? != "MacOS" {
            return None;
        }
        let contents_dir = macos_dir.parent()?;
        if contents_dir.file_name()?.to_str()? != "Contents" {
            return None;
        }
        let bundle = contents_dir.parent()?;
        if bundle.file_name()?.to_str()? == "PulseScribe.app"
            && contents_dir.join("Info.plist").is_file()
        {
            return Some(bundle.to_path_buf());
        }
        None
    }

    #[cfg(target_os = "windows")]
    {
        let file_name = executable.file_name()?.to_str()?;
        if !file_name.eq_ignore_ascii_case("pulsescribe-desktop.exe") {
            return None;
        }
        let dir = executable.parent()?;
        if dir.join("uninstall.exe").is_file() {
            return Some(executable.to_path_buf());
        }
        None
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = executable;
        None
    }
}

/// Return `true` when `bundle` is an installed macOS `.app` bundle that can be replaced in place.
#[cfg(any(target_os = "macos", test))]
pub fn can_replace_mac(bundle: &Path) -> bool {
    let path_str = bundle.to_string_lossy();
    if path_str.starts_with("/Volumes/") || path_str.contains("/AppTranslocation/") {
        return false;
    }
    let Some(parent) = bundle.parent() else {
        return false;
    };
    let Ok(meta) = fs::metadata(bundle) else {
        return false;
    };
    if meta.permissions().readonly() {
        return false;
    }
    // Probe real filesystem/ACL writability on the parent directory without mutating the signed bundle.
    let probe = parent.join(format!(".pulsescribe-write-check-{}", unique_suffix()));
    match OpenOptions::new().write(true).create_new(true).open(&probe) {
        Ok(_) => {
            let _ = fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

/// Run a child process with timeout and cooperative cancellation (terminating only the known child PID).
/// Drains stdout/stderr concurrently on background threads so large output can never deadlock a pipe.
#[cfg(target_os = "macos")]
fn run_child_checked(
    program: &str,
    args: &[&str],
    timeout: Duration,
    cancelled: Option<&AtomicBool>,
) -> Result<String, String> {
    use std::io::Read as _;

    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|err| format!("Failed to start {program}: {err}"))?;

    let stdout_handle = child.stdout.take().map(|mut pipe| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = pipe.read_to_end(&mut buf);
            buf
        })
    });
    let stderr_handle = child.stderr.take().map(|mut pipe| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = pipe.read_to_end(&mut buf);
            buf
        })
    });

    let deadline = Instant::now() + timeout;
    let status = loop {
        if cancelled.is_some_and(|c| c.load(Ordering::Acquire)) {
            let _ = child.kill();
            let _ = child.wait();
            return Err("Update preparation cancelled.".to_owned());
        }
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(format!("{program} timed out after {}s.", timeout.as_secs()));
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            Err(err) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("Error waiting for {program}: {err}"));
            }
        }
    };

    let stdout_bytes = stdout_handle
        .and_then(|h| h.join().ok())
        .unwrap_or_default();
    let stderr_bytes = stderr_handle
        .and_then(|h| h.join().ok())
        .unwrap_or_default();
    if status.success() {
        return Ok(String::from_utf8_lossy(&stdout_bytes).trim().to_owned());
    }
    let stderr = String::from_utf8_lossy(&stderr_bytes).trim().to_owned();
    Err(format!("{program} exited with {status}: {stderr}"))
}

#[cfg(target_os = "macos")]
struct DmgMountGuard {
    mount_point: PathBuf,
    detached: bool,
}

#[cfg(target_os = "macos")]
impl DmgMountGuard {
    fn detach_now(&mut self) -> Result<(), String> {
        if self.detached {
            return Ok(());
        }
        self.detached = true;
        let mount_str = self.mount_point.to_string_lossy().into_owned();
        let mut last_err = String::new();
        for attempt in 0..3 {
            match run_child_checked(
                "/usr/bin/hdiutil",
                &["detach", &mount_str],
                Duration::from_secs(30),
                None,
            ) {
                Ok(_) => return Ok(()),
                Err(err) => {
                    last_err = err;
                    if attempt < 2 {
                        std::thread::sleep(Duration::from_secs(1));
                    }
                }
            }
        }
        Err(last_err)
    }
}

#[cfg(target_os = "macos")]
impl Drop for DmgMountGuard {
    fn drop(&mut self) {
        let _ = self.detach_now();
    }
}

/// Validate and stage a verified update package for macOS or Windows.
pub fn prepare_update(
    offer: &UpdateOffer,
    package: &Path,
    target: &Path,
    cancelled: &AtomicBool,
) -> Result<PreparedUpdate, String> {
    let work = package
        .parent()
        .ok_or_else(|| "Update package has no parent directory.".to_owned())?
        .to_path_buf();

    #[cfg(target_os = "macos")]
    {
        if !can_replace_mac(target) {
            return Ok(PreparedUpdate {
                package: package.to_path_buf(),
                target: target.to_path_buf(),
                work,
                automatic: false,
            });
        }
        let target_parent = target
            .parent()
            .ok_or_else(|| "Installed app has no parent directory.".to_owned())?;
        let mount = work.join("mount");
        fs::create_dir(&mount).map_err(|err| format!("Could not create DMG mount point: {err}"))?;
        let staged = create_unique_dir(target_parent, ".PulseScribe-update-")?;

        let prep = (|| -> Result<(), String> {
            let mount_str = mount.to_string_lossy().into_owned();
            let pkg_str = package.to_string_lossy().into_owned();
            // Arm the detach guard BEFORE invoking `hdiutil attach` so cancellation or timeout
            // after macOS mounts the volume still detaches cleanly on drop.
            let mut guard = DmgMountGuard {
                mount_point: mount.clone(),
                detached: false,
            };
            run_child_checked(
                "/usr/bin/hdiutil",
                &[
                    "attach",
                    "-readonly",
                    "-nobrowse",
                    "-mountpoint",
                    &mount_str,
                    &pkg_str,
                ],
                Duration::from_secs(120),
                Some(cancelled),
            )?;

            let mounted_app = mount.join("PulseScribe.app");
            let plist = mounted_app.join("Contents/Info.plist");
            let bin = mounted_app.join("Contents/MacOS/pulsescribe-desktop");
            if !mounted_app.is_dir() || !bin.is_file() || !plist.is_file() {
                return Err("The update image does not contain PulseScribe.app.".to_owned());
            }

            let plist_str = plist.to_string_lossy().into_owned();
            let bundle_id = run_child_checked(
                "/usr/bin/plutil",
                &[
                    "-extract",
                    "CFBundleIdentifier",
                    "raw",
                    "-o",
                    "-",
                    &plist_str,
                ],
                Duration::from_secs(15),
                Some(cancelled),
            )?;
            let bundle_ver = run_child_checked(
                "/usr/bin/plutil",
                &[
                    "-extract",
                    "CFBundleShortVersionString",
                    "raw",
                    "-o",
                    "-",
                    &plist_str,
                ],
                Duration::from_secs(15),
                Some(cancelled),
            )?;
            if bundle_id != BUNDLE_IDENTIFIER || bundle_ver != offer.version {
                return Err(format!(
                    "The update contains an unexpected app or version ({bundle_id} {bundle_ver})."
                ));
            }

            let mounted_str = mounted_app.to_string_lossy().into_owned();
            let requirement = macos_codesign_requirement();
            run_child_checked(
                "/usr/bin/codesign",
                &[
                    "--verify",
                    "--deep",
                    "--strict",
                    "-R",
                    &requirement,
                    &mounted_str,
                ],
                Duration::from_secs(60),
                Some(cancelled),
            )?;

            let staged_app = staged.join("PulseScribe.app");
            let staged_app_str = staged_app.to_string_lossy().into_owned();
            run_child_checked(
                "/usr/bin/ditto",
                &[&mounted_str, &staged_app_str],
                Duration::from_secs(300),
                Some(cancelled),
            )?;

            guard.detach_now()?;
            if cancelled.load(Ordering::Acquire) {
                return Err("Update preparation cancelled.".to_owned());
            }
            Ok(())
        })();

        if let Err(err) = prep {
            let _ = fs::remove_dir_all(&staged);
            return Err(err);
        }

        Ok(PreparedUpdate {
            package: staged.join("PulseScribe.app"),
            target: target.to_path_buf(),
            work: staged,
            automatic: true,
        })
    }

    #[cfg(target_os = "windows")]
    {
        let _ = (offer, cancelled);
        verify_windows_pe_installer(package)?;
        Ok(PreparedUpdate {
            package: package.to_path_buf(),
            target: target.to_path_buf(),
            work,
            automatic: true,
        })
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = (offer, package, target, work, cancelled);
        Err("In-app updates are not supported on this platform.".to_owned())
    }
}

/// Basic PE header sanity check for verified Windows NSIS setup executables.
#[cfg(any(target_os = "windows", test))]
pub fn verify_windows_pe_installer(path: &Path) -> Result<(), String> {
    let meta =
        fs::metadata(path).map_err(|err| format!("Could not inspect Windows installer: {err}"))?;
    if meta.len() < 100_000 {
        return Err("Windows installer file is unexpectedly small.".to_owned());
    }
    let mut file =
        fs::File::open(path).map_err(|err| format!("Could not open Windows installer: {err}"))?;
    let mut magic = [0u8; 2];
    file.read_exact(&mut magic)
        .map_err(|err| format!("Could not read Windows installer header: {err}"))?;
    if magic != [0x4D, 0x5A] {
        return Err("Downloaded Windows installer is not a valid PE executable.".to_owned());
    }
    Ok(())
}

/// Spawn the detached platform helper to install `prepared` after this process exits.
pub fn launch_prepared_update(prepared: &PreparedUpdate) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        if !prepared.automatic {
            let home = std::env::var_os("HOME")
                .map(PathBuf::from)
                .ok_or_else(|| "Could not determine user home directory.".to_owned())?;
            let downloads = home.join("Downloads");
            fs::create_dir_all(&downloads)
                .map_err(|err| format!("Could not access Downloads folder: {err}"))?;
            let base_name = prepared
                .package
                .file_name()
                .ok_or_else(|| "Invalid update package filename.".to_owned())?;
            let mut dest = downloads.join(base_name);
            if dest.exists() {
                let stem = prepared
                    .package
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("PulseScribe-Update");
                dest = downloads.join(format!("{stem}-{}.dmg", unique_suffix()));
            }
            // Rename when same volume, otherwise copy + unlink so moving across filesystems works.
            if fs::rename(&prepared.package, &dest).is_err() {
                fs::copy(&prepared.package, &dest)
                    .map_err(|err| format!("Could not copy installer to Downloads: {err}"))?;
                let _ = fs::remove_file(&prepared.package);
            }
            Command::new("/usr/bin/open")
                .arg(&dest)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .map_err(|err| {
                    format!(
                        "Could not open verified installer ({err}). Open it manually at {}.",
                        dest.display()
                    )
                })?;
            return Ok(());
        }

        use std::os::unix::process::CommandExt;

        // Place the swap helper into its own process group so macOS `launchd` does not terminate
        // it with the exiting LaunchAgent job before it can replace and relaunch the app.
        Command::new("/bin/sh")
            .arg("-c")
            .arg(MAC_SWAP_SCRIPT)
            .arg("pulsescribe-update")
            .arg(std::process::id().to_string())
            .arg(&prepared.package)
            .arg(&prepared.target)
            .arg(&prepared.work)
            .arg("/usr/bin/open")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0)
            .spawn()
            .map_err(|err| format!("Could not launch macOS update helper: {err}"))?;
        Ok(())
    }

    #[cfg(target_os = "windows")]
    {
        spawn_windows_helper(prepared, std::process::id()).map(drop)
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = prepared;
        Err("In-app updates are not supported on this platform.".to_owned())
    }
}

/// Start [`WINDOWS_INSTALL_SCRIPT`], which installs `prepared` once the process `app_pid` has ended.
///
/// The helper outlives the app without further flags. `DETACHED_PROCESS` must not be added: without a
/// console, `powershell.exe` exits with code 0 and never runs the script.
#[cfg(target_os = "windows")]
fn spawn_windows_helper(
    prepared: &PreparedUpdate,
    app_pid: u32,
) -> Result<std::process::Child, String> {
    use std::os::windows::process::CommandExt;

    let target_dir = prepared
        .target
        .parent()
        .ok_or_else(|| "Installed executable has no parent directory.".to_owned())?;
    let target_dir_str = target_dir.to_string_lossy();
    if target_dir_str.contains('"')
        || target_dir_str.contains('\n')
        || target_dir_str.contains('\r')
    {
        return Err("Installation path contains unsupported characters.".to_owned());
    }

    let script_path = prepared.work.join("install.ps1");
    fs::write(&script_path, WINDOWS_INSTALL_SCRIPT)
        .map_err(|err| format!("Could not write Windows update helper script: {err}"))?;

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-WindowStyle",
            "Hidden",
            "-File",
        ])
        .arg(&script_path)
        .args(["-AppPid", &app_pid.to_string(), "-Installer"])
        .arg(&prepared.package)
        .arg("-Target")
        .arg(&prepared.target)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map_err(|err| format!("Could not launch Windows update helper: {err}"))
}

struct UpdateInner {
    snapshot: UpdateStateSnapshot,
    offer: Option<UpdateOffer>,
    prepared: Option<PreparedUpdate>,
    in_flight: bool,
    installing: bool,
}

type StateListener = Arc<dyn Fn(UpdateStateSnapshot) + Send + Sync>;

/// Thread-safe, single-flight update coordinator shared across tray, background timer, and IPC.
pub struct UpdateController {
    target: Option<PathBuf>,
    client: Result<UpdaterHttpClient, String>,
    inner: Mutex<UpdateInner>,
    stopped: Arc<AtomicBool>,
    check_failed: AtomicBool,
    idle_notify: Notify,
}

impl UpdateController {
    /// Construct an update controller for the current binary (`detect_installed_target()`).
    pub fn new(current_version: impl Into<String>) -> Self {
        Self::with_target(current_version, detect_installed_target())
    }

    /// Construct an update controller with an explicit target (used by tests).
    pub fn with_target(current_version: impl Into<String>, target: Option<PathBuf>) -> Self {
        let can_install = target.is_some();
        let client = UpdaterHttpClient::new();
        Self {
            target,
            client,
            inner: Mutex::new(UpdateInner {
                snapshot: UpdateStateSnapshot::idle(current_version, can_install),
                offer: None,
                prepared: None,
                in_flight: false,
                installing: false,
            }),
            stopped: Arc::new(AtomicBool::new(false)),
            check_failed: AtomicBool::new(false),
            idle_notify: Notify::new(),
        }
    }

    pub fn has_installed_target(&self) -> bool {
        self.target.is_some()
    }

    /// Wait cooperatively until no update check, download, or staging preparation is in flight.
    pub async fn wait_until_idle(&self) {
        loop {
            let notified = self.idle_notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if !lock_unpoisoned(&self.inner).in_flight {
                return;
            }
            notified.await;
        }
    }

    /// Remove stale updater staging directories left behind by crashed or interrupted updates.
    pub fn sweep_orphaned_staging_dirs(&self) -> usize {
        let current_pid = std::process::id();
        sweep_orphaned_update_dirs(
            self.target.as_deref(),
            &std::env::temp_dir(),
            SystemTime::now(),
            &|pid| pid == current_pid || pulsescribe_platform::is_process_alive(pid),
        )
    }

    pub fn snapshot(&self) -> UpdateStateSnapshot {
        lock_unpoisoned(&self.inner).snapshot.clone()
    }

    fn emit_change(
        &self,
        on_change: &StateListener,
        mutate: impl FnOnce(&mut UpdateStateSnapshot),
    ) {
        if self.stopped.load(Ordering::Acquire) {
            return;
        }
        let snapshot = {
            let mut guard = lock_unpoisoned(&self.inner);
            mutate(&mut guard.snapshot);
            guard.snapshot.clone()
        };
        on_change(snapshot);
    }

    fn discard_prepared_locked(guard: &mut UpdateInner) {
        if let Some(prepared) = guard.prepared.take() {
            let _ = fs::remove_dir_all(prepared.work);
        }
    }

    /// Whether the last check or its download failed. The state does not show it while another update
    /// is ready to install.
    pub fn last_check_failed(&self) -> bool {
        self.check_failed.load(Ordering::Acquire)
    }

    fn fail(&self, on_change: &StateListener, context: UpdateErrorContext, err: String) {
        self.check_failed.store(true, Ordering::Release);
        self.emit_change(on_change, |s| {
            s.status = UpdatePhase::Error;
            s.percent = 0;
            s.error = Some(err);
            s.error_context = Some(context);
        });
    }

    /// Check GitHub Releases for a newer version; when automatic replacement is supported for the
    /// installed app, immediately streams, verifies, and stages the update in the background.
    ///
    /// An update that is ready stays installable. A newer one takes its place once it is staged too.
    pub async fn run_check(&self, manual: bool, on_change: StateListener) -> UpdateStateSnapshot {
        let ready_version = {
            let mut guard = lock_unpoisoned(&self.inner);
            if self.stopped.load(Ordering::Acquire)
                || guard.in_flight
                || matches!(
                    guard.snapshot.status,
                    UpdatePhase::Downloading | UpdatePhase::Preparing
                )
            {
                return guard.snapshot.clone();
            }
            guard.in_flight = true;
            match guard.snapshot.status {
                UpdatePhase::Ready => guard.snapshot.latest_version.clone(),
                _ => None,
            }
        };
        let _flight = InFlightGuard { controller: self };
        self.check_failed.store(false, Ordering::Release);

        if ready_version.is_none() {
            self.emit_change(&on_change, |s| {
                s.status = UpdatePhase::Checking;
                s.manual = manual;
                s.error = None;
                s.error_context = None;
            });
        }
        let found = self.find_offer().await;
        if found.is_ok() {
            self.emit_change(&on_change, |s| s.checked_at_ms = unix_time_ms());
        }

        match (ready_version, found) {
            (Some(ready), found) => self.replace_ready(&ready, found, &on_change).await,
            (None, Err(err)) => self.fail(&on_change, UpdateErrorContext::Check, err),
            (None, Ok(None)) => self.emit_change(&on_change, |s| {
                s.status = UpdatePhase::Idle;
                s.latest_version = Some(s.current_version.clone());
                s.release_url = None;
                s.release_notes = None;
                s.asset_name = None;
                s.percent = 0;
                s.hint = None;
                s.error = None;
                s.error_context = None;
            }),
            (None, Ok(Some(offer))) => {
                let auto_download = self.can_download_automatically(&offer);
                lock_unpoisoned(&self.inner).offer = Some(offer.clone());
                self.emit_change(&on_change, |s| {
                    s.status = UpdatePhase::Available;
                    show_offer(s, &offer);
                    s.percent = 0;
                    s.automatic = auto_download;
                    s.hint = None;
                });
                if auto_download {
                    self.download_offer(offer, &on_change).await;
                }
            }
        }
        self.snapshot()
    }

    async fn find_offer(&self) -> Result<Option<UpdateOffer>, String> {
        let client = self.client.as_ref().map_err(Clone::clone)?;
        let current_version = self.snapshot().current_version;
        fetch_latest_offer(
            client,
            &current_version,
            std::env::consts::OS,
            std::env::consts::ARCH,
            IS_FULL_VARIANT,
        )
        .await
    }

    fn can_download_automatically(&self, offer: &UpdateOffer) -> bool {
        self.target.as_deref().is_some_and(|target| {
            #[cfg(target_os = "macos")]
            {
                can_replace_mac(target) && offer.asset_url.is_some()
            }
            #[cfg(target_os = "windows")]
            {
                let _ = target;
                offer.asset_url.is_some()
            }
            #[cfg(not(any(target_os = "macos", target_os = "windows")))]
            {
                let _ = (target, offer);
                false
            }
        })
    }

    /// Stage a newer release while the ready one stays installable. Failures leave it untouched.
    async fn replace_ready(
        &self,
        ready_version: &str,
        found: Result<Option<UpdateOffer>, String>,
        on_change: &StateListener,
    ) {
        let staged = match found {
            Ok(Some(offer)) if is_newer_version(ready_version, &offer.version) => self
                .stage_offer(&offer, |_, _| {})
                .await
                .map(|p| (offer, p)),
            Ok(_) => return,
            Err(err) => Err((UpdateErrorContext::Check, err)),
        };
        match staged {
            Ok((offer, prepared)) => self.adopt(offer, prepared, on_change),
            Err(_) => self.check_failed.store(true, Ordering::Release),
        }
    }

    /// Manually trigger download & preparation for an already-discovered offer (e.g. non-writable macOS
    /// location or retry after a download failure).
    pub async fn run_download(&self, on_change: StateListener) -> UpdateStateSnapshot {
        let offer = {
            let mut guard = lock_unpoisoned(&self.inner);
            if self.stopped.load(Ordering::Acquire) || guard.in_flight {
                return guard.snapshot.clone();
            }
            let Some(offer) = guard.offer.clone() else {
                return guard.snapshot.clone();
            };
            if self.target.is_none() || offer.asset_url.is_none() {
                return guard.snapshot.clone();
            }
            guard.in_flight = true;
            guard.snapshot.manual = true;
            offer
        };
        let _flight = InFlightGuard { controller: self };

        self.download_offer(offer, &on_change).await;
        self.snapshot()
    }

    fn finish_in_flight(&self) {
        {
            let mut guard = lock_unpoisoned(&self.inner);
            guard.in_flight = false;
            if self.stopped.load(Ordering::Acquire) && !guard.installing {
                Self::discard_prepared_locked(&mut guard);
            }
        }
        self.idle_notify.notify_waiters();
    }

    /// Stage `offer` and show every step.
    async fn download_offer(&self, offer: UpdateOffer, on_change: &StateListener) {
        let show_step = |phase, percent| {
            self.emit_change(on_change, |s| {
                s.status = phase;
                s.percent = percent;
                s.error = None;
                s.error_context = None;
            });
        };
        match self.stage_offer(&offer, show_step).await {
            Ok(prepared) => self.adopt(offer, prepared, on_change),
            Err((context, err)) => self.fail(on_change, context, err),
        }
    }

    /// Download, verify, and stage `offer` without changing the visible state.
    async fn stage_offer(
        &self,
        offer: &UpdateOffer,
        on_step: impl Fn(UpdatePhase, u8) + Send + Sync,
    ) -> Result<PreparedUpdate, (UpdateErrorContext, String)> {
        let download_error = |err: String| (UpdateErrorContext::Download, err);
        let client = self
            .client
            .as_ref()
            .map_err(|e| download_error(e.clone()))?;
        let (Some(target), Some(asset_name)) = (self.target.clone(), &offer.asset_name) else {
            return Err(download_error(
                "This update cannot be installed in the app.".to_owned(),
            ));
        };

        let mut dir = DownloadDir::create().map_err(download_error)?;
        let package = dir.path.join(asset_name);
        on_step(UpdatePhase::Downloading, 0);
        download_verified_asset(client, offer, &package, &self.stopped, |percent| {
            on_step(UpdatePhase::Downloading, percent);
        })
        .await
        .map_err(download_error)?;

        on_step(UpdatePhase::Preparing, 99);
        let offer = offer.clone();
        let stopped = Arc::clone(&self.stopped);
        let prepared = tokio::task::spawn_blocking(move || {
            prepare_update(&offer, &package, &target, &stopped)
        })
        .await
        .map_err(|err| format!("Update preparation task failed: {err}"))
        .and_then(|res| res)
        .map_err(|err| (UpdateErrorContext::Install, err))?;
        // Automatic macOS updates are staged next to the installed app. Others stay in the download.
        dir.keep = prepared.work == dir.path;
        Ok(prepared)
    }

    /// Make a staged update the one to install, in place of an older one.
    fn adopt(&self, offer: UpdateOffer, prepared: PreparedUpdate, on_change: &StateListener) {
        let automatic = prepared.automatic;
        let hint = prepared.hint_key().to_owned();
        {
            let mut guard = lock_unpoisoned(&self.inner);
            // While the helper installs the older one, it still needs its files.
            if guard.installing || self.stopped.load(Ordering::Acquire) {
                let _ = fs::remove_dir_all(prepared.work);
                return;
            }
            Self::discard_prepared_locked(&mut guard);
            guard.prepared = Some(prepared);
            guard.offer = Some(offer.clone());
        }
        self.emit_change(on_change, |s| {
            s.status = UpdatePhase::Ready;
            show_offer(s, &offer);
            s.percent = 100;
            s.automatic = automatic;
            s.hint = Some(hint);
        });
    }

    /// Launch the verified prepared update helper, returning `Ok(true)` if the caller should now
    /// cleanly exit the running app so the helper can complete an automatic in-place upgrade, or
    /// `Ok(false)` when a manual installer was opened in Finder/Downloads.
    pub fn begin_install(&self, is_daemon_busy: bool) -> Result<bool, String> {
        if is_daemon_busy {
            return Err(
                "Finish or cancel the active dictation before installing the update.".to_owned(),
            );
        }
        let prepared = {
            let mut guard = lock_unpoisoned(&self.inner);
            if guard.installing {
                return Err("Update installation is already starting.".to_owned());
            }
            if self.stopped.load(Ordering::Acquire) || guard.snapshot.status != UpdatePhase::Ready {
                return Err("No verified update is ready to install.".to_owned());
            }
            let Some(prepared) = guard.prepared.clone() else {
                return Err("No verified update is ready to install.".to_owned());
            };
            guard.installing = true;
            prepared
        };

        if let Err(err) = launch_prepared_update(&prepared) {
            let mut guard = lock_unpoisoned(&self.inner);
            guard.installing = false;
            guard.snapshot.status = UpdatePhase::Error;
            guard.snapshot.error = Some(err.clone());
            guard.snapshot.error_context = Some(UpdateErrorContext::Install);
            return Err(err);
        }

        if !prepared.automatic {
            // Manual DMG was moved into Downloads and opened; clean up empty staging dir
            // and reset state back to Available so UI/tray do not stay stuck in Ready.
            let mut guard = lock_unpoisoned(&self.inner);
            guard.installing = false;
            Self::discard_prepared_locked(&mut guard);
            guard.snapshot.status = UpdatePhase::Available;
            guard.snapshot.percent = 0;
            guard.snapshot.hint = None;
            return Ok(false);
        }

        Ok(true)
    }

    /// Cancel any in-flight update download/preparation and clean up unlaunched staging files.
    pub fn shutdown(&self) {
        self.stopped.store(true, Ordering::Release);
        let mut guard = lock_unpoisoned(&self.inner);
        if !guard.installing && !guard.in_flight {
            Self::discard_prepared_locked(&mut guard);
        }
    }
}

fn parse_staging_creator_pid(dir_name: &str, prefix: &str) -> Option<u32> {
    let suffix = dir_name.strip_prefix(prefix)?;
    let (pid_str, _rest) = suffix.split_once('-')?;
    pid_str.parse::<u32>().ok().filter(|&pid| pid > 0)
}

fn dir_effective_mtime(dir: &Path, dir_meta: &fs::Metadata) -> Option<(SystemTime, bool)> {
    let mut mtime = dir_meta.modified().ok()?;
    if let Ok(err_meta) = fs::symlink_metadata(dir.join("error.txt")) {
        if err_meta.is_file() {
            if let Ok(err_mtime) = err_meta.modified() {
                if err_mtime > mtime {
                    mtime = err_mtime;
                }
            }
            return Some((mtime, true));
        }
    }
    Some((mtime, false))
}

fn sweep_stale_prefixed_dirs(
    parent: &Path,
    prefix: &str,
    now: SystemTime,
    is_pid_alive: &impl Fn(u32) -> bool,
) -> usize {
    let Ok(entries) = fs::read_dir(parent) else {
        return 0;
    };
    let mut removed = 0;
    for entry in entries.flatten() {
        let file_name = entry.file_name();
        let Some(name) = file_name.to_str() else {
            continue;
        };
        if !name.starts_with(prefix) {
            continue;
        }
        // Protect staging directories created by a still-running PulseScribe instance (e.g. a
        // second instance using a different `PULSESCRIBE_CONFIG_DIR` with a Ready update).
        if parse_staging_creator_pid(name, prefix).is_some_and(is_pid_alive) {
            continue;
        }
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        // Never follow symlinks or delete regular files in shared temp/application directories.
        if !file_type.is_dir() {
            continue;
        }
        let path = entry.path();
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        let Some((mtime, has_error_log)) = dir_effective_mtime(&path, &meta) else {
            continue;
        };
        let Ok(age) = now.duration_since(mtime) else {
            continue;
        };
        let max_age = if has_error_log {
            ORPHAN_ERROR_LOG_MAX_AGE
        } else {
            ORPHAN_STAGING_MAX_AGE
        };
        if age >= max_age && fs::remove_dir_all(&path).is_ok() {
            removed += 1;
        }
    }
    removed
}

fn sweep_orphaned_update_dirs(
    target: Option<&Path>,
    temp_dir: &Path,
    now: SystemTime,
    is_pid_alive: &impl Fn(u32) -> bool,
) -> usize {
    let temp_removed =
        sweep_stale_prefixed_dirs(temp_dir, "pulsescribe-update-", now, is_pid_alive);
    let mac_removed = {
        #[cfg(any(target_os = "macos", test))]
        {
            target.and_then(Path::parent).map_or(0, |parent| {
                sweep_stale_prefixed_dirs(parent, ".PulseScribe-update-", now, is_pid_alive)
            })
        }
        #[cfg(not(any(target_os = "macos", test)))]
        {
            let _ = target;
            0
        }
    };
    temp_removed + mac_removed
}

fn show_offer(snapshot: &mut UpdateStateSnapshot, offer: &UpdateOffer) {
    snapshot.latest_version = Some(offer.version.clone());
    snapshot.release_url = Some(offer.release_url.clone());
    snapshot.release_notes = Some(offer.release_notes.clone()).filter(|notes| !notes.is_empty());
    snapshot.asset_name = offer.asset_name.clone();
    snapshot.error = None;
    snapshot.error_context = None;
}

struct InFlightGuard<'a> {
    controller: &'a UpdateController,
}

impl Drop for InFlightGuard<'_> {
    fn drop(&mut self) {
        self.controller.finish_in_flight();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detect_installed_target_ignores_cargo_dev_binaries() {
        let dev_bin = PathBuf::from("/Users/dev/pulsescribe/target/debug/pulsescribe-desktop");
        assert_eq!(detect_installed_target_from_exe(&dev_bin), None);

        #[cfg(target_os = "macos")]
        {
            let root = tempfile::tempdir().unwrap();
            let app = root.path().join("PulseScribe.app");
            let macos = app.join("Contents/MacOS");
            fs::create_dir_all(&macos).unwrap();
            fs::write(app.join("Contents/Info.plist"), "<plist/>").unwrap();
            let bin = macos.join("pulsescribe-desktop");
            fs::write(&bin, b"bin").unwrap();
            assert_eq!(detect_installed_target_from_exe(&bin), Some(app));
        }
    }

    #[test]
    fn can_replace_mac_rejects_dmg_and_translocated_paths() {
        assert!(!can_replace_mac(Path::new(
            "/Volumes/PulseScribe/PulseScribe.app"
        )));
        assert!(!can_replace_mac(Path::new(
            "/private/var/folders/xx/AppTranslocation/ABC/d/PulseScribe.app"
        )));

        let root = tempfile::tempdir().unwrap();
        let app = root.path().join("PulseScribe.app");
        fs::create_dir_all(&app).unwrap();
        assert!(can_replace_mac(&app));
    }

    #[test]
    fn verify_windows_pe_installer_rejects_non_pe_and_accepts_mz_header() {
        let root = tempfile::tempdir().unwrap();
        let bad = root.path().join("bad.exe");
        fs::write(&bad, vec![0x00u8; 120_000]).unwrap();
        assert!(verify_windows_pe_installer(&bad).is_err());

        let small = root.path().join("small.exe");
        fs::write(&small, b"MZshort").unwrap();
        assert!(verify_windows_pe_installer(&small).is_err());

        let good = root.path().join("good.exe");
        let mut bytes = vec![0x00u8; 120_000];
        bytes[0] = 0x4D;
        bytes[1] = 0x5A;
        fs::write(&good, bytes).unwrap();
        assert!(verify_windows_pe_installer(&good).is_ok());
    }

    #[test]
    fn begin_install_blocks_when_daemon_is_busy_or_not_ready() {
        let ctrl = UpdateController::with_target("2.1.0", None);
        let not_ready = ctrl.begin_install(false).unwrap_err();
        assert!(
            not_ready.contains("No verified update is ready"),
            "expected not-ready error, got: {not_ready}"
        );

        let root = tempfile::tempdir().unwrap();
        let listener: StateListener = Arc::new(|_| {});
        ctrl.adopt(offer("2.2.0"), staged(root.path(), "2.2.0"), &listener);
        assert_eq!(ctrl.snapshot().status, UpdatePhase::Ready);

        let busy = ctrl.begin_install(true).unwrap_err();
        assert!(
            busy.contains("active dictation"),
            "expected busy-daemon error, got: {busy}"
        );
        assert_eq!(ctrl.snapshot().status, UpdatePhase::Ready);
        assert!(!ctrl.inner.lock().unwrap().installing);
    }

    fn offer(version: &str) -> UpdateOffer {
        UpdateOffer {
            version: version.to_owned(),
            tag_name: format!("v{version}"),
            release_url: String::new(),
            release_notes: String::new(),
            asset_name: None,
            asset_url: None,
            size: None,
            sha256: None,
        }
    }

    fn staged(root: &Path, version: &str) -> PreparedUpdate {
        let work = root.join(version);
        fs::create_dir_all(&work).unwrap();
        PreparedUpdate {
            package: work.join("PulseScribe.app"),
            target: root.join("PulseScribe.app"),
            work,
            automatic: true,
        }
    }

    #[tokio::test]
    async fn a_ready_update_stays_until_a_newer_one_is_staged() {
        let root = tempfile::tempdir().unwrap();
        let listener: StateListener = Arc::new(|_| {});
        let ctrl = UpdateController::with_target("2.15.0", None);
        ctrl.adopt(offer("2.16.0"), staged(root.path(), "2.16.0"), &listener);

        let is_ready = |version: &str| {
            let snapshot = ctrl.snapshot();
            snapshot.status == UpdatePhase::Ready
                && snapshot.latest_version.as_deref() == Some(version)
                && root.path().join(version).is_dir()
        };

        ctrl.replace_ready("2.16.0", Ok(Some(offer("2.16.0"))), &listener)
            .await;
        assert!(is_ready("2.16.0") && !ctrl.last_check_failed());

        // Nothing to download for this offer, so staging it fails.
        ctrl.replace_ready("2.16.0", Ok(Some(offer("2.17.0"))), &listener)
            .await;
        assert!(is_ready("2.16.0") && ctrl.last_check_failed());

        ctrl.check_failed.store(false, Ordering::Release);
        ctrl.replace_ready("2.16.0", Err("offline".to_owned()), &listener)
            .await;
        assert!(is_ready("2.16.0") && ctrl.last_check_failed());

        ctrl.adopt(offer("2.17.0"), staged(root.path(), "2.17.0"), &listener);
        assert!(is_ready("2.17.0") && !root.path().join("2.16.0").exists());

        // The install helper is using the files of 2.17.0.
        ctrl.inner.lock().unwrap().installing = true;
        ctrl.adopt(offer("2.18.0"), staged(root.path(), "2.18.0"), &listener);
        assert!(is_ready("2.17.0") && !root.path().join("2.18.0").exists());
    }

    /// Starts the helper exactly like the app does; the installer and the app are stand-ins.
    #[cfg(target_os = "windows")]
    #[test]
    fn windows_helper_runs_the_installer_relaunches_the_app_and_cleans_up() {
        let root = tempfile::tempdir().unwrap();
        let app_dir = root.path().join("Pulse Scribe");
        let work = root.path().join("work");
        fs::create_dir_all(&app_dir).unwrap();
        fs::create_dir_all(&work).unwrap();
        let arguments = root.path().join("arguments.txt");
        let relaunched = root.path().join("relaunched.txt");
        let prepared = PreparedUpdate {
            package: work.join("setup.cmd"),
            target: app_dir.join("app.cmd"),
            work: work.clone(),
            automatic: true,
        };
        fs::write(
            &prepared.package,
            format!("@>\"{}\" echo %*\r\n", arguments.display()),
        )
        .unwrap();
        fs::write(
            &prepared.target,
            format!("@>\"{}\" echo started\r\n", relaunched.display()),
        )
        .unwrap();

        let mut app = Command::new("cmd").args(["/c", "exit"]).spawn().unwrap();
        app.wait().unwrap();
        let mut helper = spawn_windows_helper(&prepared, app.id()).unwrap();
        assert!(helper.wait().unwrap().success());

        let arguments = fs::read_to_string(&arguments).expect("the installer must have run");
        assert_eq!(
            arguments.trim(),
            format!("/S /UPDATE /D={}", app_dir.display())
        );
        assert!(!work.exists(), "the downloaded installer must be removed");
        for _ in 0..100 {
            if relaunched.exists() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        assert!(relaunched.exists(), "the app must be started again");
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn installer_gets_a_path_without_verbatim_prefix() {
        let exe = running_executable().unwrap();
        assert!(!exe.to_string_lossy().starts_with(r"\\?\"), "{exe:?}");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn mac_swap_script_swaps_bundle_atomically_and_rolls_back_on_missing_new() {
        let root = tempfile::tempdir().unwrap();
        let target = root.path().join("PulseScribe.app");
        let work = root.path().join(".PulseScribe-update-test");
        let new_app = work.join("PulseScribe.app");
        fs::create_dir_all(&target).unwrap();
        fs::create_dir_all(&new_app).unwrap();
        fs::write(target.join("version.txt"), "2.1.0").unwrap();
        fs::write(new_app.join("version.txt"), "2.2.0").unwrap();

        let opened_log = root.path().join("opened.log");
        let fake_opener = root.path().join("fake_open.sh");
        fs::write(
            &fake_opener,
            format!("#!/bin/sh\necho \"$1\" >> \"{}\"\n", opened_log.display()),
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&fake_opener, fs::Permissions::from_mode(0o755)).unwrap();
        }

        // Spawn and reap a short-lived dummy process in a thread so `kill -0` observes true exit.
        let mut dummy = Command::new("/bin/sleep").arg("0.1").spawn().unwrap();
        let dummy_pid = dummy.id().to_string();
        let reaper = std::thread::spawn(move || {
            let _ = dummy.wait();
        });

        let status = Command::new("/bin/sh")
            .arg("-c")
            .arg(MAC_SWAP_SCRIPT)
            .arg("pulsescribe-update")
            .arg(&dummy_pid)
            .arg(&new_app)
            .arg(&target)
            .arg(&work)
            .arg(&fake_opener)
            .status()
            .unwrap();
        let _ = reaper.join();
        assert!(status.success(), "swap script should succeed");
        assert_eq!(
            fs::read_to_string(target.join("version.txt")).unwrap(),
            "2.2.0"
        );
        assert!(!work.exists(), "staging work dir should be cleaned up");
        let opened = fs::read_to_string(&opened_log).unwrap();
        assert!(opened.contains(&target.display().to_string()));

        // Rollback test: missing new_app restores previous target and writes error.txt.
        let work2 = root.path().join(".PulseScribe-update-fail");
        fs::create_dir_all(&work2).unwrap();
        let missing_new = work2.join("Missing.app");
        let fail_status = Command::new("/bin/sh")
            .arg("-c")
            .arg(MAC_SWAP_SCRIPT)
            .arg("pulsescribe-update")
            .arg("999999")
            .arg(&missing_new)
            .arg(&target)
            .arg(&work2)
            .arg(&fake_opener)
            .status()
            .unwrap();
        assert!(!fail_status.success(), "missing new bundle must fail");
        assert_eq!(
            fs::read_to_string(target.join("version.txt")).unwrap(),
            "2.2.0",
            "previous bundle must be restored on failure"
        );
        assert!(work2.join("error.txt").is_file());
    }

    #[test]
    fn windows_install_script_guards_pid_wait_in_try_always_relaunches_and_shows_errors() {
        let try_pos = WINDOWS_INSTALL_SCRIPT
            .find("try {")
            .expect("script must contain a try block");
        let catch_pos = WINDOWS_INSTALL_SCRIPT
            .find("} catch {")
            .expect("script must contain a catch block");
        let finally_pos = WINDOWS_INSTALL_SCRIPT
            .find("} finally {")
            .expect("script must contain a finally block");
        assert!(try_pos < catch_pos && catch_pos < finally_pos);

        // Avoid bare `Wait-Process` (especially outside `try`), which crashes on TOCTOU exit.
        assert!(!WINDOWS_INSTALL_SCRIPT.contains("Wait-Process"));
        let before_try = &WINDOWS_INSTALL_SCRIPT[..try_pos];
        assert!(!before_try.contains("Get-Process"));

        let try_body = &WINDOWS_INSTALL_SCRIPT[try_pos..catch_pos];
        assert!(try_body.contains("Get-Process -Id $AppPid -ErrorAction SilentlyContinue"));
        assert!(try_body.contains("AddSeconds(60)"));
        assert!(try_body.contains("Timed out waiting"));

        let catch_body = &WINDOWS_INSTALL_SCRIPT[catch_pos..finally_pos];
        assert!(catch_body.contains(r#"$errorFile = Join-Path $workDir "error.txt""#));
        assert!(catch_body.contains("Set-Content -Path $errorFile"));
        assert!(catch_body.contains("Start-Process -FilePath $errorFile"));

        let finally_body = &WINDOWS_INSTALL_SCRIPT[finally_pos..];
        assert!(finally_body.contains("Start-Process -FilePath $Target"));
    }

    #[test]
    fn macos_signing_cert_sha1_matches_ci_workflow() {
        let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
        let workflow =
            fs::read_to_string(manifest_dir.join("../../.github/workflows/rust-installers.yml"))
                .expect("read .github/workflows/rust-installers.yml");
        let expected_env = format!("MACOS_SIGNING_CERT_SHA1: {MACOS_SIGNING_CERT_SHA1}");
        assert!(
            workflow.lines().any(|line| line.trim() == expected_env),
            "MACOS_SIGNING_CERT_SHA1 in update_install.rs must match `{expected_env}` in rust-installers.yml"
        );
        assert_eq!(
            macos_codesign_requirement(),
            format!(
                "=identifier \"{BUNDLE_IDENTIFIER}\" and certificate leaf = H\"{}\"",
                MACOS_SIGNING_CERT_SHA1.to_ascii_lowercase()
            )
        );
    }

    #[tokio::test]
    async fn wait_until_idle_returns_immediately_when_idle_and_wakes_on_finish_in_flight() {
        let ctrl = Arc::new(UpdateController::with_target("2.16.3", None));
        // Already idle: resolves immediately.
        tokio::time::timeout(Duration::from_secs(1), ctrl.wait_until_idle())
            .await
            .expect("idle controller should resolve immediately");

        ctrl.inner.lock().unwrap().in_flight = true;
        let waiter_ctrl = Arc::clone(&ctrl);
        let waiter = tokio::spawn(async move {
            waiter_ctrl.wait_until_idle().await;
        });

        tokio::time::sleep(Duration::from_millis(20)).await;
        assert!(
            !waiter.is_finished(),
            "wait_until_idle must wait while in_flight is true"
        );

        ctrl.finish_in_flight();
        tokio::time::timeout(Duration::from_secs(1), waiter)
            .await
            .expect("wait_until_idle must wake when finish_in_flight runs")
            .unwrap();
    }

    #[test]
    fn sweep_orphaned_update_dirs_respects_age_prefixes_and_error_logs() {
        let apps_dir = tempfile::tempdir().unwrap();
        let temp_dir = tempfile::tempdir().unwrap();
        let target = apps_dir.path().join("PulseScribe.app");
        fs::create_dir_all(&target).unwrap();

        let mac_stale = apps_dir.path().join(".PulseScribe-update-stale");
        let mac_error = apps_dir.path().join(".PulseScribe-update-error");
        let mac_other = apps_dir.path().join("OtherApp.app");
        let tmp_stale = temp_dir.path().join("pulsescribe-update-stale");
        let tmp_error = temp_dir.path().join("pulsescribe-update-error");
        let tmp_file = temp_dir.path().join("pulsescribe-update-file");
        let tmp_other = temp_dir.path().join("unrelated-dir");

        for dir in [
            &mac_stale, &mac_error, &mac_other, &tmp_stale, &tmp_error, &tmp_other,
        ] {
            fs::create_dir_all(dir).unwrap();
        }
        fs::write(mac_error.join("error.txt"), "swap failed").unwrap();
        fs::write(tmp_error.join("error.txt"), "installer failed").unwrap();
        fs::write(&tmp_file, "not a directory").unwrap();

        let base = SystemTime::now();
        let none_alive = |_: u32| false;

        // At +10 min: everything is younger than 15 min, so nothing is deleted.
        assert_eq!(
            sweep_orphaned_update_dirs(
                Some(&target),
                temp_dir.path(),
                base + Duration::from_secs(10 * 60),
                &none_alive,
            ),
            0
        );
        assert!(mac_stale.is_dir() && tmp_stale.is_dir());

        // At +20 min: plain stale staging dirs are removed, error.txt dirs and unrelated items stay.
        assert_eq!(
            sweep_orphaned_update_dirs(
                Some(&target),
                temp_dir.path(),
                base + Duration::from_secs(20 * 60),
                &none_alive,
            ),
            2
        );
        assert!(!mac_stale.exists());
        assert!(!tmp_stale.exists());
        assert!(mac_error.is_dir());
        assert!(tmp_error.is_dir());
        assert!(mac_other.is_dir());
        assert!(tmp_other.is_dir());
        assert!(tmp_file.is_file());

        // At +25 hours: error.txt dirs expire too, while unrelated dirs/files remain untouched.
        assert_eq!(
            sweep_orphaned_update_dirs(
                Some(&target),
                temp_dir.path(),
                base + Duration::from_secs(25 * 60 * 60),
                &none_alive,
            ),
            2
        );
        assert!(!mac_error.exists());
        assert!(!tmp_error.exists());
        assert!(mac_other.is_dir());
        assert!(tmp_other.is_dir());
        assert!(tmp_file.is_file());
    }

    #[test]
    fn sweep_orphaned_update_dirs_skips_directories_owned_by_live_pids() {
        assert_eq!(
            parse_staging_creator_pid(".PulseScribe-update-4242-1000-0", ".PulseScribe-update-"),
            Some(4242)
        );
        assert_eq!(
            parse_staging_creator_pid("pulsescribe-update-9999-2000-1", "pulsescribe-update-"),
            Some(9999)
        );
        assert_eq!(
            parse_staging_creator_pid("pulsescribe-update-0-2000-1", "pulsescribe-update-"),
            None
        );
        assert_eq!(
            parse_staging_creator_pid("pulsescribe-update-stale", "pulsescribe-update-"),
            None
        );

        let apps_dir = tempfile::tempdir().unwrap();
        let temp_dir = tempfile::tempdir().unwrap();
        let target = apps_dir.path().join("PulseScribe.app");
        fs::create_dir_all(&target).unwrap();

        let mac_live = apps_dir.path().join(".PulseScribe-update-4242-1000-0");
        let mac_live_err = apps_dir.path().join(".PulseScribe-update-4242-2000-1");
        let mac_dead = apps_dir.path().join(".PulseScribe-update-9999-3000-0");
        let tmp_live = temp_dir.path().join("pulsescribe-update-4242-4000-0");
        let tmp_dead_err = temp_dir.path().join("pulsescribe-update-9999-5000-0");

        for dir in [
            &mac_live,
            &mac_live_err,
            &mac_dead,
            &tmp_live,
            &tmp_dead_err,
        ] {
            fs::create_dir_all(dir).unwrap();
        }
        fs::write(mac_live_err.join("error.txt"), "swap failed").unwrap();
        fs::write(tmp_dead_err.join("error.txt"), "installer failed").unwrap();

        let base = SystemTime::now();
        let is_alive = |pid: u32| pid == 4242;

        // Past 15 min: only the dead-PID plain staging dir is removed; live PID dirs survive.
        assert_eq!(
            sweep_orphaned_update_dirs(
                Some(&target),
                temp_dir.path(),
                base + Duration::from_secs(20 * 60),
                &is_alive,
            ),
            1
        );
        assert!(!mac_dead.exists());
        assert!(mac_live.is_dir());
        assert!(mac_live_err.is_dir());
        assert!(tmp_live.is_dir());
        assert!(tmp_dead_err.is_dir());

        // Past 24 h: dead-PID error dir expires, while all live-PID dirs remain protected.
        assert_eq!(
            sweep_orphaned_update_dirs(
                Some(&target),
                temp_dir.path(),
                base + Duration::from_secs(25 * 60 * 60),
                &is_alive,
            ),
            1
        );
        assert!(!tmp_dead_err.exists());
        assert!(mac_live.is_dir());
        assert!(mac_live_err.is_dir());
        assert!(tmp_live.is_dir());
    }
}
