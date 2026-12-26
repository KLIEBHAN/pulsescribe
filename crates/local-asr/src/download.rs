//! Streaming model weight downloader with byte-level progress, cooperative cancellation,
//! buffered async disk writes, per-model serialization, and atomic `.part` promotion.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

use futures_util::StreamExt;
use pulsescribe_core::lock_unpoisoned;
use pulsescribe_core::paths::ensure_private_dir;
use reqwest::Client;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncWriteExt, BufWriter};
use tokio::sync::{broadcast, Mutex as AsyncMutex};

use crate::cache::{
    managed_revision_matches, read_regular_marker, verify_all_files_present, InstalledModel,
    ModelCache, ModelInstallSource, REVISION_MARKER_FILE, REVISION_PENDING_FILE,
};
use crate::catalog::{
    build_model_file_url, validate_safe_filename, validate_safe_rel_path, ModelSpec,
    DEFAULT_HF_BASE_URL,
};
use crate::LocalAsrError;

const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(20);
const DEFAULT_READ_TIMEOUT: Duration = Duration::from_secs(60);
const CANCEL_POLL_INTERVAL: Duration = Duration::from_millis(50);
const WRITE_BUFFER_BYTES: usize = 256 * 1024;
const PROGRESS_EMIT_MIN_INTERVAL: Duration = Duration::from_millis(50);
const PROGRESS_EMIT_MIN_BYTES: u64 = 64 * 1024;
const ORPHAN_PART_MAX_AGE: Duration = Duration::from_secs(60 * 60);

static PART_FILE_SEQ: AtomicU64 = AtomicU64::new(0);
static ACTIVE_PART_SEQS: OnceLock<Mutex<HashSet<u64>>> = OnceLock::new();

fn active_part_seqs() -> &'static Mutex<HashSet<u64>> {
    ACTIVE_PART_SEQS.get_or_init(|| Mutex::new(HashSet::new()))
}

fn is_part_seq_active(seq: u64) -> bool {
    lock_unpoisoned(active_part_seqs()).contains(&seq)
}

/// Progress snapshot emitted while downloading a multi-file local ASR model.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DownloadProgress {
    pub model_id: String,
    pub file: String,
    /// 1-based index of the file currently downloading.
    pub file_index: usize,
    pub total_files: usize,
    pub bytes_downloaded: u64,
    pub total_bytes: Option<u64>,
}

struct ModelDownloadSlot {
    lock: AsyncMutex<()>,
    progress_tx: broadcast::Sender<DownloadProgress>,
}

type DownloadLockMap = HashMap<(PathBuf, String), Arc<ModelDownloadSlot>>;

/// Streaming HTTPS downloader for Hugging Face model weights.
#[derive(Clone)]
pub struct ModelDownloader {
    client: Client,
    hf_base_url: String,
    in_flight: Arc<Mutex<DownloadLockMap>>,
}

impl fmt::Debug for ModelDownloader {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ModelDownloader")
            .field(
                "custom_base_url",
                &(self.hf_base_url != DEFAULT_HF_BASE_URL),
            )
            .finish_non_exhaustive()
    }
}

impl ModelDownloader {
    /// Construct a downloader targeting `https://huggingface.co` with pooled TLS connections.
    pub fn new() -> Result<Self, LocalAsrError> {
        Self::with_base_url(DEFAULT_HF_BASE_URL)
    }

    /// Construct a downloader targeting a custom base URL (e.g., local loopback mirror/tests).
    pub fn with_base_url(base_url: impl Into<String>) -> Result<Self, LocalAsrError> {
        let client = Client::builder()
            .connect_timeout(DEFAULT_CONNECT_TIMEOUT)
            .read_timeout(DEFAULT_READ_TIMEOUT)
            .user_agent(concat!("pulsescribe/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|_| LocalAsrError::Download("HTTP client initialization failed".to_owned()))?;
        Ok(Self {
            client,
            hf_base_url: base_url.into(),
            in_flight: Arc::new(Mutex::new(HashMap::new())),
        })
    }

    /// Ensure all files for `spec` are cached on disk, downloading missing files into
    /// `cache.model_dir(spec)` with progress callbacks and cooperative cancellation.
    ///
    /// Concurrent calls for the same `(models_dir, spec.id)` are serialized so duplicate
    /// downloads cannot race on temporary `.part` renames, while waiting callers still receive
    /// live progress updates broadcast by the active transfer.
    pub async fn ensure_downloaded<F>(
        &self,
        cache: &ModelCache,
        spec: &ModelSpec,
        cancel_flag: &AtomicBool,
        mut on_progress: F,
    ) -> Result<InstalledModel, LocalAsrError>
    where
        F: FnMut(DownloadProgress),
    {
        self.ensure_downloaded_observing(
            cache,
            spec,
            cancel_flag,
            || {},
            |progress, _from_peer| on_progress(progress),
        )
        .await
    }

    /// Like [`Self::ensure_downloaded`], invoking `on_own_transfer_start` only when this call
    /// acquires the per-model slot and begins downloading missing files itself (not when waiting
    /// on a concurrent peer transfer that finishes the install), and tagging each progress event
    /// with `from_peer == true` while waiting on a peer transfer.
    pub async fn ensure_downloaded_observing<S, F>(
        &self,
        cache: &ModelCache,
        spec: &ModelSpec,
        cancel_flag: &AtomicBool,
        on_own_transfer_start: S,
        mut on_progress: F,
    ) -> Result<InstalledModel, LocalAsrError>
    where
        S: FnOnce(),
        F: FnMut(DownloadProgress, bool),
    {
        validate_safe_filename(spec.id)?;
        if cancel_flag.load(Ordering::Acquire) {
            return Err(LocalAsrError::Cancelled);
        }

        let slot = self.slot_for(cache.models_dir(), spec.id);
        let mut peer_rx = slot.progress_tx.subscribe();
        let _permit = acquire_slot_forwarding_progress(
            cancel_flag,
            &slot.lock,
            &mut peer_rx,
            &mut |progress| on_progress(progress, true),
        )
        .await?;
        drop(peer_rx);

        if cancel_flag.load(Ordering::Acquire) {
            return Err(LocalAsrError::Cancelled);
        }

        let cache_probe = cache.clone();
        let spec_copy = *spec;
        if let Some(installed) =
            tokio::task::spawn_blocking(move || cache_probe.find_installed(&spec_copy))
                .await
                .map_err(|err| LocalAsrError::Download(format!("cache probe failed: {err}")))?
        {
            if installed.source == ModelInstallSource::PulseScribeCache {
                sweep_managed_orphan_part_files(&installed.dir).await;
            }
            return Ok(installed);
        }

        if cancel_flag.load(Ordering::Acquire) {
            return Err(LocalAsrError::Cancelled);
        }

        on_own_transfer_start();

        if let Some(config_dir) = cache.config_dir().map(Path::to_path_buf) {
            tokio::task::spawn_blocking(move || ensure_private_dir(&config_dir))
                .await
                .map_err(|err| {
                    LocalAsrError::Download(format!("config dir task failed: {err}"))
                })??;
        }

        let target_dir = cache.model_dir(spec);
        ensure_safe_managed_dir(&target_dir).await?;
        prepare_managed_revision_dir(&target_dir, spec).await?;
        sweep_managed_orphan_part_files(&target_dir).await;

        let mut emit_progress = |progress: DownloadProgress| {
            if slot.progress_tx.receiver_count() > 0 {
                let _ = slot.progress_tx.send(progress.clone());
            }
            on_progress(progress, false);
        };

        let total_files = spec.files.len();
        for (idx, &filename) in spec.files.iter().enumerate() {
            validate_safe_rel_path(filename)?;
            if cancel_flag.load(Ordering::Acquire) {
                return Err(LocalAsrError::Cancelled);
            }

            ensure_safe_managed_parent_dirs(&target_dir, filename).await?;
            let final_path = target_dir.join(filename);
            if let Some(len) = existing_regular_file_len(&final_path).await {
                emit_progress(DownloadProgress {
                    model_id: spec.id.to_owned(),
                    file: filename.to_owned(),
                    file_index: idx + 1,
                    total_files,
                    bytes_downloaded: len,
                    total_bytes: Some(len),
                });
                continue;
            }

            let url = build_model_file_url(&self.hf_base_url, spec, filename)?;
            self.download_single_file(
                url,
                &final_path,
                spec.id,
                filename,
                idx + 1,
                total_files,
                cancel_flag,
                &mut emit_progress,
            )
            .await?;
        }

        let verify_dir = target_dir.clone();
        let files = spec.files;
        let total_bytes = tokio::task::spawn_blocking(move || {
            verify_all_files_present(&verify_dir, files, false)
        })
        .await
        .map_err(|err| LocalAsrError::Download(format!("verification task failed: {err}")))?
        .ok_or_else(|| {
            LocalAsrError::Download(format!(
                "downloaded model '{}' is incomplete on disk",
                spec.id
            ))
        })?;

        sweep_managed_orphan_part_files(&target_dir).await;
        commit_managed_revision_marker(&target_dir, spec).await?;

        Ok(InstalledModel {
            model_id: spec.id.to_owned(),
            dir: target_dir,
            source: ModelInstallSource::PulseScribeCache,
            total_bytes,
        })
    }

    fn slot_for(&self, models_dir: &Path, model_id: &str) -> Arc<ModelDownloadSlot> {
        let key = (models_dir.to_path_buf(), model_id.to_owned());
        let mut guard = lock_unpoisoned(&self.in_flight);
        Arc::clone(guard.entry(key).or_insert_with(|| {
            let (progress_tx, _) = broadcast::channel(32);
            Arc::new(ModelDownloadSlot {
                lock: AsyncMutex::new(()),
                progress_tx,
            })
        }))
    }

    #[allow(clippy::too_many_arguments)]
    async fn download_single_file<F>(
        &self,
        url: url::Url,
        final_path: &Path,
        model_id: &str,
        filename: &str,
        file_index: usize,
        total_files: usize,
        cancel_flag: &AtomicBool,
        on_progress: &mut F,
    ) -> Result<(), LocalAsrError>
    where
        F: FnMut(DownloadProgress),
    {
        let response = race_with_cancel(cancel_flag, self.client.get(url).send())
            .await?
            .map_err(|err| {
                LocalAsrError::Download(format!(
                    "{} while downloading '{filename}'",
                    classify_reqwest_error(&err)
                ))
            })?;

        let status = response.status();
        if !status.is_success() {
            return Err(LocalAsrError::Download(format!(
                "HTTP {status} while downloading '{filename}'"
            )));
        }

        let total_bytes = response.content_length();
        let seq = PART_FILE_SEQ.fetch_add(1, Ordering::Relaxed);
        let leaf_name = final_path
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| {
                LocalAsrError::InvalidModel(format!("invalid target path '{filename}'"))
            })?;
        let part_path =
            final_path.with_file_name(format!(".{leaf_name}.part.{}.{seq}", std::process::id()));

        let mut part_guard = PartFileGuard::new(part_path.clone(), seq);
        let file = tokio::fs::File::create(&part_path).await?;
        let mut writer = BufWriter::with_capacity(WRITE_BUFFER_BYTES, file);
        let mut stream = response.bytes_stream();
        let mut bytes_downloaded = 0_u64;
        let mut last_emitted_bytes = 0_u64;
        let mut last_emitted_at = Instant::now();

        on_progress(DownloadProgress {
            model_id: model_id.to_owned(),
            file: filename.to_owned(),
            file_index,
            total_files,
            bytes_downloaded: 0,
            total_bytes,
        });

        let write_result: Result<(), LocalAsrError> = async {
            while let Some(chunk_res) = race_with_cancel(cancel_flag, stream.next()).await? {
                if cancel_flag.load(Ordering::Acquire) {
                    return Err(LocalAsrError::Cancelled);
                }
                let chunk = chunk_res.map_err(|err| {
                    LocalAsrError::Download(format!(
                        "stream {} while downloading '{filename}'",
                        classify_reqwest_error(&err)
                    ))
                })?;
                writer.write_all(&chunk).await?;
                bytes_downloaded = bytes_downloaded.saturating_add(chunk.len() as u64);

                let finished_expected = total_bytes.is_some_and(|exp| bytes_downloaded >= exp);
                let enough_bytes =
                    bytes_downloaded.saturating_sub(last_emitted_bytes) >= PROGRESS_EMIT_MIN_BYTES;
                let enough_time = last_emitted_at.elapsed() >= PROGRESS_EMIT_MIN_INTERVAL;
                if finished_expected || enough_bytes || enough_time {
                    last_emitted_bytes = bytes_downloaded;
                    last_emitted_at = Instant::now();
                    on_progress(DownloadProgress {
                        model_id: model_id.to_owned(),
                        file: filename.to_owned(),
                        file_index,
                        total_files,
                        bytes_downloaded,
                        total_bytes,
                    });
                }
            }

            // Re-check cancellation after stream EOF (e.g. set inside the final progress callback).
            if cancel_flag.load(Ordering::Acquire) {
                return Err(LocalAsrError::Cancelled);
            }
            if bytes_downloaded == 0 {
                return Err(LocalAsrError::Download(format!(
                    "downloaded '{filename}' was empty"
                )));
            }
            if let Some(expected) = total_bytes {
                if bytes_downloaded != expected {
                    return Err(LocalAsrError::Download(format!(
                        "truncated download for '{filename}' ({bytes_downloaded}/{expected} bytes)"
                    )));
                }
            }
            if bytes_downloaded != last_emitted_bytes {
                on_progress(DownloadProgress {
                    model_id: model_id.to_owned(),
                    file: filename.to_owned(),
                    file_index,
                    total_files,
                    bytes_downloaded,
                    total_bytes,
                });
                if cancel_flag.load(Ordering::Acquire) {
                    return Err(LocalAsrError::Cancelled);
                }
            }

            writer.flush().await?;
            Ok(())
        }
        .await;

        // Always finish closing the underlying file handle before renaming or removing `.part`.
        let mut inner_file = writer.into_inner();
        let shutdown_res = inner_file.shutdown().await;
        drop(inner_file);

        if let Err(err) = write_result {
            part_guard.remove_async().await;
            return Err(err);
        }
        if let Err(err) = shutdown_res {
            part_guard.remove_async().await;
            return Err(LocalAsrError::Io(err));
        }

        // Rust's `rename` uses `ReplaceIfExists` on Windows and atomic `rename(2)` on Unix.
        if let Err(err) = tokio::fs::rename(&part_path, final_path).await {
            part_guard.remove_async().await;
            return Err(LocalAsrError::Io(err));
        }
        part_guard.disarm();
        Ok(())
    }
}

fn classify_reqwest_error(err: &reqwest::Error) -> &'static str {
    if err.is_timeout() {
        "timed out"
    } else if err.is_connect() {
        "connection failed"
    } else if err.is_body() || err.is_decode() {
        "read failed"
    } else {
        "request failed"
    }
}

async fn acquire_slot_forwarding_progress<'a, F>(
    cancel_flag: &AtomicBool,
    lock: &'a AsyncMutex<()>,
    peer_rx: &mut broadcast::Receiver<DownloadProgress>,
    on_progress: &mut F,
) -> Result<tokio::sync::MutexGuard<'a, ()>, LocalAsrError>
where
    F: FnMut(DownloadProgress),
{
    let lock_fut = lock.lock();
    tokio::pin!(lock_fut);
    let mut interval = tokio::time::interval(CANCEL_POLL_INTERVAL);
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    interval.tick().await;
    let mut peer_closed = false;

    loop {
        if cancel_flag.load(Ordering::Acquire) {
            return Err(LocalAsrError::Cancelled);
        }
        tokio::select! {
            biased;
            guard = &mut lock_fut => return Ok(guard),
            recv = peer_rx.recv(), if !peer_closed => {
                match recv {
                    Ok(progress) => on_progress(progress),
                    Err(broadcast::error::RecvError::Lagged(_)) => {}
                    Err(broadcast::error::RecvError::Closed) => peer_closed = true,
                }
            }
            _ = interval.tick() => {}
        }
    }
}

async fn race_with_cancel<F, T>(cancel_flag: &AtomicBool, fut: F) -> Result<T, LocalAsrError>
where
    F: Future<Output = T>,
{
    if cancel_flag.load(Ordering::Acquire) {
        return Err(LocalAsrError::Cancelled);
    }
    tokio::pin!(fut);
    let mut ticker = tokio::time::interval(CANCEL_POLL_INTERVAL);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    ticker.tick().await;
    loop {
        tokio::select! {
            biased;
            res = &mut fut => return Ok(res),
            _ = ticker.tick() => {
                if cancel_flag.load(Ordering::Acquire) {
                    return Err(LocalAsrError::Cancelled);
                }
            }
        }
    }
}

/// Ensure `target_dir` exists as a real (non-symlink) directory inside the managed model cache.
async fn ensure_safe_managed_dir(target_dir: &Path) -> Result<(), LocalAsrError> {
    if let Some(parent) = target_dir.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    match tokio::fs::symlink_metadata(target_dir).await {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_dir() {
                return Err(LocalAsrError::Download(format!(
                    "refusing to write through non-directory or symlink '{}'",
                    target_dir.display()
                )));
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            tokio::fs::create_dir(target_dir).await?;
        }
        Err(err) => return Err(LocalAsrError::Io(err)),
    }
    Ok(())
}

/// Validate and create any intermediate subdirectories for a relative model file path (`rel_path`)
/// without following symlinks, so downloads can never write outside the managed model directory.
async fn ensure_safe_managed_parent_dirs(
    target_dir: &Path,
    rel_path: &str,
) -> Result<(), LocalAsrError> {
    let segments: Vec<&str> = rel_path.split('/').collect();
    if segments.len() <= 1 {
        return Ok(());
    }
    let mut cursor = target_dir.to_path_buf();
    for segment in &segments[..segments.len() - 1] {
        cursor.push(segment);
        match tokio::fs::symlink_metadata(&cursor).await {
            Ok(meta) => {
                if meta.file_type().is_symlink() || !meta.is_dir() {
                    return Err(LocalAsrError::Download(format!(
                        "refusing to write through non-directory or symlink '{}'",
                        cursor.display()
                    )));
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                tokio::fs::create_dir(&cursor).await?;
            }
            Err(err) => return Err(LocalAsrError::Io(err)),
        }
    }
    Ok(())
}

async fn existing_regular_file_len(path: &Path) -> Option<u64> {
    let meta = tokio::fs::symlink_metadata(path).await.ok()?;
    (!meta.file_type().is_symlink() && meta.is_file() && meta.len() > 0).then_some(meta.len())
}

async fn reject_if_symlink(path: &Path) -> Result<(), LocalAsrError> {
    match tokio::fs::symlink_metadata(path).await {
        Ok(meta) if meta.file_type().is_symlink() || meta.is_dir() => {
            Err(LocalAsrError::Download(format!(
                "refusing to write through non-file or symlink '{}'",
                path.display()
            )))
        }
        Ok(_) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(LocalAsrError::Io(err)),
    }
}

async fn write_marker_atomically(path: &Path, revision_key: &str) -> Result<(), LocalAsrError> {
    reject_if_symlink(path).await?;
    let seq = PART_FILE_SEQ.fetch_add(1, Ordering::Relaxed);
    let leaf = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("revision");
    let tmp = path.with_file_name(format!(".{leaf}.part.{}.{seq}", std::process::id()));
    let mut guard = PartFileGuard::new(tmp.clone(), seq);
    tokio::fs::write(&tmp, format!("{revision_key}\n")).await?;
    #[cfg(windows)]
    if tokio::fs::symlink_metadata(path).await.is_ok() {
        let _ = tokio::fs::remove_file(path).await;
    }
    tokio::fs::rename(&tmp, path).await?;
    guard.disarm();
    Ok(())
}

/// Prepare `target_dir` for downloading `spec`: if an older revision is installed (no matching
/// `.pulsescribe-revision` or `.pulsescribe-revision.pending`), purge stale model files first so
/// the download replaces them cleanly instead of reusing outdated weights, while still letting an
/// interrupted download of the same revision resume across retries.
async fn prepare_managed_revision_dir(
    target_dir: &Path,
    spec: &ModelSpec,
) -> Result<(), LocalAsrError> {
    let rev_key = spec.revision_key();
    let dir_clone = target_dir.to_path_buf();
    let spec_copy = *spec;
    let is_current =
        tokio::task::spawn_blocking(move || managed_revision_matches(&dir_clone, &spec_copy))
            .await
            .map_err(|err| LocalAsrError::Download(format!("revision probe failed: {err}")))?;
    if is_current {
        return Ok(());
    }

    let pending_path = target_dir.join(REVISION_PENDING_FILE);
    reject_if_symlink(&pending_path).await?;
    let pending_clone = pending_path.clone();
    let pending_matches = tokio::task::spawn_blocking(move || {
        read_regular_marker(&pending_clone).as_deref() == Some(rev_key.as_str())
    })
    .await
    .map_err(|err| LocalAsrError::Download(format!("pending marker probe failed: {err}")))?;
    if pending_matches {
        return Ok(());
    }

    let marker_path = target_dir.join(REVISION_MARKER_FILE);
    reject_if_symlink(&marker_path).await?;
    match tokio::fs::remove_file(&marker_path).await {
        Ok(()) => {}
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => return Err(LocalAsrError::Io(err)),
    }

    // Wipe obsolete files and subdirectories from the previous revision (e.g., ONNX weights
    // when migrating a managed Parakeet cache to CoreML `.mlmodelc` bundles) without following
    // any symlinks.
    clear_managed_dir_contents(target_dir).await?;

    for &filename in spec.files {
        validate_safe_rel_path(filename)?;
        ensure_safe_managed_parent_dirs(target_dir, filename).await?;
    }

    write_marker_atomically(&pending_path, &spec.revision_key()).await?;
    Ok(())
}

/// Remove all existing regular files and non-symlink subdirectories inside a managed model
/// directory before starting a fresh revision download. Rejects symlinks rather than following
/// them.
async fn clear_managed_dir_contents(dir: &Path) -> Result<(), LocalAsrError> {
    let root = dir.to_path_buf();
    tokio::task::spawn_blocking(move || clear_dir_tree_no_symlinks(&root))
        .await
        .map_err(|err| LocalAsrError::Download(format!("cleanup task failed: {err}")))?
}

fn clear_dir_tree_no_symlinks(dir: &Path) -> Result<(), LocalAsrError> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(LocalAsrError::Io(err)),
    };
    for entry in entries {
        let entry = entry?;
        let path = entry.path();
        let meta = std::fs::symlink_metadata(&path)?;
        if meta.file_type().is_symlink() {
            return Err(LocalAsrError::InvalidModel(format!(
                "refusing to remove symlink inside managed model directory '{}'",
                path.display()
            )));
        }
        if meta.is_dir() {
            clear_dir_tree_no_symlinks(&path)?;
            std::fs::remove_dir(&path)?;
        } else {
            std::fs::remove_file(&path)?;
        }
    }
    Ok(())
}

async fn commit_managed_revision_marker(
    target_dir: &Path,
    spec: &ModelSpec,
) -> Result<(), LocalAsrError> {
    let marker_path = target_dir.join(REVISION_MARKER_FILE);
    write_marker_atomically(&marker_path, &spec.revision_key()).await?;
    let pending_path = target_dir.join(REVISION_PENDING_FILE);
    match tokio::fs::remove_file(&pending_path).await {
        Ok(()) => {}
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => {}
    }
    Ok(())
}

fn parse_part_file_pid_and_seq(file_name: &str) -> Option<(u32, u64)> {
    let rest = file_name.strip_prefix('.')?;
    let (prefix, suffix) = rest.rsplit_once(".part.")?;
    if prefix.is_empty() {
        return None;
    }
    let (pid_str, seq_str) = suffix.split_once('.')?;
    if pid_str.is_empty()
        || seq_str.is_empty()
        || !pid_str.bytes().all(|b| b.is_ascii_digit())
        || !seq_str.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let pid: u32 = pid_str.parse().ok()?;
    let seq: u64 = seq_str.parse().ok()?;
    Some((pid, seq))
}

fn is_pid_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }

    #[cfg(unix)]
    {
        let Ok(raw_pid) = i32::try_from(pid) else {
            return false;
        };
        // SAFETY: Standard POSIX `kill(2)` declaration from libc.
        #[allow(unsafe_code)]
        extern "C" {
            fn kill(pid: i32, sig: i32) -> i32;
        }
        // SAFETY: `raw_pid > 0` and `sig == 0` performs an existence/permission check without
        // delivering any signal.
        #[allow(unsafe_code)]
        let res = unsafe { kill(raw_pid, 0) };
        res == 0 || std::io::Error::last_os_error().kind() == std::io::ErrorKind::PermissionDenied
    }

    #[cfg(windows)]
    {
        use std::ffi::c_void;

        const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
        const STILL_ACTIVE: u32 = 259;

        // SAFETY: Standard Win32 kernel32 process query declarations.
        #[allow(unsafe_code)]
        #[link(name = "kernel32")]
        extern "system" {
            fn OpenProcess(
                desired_access: u32,
                inherit_handle: i32,
                process_id: u32,
            ) -> *mut c_void;
            fn GetExitCodeProcess(process: *mut c_void, exit_code: *mut u32) -> i32;
            fn CloseHandle(object: *mut c_void) -> i32;
        }

        // SAFETY: `OpenProcess` returns either null or a valid process handle that we query and
        // unconditionally release via `CloseHandle`.
        #[allow(unsafe_code)]
        let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if handle.is_null() {
            return std::io::Error::last_os_error().kind() == std::io::ErrorKind::PermissionDenied;
        }
        let mut exit_code: u32 = 0;
        // SAFETY: `handle` is non-null from `OpenProcess` and `exit_code` is a valid writable
        // `u32`; `CloseHandle` releases `handle` immediately after querying.
        #[allow(unsafe_code)]
        let ok = unsafe {
            let ok = GetExitCodeProcess(handle, &mut exit_code);
            let _ = CloseHandle(handle);
            ok
        };
        ok != 0 && exit_code == STILL_ACTIVE
    }

    #[cfg(not(any(unix, windows)))]
    {
        let _ = pid;
        false
    }
}

/// Remove orphaned `.{name}.part.{pid}.{seq}` regular files inside a managed model directory
/// without following or deleting symlinks.
///
/// Only removes files matching `current_pid` whose sequence number is not held by an active
/// [`PartFileGuard`], or files from another process whose mtime is at least
/// [`ORPHAN_PART_MAX_AGE`] old and whose creator PID is no longer alive.
fn sweep_orphan_part_files(target_dir: &Path, current_pid: u32, now: SystemTime) -> usize {
    sweep_orphan_part_files_with(
        target_dir,
        current_pid,
        now,
        is_part_seq_active,
        is_pid_alive,
    )
}

fn sweep_orphan_part_files_with<S, P>(
    target_dir: &Path,
    current_pid: u32,
    now: SystemTime,
    is_seq_active: S,
    is_pid_alive: P,
) -> usize
where
    S: Fn(u64) -> bool,
    P: Fn(u32) -> bool,
{
    let Ok(root_meta) = std::fs::symlink_metadata(target_dir) else {
        return 0;
    };
    if root_meta.file_type().is_symlink() || !root_meta.is_dir() {
        return 0;
    }
    sweep_orphan_part_files_inner(target_dir, current_pid, now, &is_seq_active, &is_pid_alive)
}

fn sweep_orphan_part_files_inner<S, P>(
    dir: &Path,
    current_pid: u32,
    now: SystemTime,
    is_seq_active: &S,
    is_pid_alive: &P,
) -> usize
where
    S: Fn(u64) -> bool,
    P: Fn(u32) -> bool,
{
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    let mut removed = 0usize;
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            removed +=
                sweep_orphan_part_files_inner(&path, current_pid, now, is_seq_active, is_pid_alive);
            continue;
        }
        if !meta.is_file() {
            continue;
        }
        let Some((pid, seq)) = path
            .file_name()
            .and_then(|n| n.to_str())
            .and_then(parse_part_file_pid_and_seq)
        else {
            continue;
        };
        let should_remove = if pid == current_pid {
            !is_seq_active(seq)
        } else {
            meta.modified()
                .ok()
                .and_then(|mtime| now.duration_since(mtime).ok())
                .is_some_and(|age| age >= ORPHAN_PART_MAX_AGE)
                && !is_pid_alive(pid)
        };
        if should_remove && std::fs::remove_file(&path).is_ok() {
            removed += 1;
        }
    }
    removed
}

async fn sweep_managed_orphan_part_files(target_dir: &Path) {
    let dir = target_dir.to_path_buf();
    let pid = std::process::id();
    let now = SystemTime::now();
    if let Ok(removed) =
        tokio::task::spawn_blocking(move || sweep_orphan_part_files(&dir, pid, now)).await
    {
        if removed > 0 {
            tracing::debug!(
                dir = %target_dir.display(),
                removed,
                "swept orphaned local ASR download .part files"
            );
        }
    }
}

struct PartFileGuard {
    path: Option<PathBuf>,
    seq: Option<u64>,
}

impl PartFileGuard {
    fn new(path: PathBuf, seq: u64) -> Self {
        lock_unpoisoned(active_part_seqs()).insert(seq);
        Self {
            path: Some(path),
            seq: Some(seq),
        }
    }

    fn release_seq(&mut self) {
        if let Some(seq) = self.seq.take() {
            lock_unpoisoned(active_part_seqs()).remove(&seq);
        }
    }

    fn disarm(&mut self) {
        self.path = None;
        self.release_seq();
    }

    async fn remove_async(mut self) {
        if let Some(path) = self.path.take() {
            let _ = tokio::fs::remove_file(&path).await;
        }
        self.release_seq();
    }
}

impl Drop for PartFileGuard {
    fn drop(&mut self) {
        self.release_seq();
        if let Some(path) = self.path.take() {
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                handle.spawn_blocking(move || {
                    let _ = std::fs::remove_file(&path);
                });
            } else {
                let _ = std::fs::remove_file(&path);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::resolve_model_spec;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    async fn spawn_file_server(payloads: Vec<(&'static str, Vec<u8>)>) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            for _ in 0..payloads.len() {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let mut req_buf = [0_u8; 4096];
                let n = socket.read(&mut req_buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&req_buf[..n]);
                let path = req
                    .lines()
                    .next()
                    .and_then(|l| l.split_whitespace().nth(1))
                    .unwrap_or("");
                if let Some((_, body)) = payloads.iter().find(|(suffix, _)| path.ends_with(suffix))
                {
                    let header = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = socket.write_all(header.as_bytes()).await;
                    let _ = socket.write_all(body).await;
                } else {
                    let _ = socket
                        .write_all(
                            b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        )
                        .await;
                }
                let _ = socket.shutdown().await;
            }
        });
        format!("http://{addr}")
    }

    #[tokio::test]
    async fn downloads_multi_file_model_reports_progress_and_caches_atomically() {
        let dir = tempfile::tempdir().unwrap();
        let cache = ModelCache::new(dir.path().join("models"), None);
        let canary = resolve_model_spec(Some("canary-1b-v2")).unwrap();

        let base_url = spawn_file_server(vec![
            ("encoder.int8.onnx", vec![1_u8; 1024]),
            ("decoder.int8.onnx", vec![2_u8; 512]),
            ("tokens.txt", b"0 <blank>\n1 a\n".to_vec()),
        ])
        .await;

        let downloader = ModelDownloader::with_base_url(base_url).unwrap();
        let cancel = AtomicBool::new(false);
        let mut seen_files = Vec::new();

        let installed = downloader
            .ensure_downloaded(&cache, canary, &cancel, |p| {
                if p.bytes_downloaded == p.total_bytes.unwrap_or(0) && p.bytes_downloaded > 0 {
                    seen_files.push((p.file, p.file_index, p.total_files));
                }
            })
            .await
            .unwrap();

        assert_eq!(installed.source, ModelInstallSource::PulseScribeCache);
        assert_eq!(installed.total_bytes, 1024 + 512 + 14);
        assert_eq!(seen_files.len(), 3);
        assert_eq!(seen_files[0].0, "encoder.int8.onnx");
        assert_eq!(seen_files[2], ("tokens.txt".to_owned(), 3, 3));

        // Second call hits cache without touching network.
        let cached = downloader
            .ensure_downloaded(&cache, canary, &cancel, |_| {
                panic!("cached model should not emit download progress");
            })
            .await
            .unwrap();
        assert_eq!(cached, installed);
    }

    #[tokio::test]
    async fn downloads_nested_subdirectory_model_files_atomically() {
        let dir = tempfile::tempdir().unwrap();
        let cache = ModelCache::new(dir.path().join("models"), None);
        let qwen3 = resolve_model_spec(Some("qwen3-asr-0.6b")).unwrap();

        let base_url = spawn_file_server(vec![
            ("conv_frontend.onnx", vec![1_u8; 64]),
            ("encoder.int8.onnx", vec![2_u8; 128]),
            ("decoder.int8.onnx", vec![3_u8; 256]),
            ("tokenizer/merges.txt", b"a b\n".to_vec()),
            ("tokenizer/tokenizer_config.json", b"{}".to_vec()),
            ("tokenizer/vocab.json", b"{\"a\":0}".to_vec()),
        ])
        .await;

        let downloader = ModelDownloader::with_base_url(base_url).unwrap();
        let cancel = AtomicBool::new(false);
        let installed = downloader
            .ensure_downloaded(&cache, qwen3, &cancel, |_| {})
            .await
            .unwrap();

        assert_eq!(installed.source, ModelInstallSource::PulseScribeCache);
        assert_eq!(installed.total_bytes, 64 + 128 + 256 + 4 + 2 + 7);
        assert!(installed.file_path("tokenizer/vocab.json").is_file());
        assert_eq!(cache.find_installed(qwen3), Some(installed));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn download_rejects_symlinked_subdirectory_without_writing_outside_cache() {
        let dir = tempfile::tempdir().unwrap();
        let cache = ModelCache::new(dir.path().join("models"), None);
        let qwen3 = resolve_model_spec(Some("qwen3-asr-0.6b")).unwrap();

        let external = dir.path().join("external_target");
        std::fs::create_dir_all(&external).unwrap();
        let model_dir = cache.model_dir(qwen3);
        std::fs::create_dir_all(&model_dir).unwrap();
        std::os::unix::fs::symlink(&external, model_dir.join("tokenizer")).unwrap();

        let base_url = spawn_file_server(vec![
            ("conv_frontend.onnx", vec![1_u8; 64]),
            ("encoder.int8.onnx", vec![2_u8; 128]),
            ("decoder.int8.onnx", vec![3_u8; 256]),
            ("tokenizer/merges.txt", b"a b\n".to_vec()),
            ("tokenizer/tokenizer_config.json", b"{}".to_vec()),
            ("tokenizer/vocab.json", b"{\"a\":0}".to_vec()),
        ])
        .await;

        let downloader = ModelDownloader::with_base_url(base_url).unwrap();
        let cancel = AtomicBool::new(false);
        let err = downloader
            .ensure_downloaded(&cache, qwen3, &cancel, |_| {})
            .await
            .unwrap_err();
        assert!(matches!(err, LocalAsrError::Download(_)));
        assert_eq!(std::fs::read_dir(&external).unwrap().count(), 0);
    }

    #[tokio::test]
    async fn honors_pre_cancelled_and_final_callback_cancel_without_promoting_or_leaking_parts() {
        let dir = tempfile::tempdir().unwrap();
        let cache = ModelCache::new(dir.path().join("models"), None);
        let tiny = resolve_model_spec(Some("tiny")).unwrap();

        // 1. Pre-cancelled.
        let downloader = ModelDownloader::with_base_url("http://127.0.0.1:1").unwrap();
        let pre_cancel = AtomicBool::new(true);
        let err = downloader
            .ensure_downloaded(&cache, tiny, &pre_cancel, |_| {})
            .await
            .unwrap_err();
        assert!(err.is_cancelled());

        // 2. Cancelled inside final progress callback -> must NOT promote `.part` or leave leftovers.
        let base_url = spawn_file_server(vec![("ggml-tiny.bin", vec![9_u8; 2048])]).await;
        let downloader = ModelDownloader::with_base_url(base_url).unwrap();
        let cancel = Arc::new(AtomicBool::new(false));
        let cancel_cb = Arc::clone(&cancel);

        let err = downloader
            .ensure_downloaded(&cache, tiny, &cancel, move |p| {
                if p.bytes_downloaded > 0 {
                    cancel_cb.store(true, Ordering::Release);
                }
            })
            .await
            .unwrap_err();
        assert!(err.is_cancelled());
        assert!(cache.find_installed(tiny).is_none());

        let leftovers: Vec<_> = std::fs::read_dir(cache.model_dir(tiny))
            .unwrap()
            .filter_map(Result::ok)
            .collect();
        assert!(
            leftovers.is_empty(),
            "expected no promoted or .part files after cancel, found {leftovers:?}"
        );
    }

    #[tokio::test]
    async fn concurrent_waiter_receives_peer_progress_without_starting_second_transfer() {
        let dir = tempfile::tempdir().unwrap();
        let cache = ModelCache::new(dir.path().join("models"), None);
        let tiny = resolve_model_spec(Some("tiny")).unwrap();

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let request_count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let request_count_srv = Arc::clone(&request_count);
        let first_req_started = Arc::new(tokio::sync::Notify::new());
        let first_req_notify = Arc::clone(&first_req_started);
        let release_second_chunk = Arc::new(tokio::sync::Notify::new());
        let release_srv = Arc::clone(&release_second_chunk);

        let server = tokio::spawn(async move {
            let Ok((mut socket, _)) = listener.accept().await else {
                return;
            };
            request_count_srv.fetch_add(1, Ordering::SeqCst);
            let mut req_buf = [0_u8; 4096];
            let _ = socket.read(&mut req_buf).await;
            let chunk1 = vec![7_u8; 64 * 1024];
            let chunk2 = vec![8_u8; 64 * 1024];
            let header = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                chunk1.len() + chunk2.len()
            );
            let _ = socket.write_all(header.as_bytes()).await;
            let _ = socket.write_all(&chunk1).await;
            let _ = socket.flush().await;
            first_req_notify.notify_one();
            release_srv.notified().await;
            let _ = socket.write_all(&chunk2).await;
            let _ = socket.shutdown().await;
        });

        let downloader = ModelDownloader::with_base_url(format!("http://{addr}")).unwrap();
        let cancel1 = Arc::new(AtomicBool::new(false));
        let cancel2 = Arc::new(AtomicBool::new(false));

        let owner_started = Arc::new(AtomicBool::new(false));
        let owner_started_cb = Arc::clone(&owner_started);
        let dl1 = downloader.clone();
        let cache1 = cache.clone();
        let c1 = Arc::clone(&cancel1);
        let task1 = tokio::spawn(async move {
            dl1.ensure_downloaded_observing(
                &cache1,
                tiny,
                &c1,
                move || {
                    owner_started_cb.store(true, Ordering::Release);
                },
                |_p, from_peer| {
                    assert!(!from_peer, "owner must receive from_peer == false");
                },
            )
            .await
        });

        first_req_started.notified().await;

        let waiter_started = Arc::new(AtomicBool::new(false));
        let waiter_started_cb = Arc::clone(&waiter_started);
        let peer_ticks = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let peer_ticks_cb = Arc::clone(&peer_ticks);
        let dl2 = downloader.clone();
        let cache2 = cache.clone();
        let c2 = Arc::clone(&cancel2);
        let task2 = tokio::spawn(async move {
            dl2.ensure_downloaded_observing(
                &cache2,
                tiny,
                &c2,
                move || {
                    waiter_started_cb.store(true, Ordering::Release);
                },
                |_p, from_peer| {
                    assert!(from_peer, "waiter must receive from_peer == true");
                    peer_ticks_cb.fetch_add(1, Ordering::SeqCst);
                },
            )
            .await
        });

        // Wait until task2 has subscribed to the slot's progress broadcast channel.
        let slot = downloader.slot_for(cache.models_dir(), tiny.id);
        tokio::time::timeout(Duration::from_secs(2), async {
            while slot.progress_tx.receiver_count() == 0 {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();

        release_second_chunk.notify_one();

        let (res1, res2) = tokio::join!(task1, task2);
        let installed1 = res1.unwrap().unwrap();
        let installed2 = res2.unwrap().unwrap();
        assert_eq!(installed1, installed2);
        assert_eq!(request_count.load(Ordering::SeqCst), 1);
        assert!(owner_started.load(Ordering::Acquire));
        assert!(
            !waiter_started.load(Ordering::Acquire),
            "peer waiter should reuse completed install without starting a second transfer"
        );
        assert!(
            peer_ticks.load(Ordering::SeqCst) >= 1,
            "peer waiter should receive forwarded progress ticks while waiting on the slot lock"
        );
        let _ = server.await;
    }

    #[tokio::test]
    async fn refreshes_stale_parakeet_ultra_without_marker_and_writes_revision_marker() {
        let dir = tempfile::tempdir().unwrap();
        let cache = ModelCache::new(dir.path().join("models"), None);
        let ultra = resolve_model_spec(Some("parakeet-ultra")).unwrap();

        // Simulate a stale installation without a revision marker (including obsolete ONNX files
        // from a prior backend that must be deleted when migrating to CoreML).
        let model_dir = cache.model_dir(ultra);
        std::fs::create_dir_all(&model_dir).unwrap();
        std::fs::write(
            model_dir.join("obsolete-legacy-encoder.int8.onnx"),
            b"old-onnx",
        )
        .unwrap();
        for &file in ultra.files {
            let path = model_dir.join(file);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).unwrap();
            }
            std::fs::write(path, b"old-stale-weights").unwrap();
        }
        assert!(cache.find_installed(ultra).is_none());

        let served: Vec<(&'static str, Vec<u8>)> = ultra
            .files
            .iter()
            .map(|&f| (f, format!("fresh:{f}").into_bytes()))
            .collect();
        let base_url = spawn_file_server(served).await;

        let downloader = ModelDownloader::with_base_url(base_url).unwrap();
        let cancel = AtomicBool::new(false);
        let installed = downloader
            .ensure_downloaded(&cache, ultra, &cancel, |_| {})
            .await
            .unwrap();

        assert!(
            !model_dir.join("obsolete-legacy-encoder.int8.onnx").exists(),
            "obsolete weights from previous backend revision must be deleted on migration"
        );

        let first_file = ultra.files[0];
        assert_eq!(
            std::fs::read(installed.file_path(first_file)).unwrap(),
            format!("fresh:{first_file}").into_bytes()
        );
        assert_eq!(
            read_regular_marker(&model_dir.join(REVISION_MARKER_FILE)).as_deref(),
            Some(ultra.revision_key().as_str())
        );
        assert!(!model_dir.join(REVISION_PENDING_FILE).exists());
        assert_eq!(cache.find_installed(ultra), Some(installed));
    }

    #[test]
    fn sweep_orphan_part_files_removes_same_pid_and_expired_parts_while_preserving_active_and_symlinks(
    ) {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("parakeet-ultra");
        let nested = target.join("Encoder.mlmodelc").join("weights");
        std::fs::create_dir_all(&nested).unwrap();

        let current_pid = 42_000_u32;
        let other_pid = 99_999_u32;

        // Regular model files and markers must never be removed.
        let model_file = target.join("encoder.int8.onnx");
        let nested_model = nested.join("weight.bin");
        let marker = target.join(REVISION_MARKER_FILE);
        std::fs::write(&model_file, b"model").unwrap();
        std::fs::write(&nested_model, b"weights").unwrap();
        std::fs::write(&marker, b"rev\n").unwrap();

        // Same-PID stale `.part` files (top-level, nested subdir, and marker temp) must be removed.
        let own_top = target.join(format!(".encoder.int8.onnx.part.{current_pid}.0"));
        let own_nested = nested.join(format!(".weight.bin.part.{current_pid}.1"));
        let own_marker = target.join(format!("..pulsescribe-revision.part.{current_pid}.2"));
        std::fs::write(&own_top, b"stale-top").unwrap();
        std::fs::write(&own_nested, b"stale-nested").unwrap();
        std::fs::write(&own_marker, b"stale-marker").unwrap();

        // Other-PID `.part` file: preserved while recent, removed once older than 1 hour.
        let other_part = nested.join(format!(".weight.bin.part.{other_pid}.7"));
        std::fs::write(&other_part, b"active-other-proc").unwrap();
        let other_mtime = std::fs::symlink_metadata(&other_part)
            .unwrap()
            .modified()
            .unwrap();

        #[cfg(unix)]
        let (part_symlink, external_part, symlink_root, external_root_part) = {
            let external = dir.path().join("external");
            std::fs::create_dir_all(&external).unwrap();
            let external_target = external.join("real.bin");
            std::fs::write(&external_target, b"keep-me").unwrap();
            let external_part = external.join(format!(".keep.part.{current_pid}.3"));
            std::fs::write(&external_part, b"keep-external-part").unwrap();

            // Symlink named like a same-PID `.part` file inside `target`.
            let part_symlink = target.join(format!(".linked.bin.part.{current_pid}.4"));
            std::os::unix::fs::symlink(&external_target, &part_symlink).unwrap();
            // Symlinked subdirectory inside `target` pointing outside.
            std::os::unix::fs::symlink(&external, target.join("linked_dir")).unwrap();

            // Symlinked root passed directly to `sweep_orphan_part_files`.
            let external_root = dir.path().join("external_root");
            std::fs::create_dir_all(&external_root).unwrap();
            let external_root_part = external_root.join(format!(".root.part.{current_pid}.5"));
            std::fs::write(&external_root_part, b"keep-root-part").unwrap();
            let symlink_root = dir.path().join("symlink_root");
            std::os::unix::fs::symlink(&external_root, &symlink_root).unwrap();

            (
                part_symlink,
                external_part,
                symlink_root,
                external_root_part,
            )
        };

        // Pass 1: recent timestamp (60 s after creation) removes same-PID orphans only.
        let recent_now = other_mtime + Duration::from_secs(60);
        let removed_recent =
            sweep_orphan_part_files_with(&target, current_pid, recent_now, |_| false, |_| false);
        assert_eq!(removed_recent, 3);
        assert!(!own_top.exists());
        assert!(!own_nested.exists());
        assert!(!own_marker.exists());
        assert!(other_part.exists(), "recent other-PID .part must be kept");
        assert!(model_file.exists());
        assert!(nested_model.exists());
        assert!(marker.exists());

        #[cfg(unix)]
        {
            assert!(
                std::fs::symlink_metadata(&part_symlink).is_ok(),
                "symlinks named like .part files must not be deleted"
            );
            assert!(
                external_part.exists(),
                "files behind symlinked subdirectories must never be touched"
            );
            assert_eq!(
                sweep_orphan_part_files_with(
                    &symlink_root,
                    current_pid,
                    recent_now,
                    |_| false,
                    |_| false,
                ),
                0
            );
            assert!(
                external_root_part.exists(),
                "symlinked root directory must not be traversed"
            );
        }

        // Pass 2: expired timestamp (> 1 hour after mtime) removes dead other-PID orphan too.
        let expired_now = other_mtime + ORPHAN_PART_MAX_AGE + Duration::from_secs(1);
        let removed_expired =
            sweep_orphan_part_files_with(&target, current_pid, expired_now, |_| false, |_| false);
        assert_eq!(removed_expired, 1);
        assert!(
            !other_part.exists(),
            "other-PID .part older than 1 hour from dead PID must be removed"
        );
        assert!(model_file.exists());
        assert!(nested_model.exists());
        assert!(marker.exists());
    }

    #[test]
    fn sweep_preserves_live_same_pid_guard_and_alive_other_pid_parts() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("canary-1b-v2");
        std::fs::create_dir_all(&target).unwrap();

        let current_pid = std::process::id();
        assert!(!is_pid_alive(0));
        assert!(is_pid_alive(current_pid));

        // 1. Same-PID active seq held by a live `PartFileGuard` must NOT be deleted, while an
        // inactive same-PID seq IS deleted.
        let active_seq = PART_FILE_SEQ.fetch_add(1, Ordering::Relaxed);
        let stale_seq = PART_FILE_SEQ.fetch_add(1, Ordering::Relaxed);
        let active_part = target.join(format!(
            ".encoder.int8.onnx.part.{current_pid}.{active_seq}"
        ));
        let stale_part = target.join(format!(".decoder.int8.onnx.part.{current_pid}.{stale_seq}"));
        let mut active_guard = PartFileGuard::new(active_part.clone(), active_seq);
        std::fs::write(&active_part, b"in-flight-from-other-downloader").unwrap();
        std::fs::write(&stale_part, b"aborted-same-pid").unwrap();
        assert!(is_part_seq_active(active_seq));
        assert!(!is_part_seq_active(stale_seq));

        let now = SystemTime::now();
        let removed = sweep_orphan_part_files(&target, current_pid, now);
        assert_eq!(removed, 1);
        assert!(
            active_part.exists(),
            "live PartFileGuard .part file must be preserved across ModelDownloader instances"
        );
        assert!(
            !stale_part.exists(),
            "inactive same-PID .part file must be removed"
        );

        active_guard.disarm();
        assert!(
            !is_part_seq_active(active_seq),
            "disarming PartFileGuard must release its active seq"
        );
        // Once disarmed, a leftover file with that seq is eligible for cleanup.
        assert_eq!(sweep_orphan_part_files(&target, current_pid, now), 1);
        assert!(!active_part.exists());

        // 2. Other-PID old (> 1h) file with alive PID is preserved, while dead PID is deleted.
        let alive_other_pid = current_pid.wrapping_add(1).max(1);
        let dead_other_pid = current_pid.wrapping_add(2).max(2);
        let alive_part = target.join(format!(".tokens.txt.part.{alive_other_pid}.1"));
        let dead_part = target.join(format!(".tokens.txt.part.{dead_other_pid}.2"));
        std::fs::write(&alive_part, b"slow-live-process").unwrap();
        std::fs::write(&dead_part, b"crashed-process").unwrap();
        let mtime = std::fs::symlink_metadata(&alive_part)
            .unwrap()
            .modified()
            .unwrap();
        let expired_now = mtime + ORPHAN_PART_MAX_AGE + Duration::from_secs(1);

        let removed_other = sweep_orphan_part_files_with(
            &target,
            current_pid,
            expired_now,
            is_part_seq_active,
            |pid| pid == alive_other_pid,
        );
        assert_eq!(removed_other, 1);
        assert!(
            alive_part.exists(),
            "expired .part file whose creator PID is still alive must be preserved"
        );
        assert!(
            !dead_part.exists(),
            "expired .part file whose creator PID is dead must be removed"
        );
    }

    #[tokio::test]
    async fn ensure_downloaded_sweeps_orphaned_part_files_on_cache_hit_and_resume() {
        let dir = tempfile::tempdir().unwrap();
        let cache = ModelCache::new(dir.path().join("models"), None);
        let tiny = resolve_model_spec(Some("tiny")).unwrap();
        let model_dir = cache.model_dir(tiny);
        std::fs::create_dir_all(&model_dir).unwrap();

        let pid = std::process::id();

        // 1. Cache-hit path sweeps same-PID orphan inside managed directory.
        std::fs::write(model_dir.join("ggml-tiny.bin"), b"weights").unwrap();
        std::fs::write(
            model_dir.join(REVISION_MARKER_FILE),
            format!("{}\n", tiny.revision_key()),
        )
        .unwrap();
        let cached_orphan = model_dir.join(format!(".ggml-tiny.bin.part.{pid}.999001"));
        std::fs::write(&cached_orphan, b"aborted-chunk").unwrap();

        let downloader = ModelDownloader::with_base_url("http://127.0.0.1:1").unwrap();
        let cancel = AtomicBool::new(false);
        let installed = downloader
            .ensure_downloaded(&cache, tiny, &cancel, |_| {})
            .await
            .unwrap();
        assert_eq!(installed.source, ModelInstallSource::PulseScribeCache);
        assert!(
            !cached_orphan.exists(),
            "orphan .part file should be cleaned on managed cache hit"
        );

        // 2. Resume path (`pending_matches`) sweeps same-PID orphan before downloading.
        std::fs::remove_file(model_dir.join("ggml-tiny.bin")).unwrap();
        std::fs::remove_file(model_dir.join(REVISION_MARKER_FILE)).unwrap();
        std::fs::write(
            model_dir.join(REVISION_PENDING_FILE),
            format!("{}\n", tiny.revision_key()),
        )
        .unwrap();
        let resume_orphan = model_dir.join(format!(".ggml-tiny.bin.part.{pid}.999002"));
        std::fs::write(&resume_orphan, b"aborted-resume-chunk").unwrap();

        let base_url = spawn_file_server(vec![("ggml-tiny.bin", vec![5_u8; 512])]).await;
        let downloader = ModelDownloader::with_base_url(base_url).unwrap();
        let installed = downloader
            .ensure_downloaded(&cache, tiny, &cancel, |_| {})
            .await
            .unwrap();
        assert_eq!(installed.total_bytes, 512);
        assert!(
            !resume_orphan.exists(),
            "orphan .part file should be cleaned during download resume"
        );
    }
}
