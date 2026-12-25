use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use pulsescribe_core::lock_unpoisoned;
use pulsescribe_local_asr::{resolve_model_spec, DownloadProgress, LocalAsrError};
use tokio::task::JoinHandle;

use crate::config::{DaemonConfig, DaemonMode, LocalPreviewMode};

use super::local::LocalPreloadObserver;
use super::{LiveBackendState, LiveDictationBackend};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct LocalPreloadKey {
    model: Option<String>,
    language: Option<String>,
}

impl LocalPreloadKey {
    fn from_config(config: &DaemonConfig) -> Self {
        let model = config
            .model
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        let language = config
            .language
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        Self { model, language }
    }

    fn matches_catalog_id(&self, model_id: &str) -> bool {
        if resolve_model_spec(self.model.as_deref()).is_some_and(|spec| spec.id == model_id) {
            return true;
        }
        self.model
            .as_deref()
            .is_some_and(|raw| raw.eq_ignore_ascii_case(model_id))
    }
}

pub(super) struct DetachedPreload {
    key: LocalPreloadKey,
    pub(super) handle: JoinHandle<()>,
}

#[derive(Default)]
pub(super) struct LocalPreloadState {
    pub(super) shutting_down: bool,
    pub(super) generation: u64,
    pub(super) desired: Option<LocalPreloadKey>,
    pub(super) ready: bool,
    pub(super) cancel_flag: Option<Arc<AtomicBool>>,
    pub(super) task: Option<JoinHandle<()>>,
    pub(super) superseded: Vec<DetachedPreload>,
    pub(super) downloading_model_id: Option<String>,
    pub(super) dictation_download: Option<(u64, String, Arc<AtomicBool>)>,
    pub(super) loading_generation: Option<u64>,
    pub(super) observer: Option<Arc<dyn LocalPreloadObserver>>,
}

impl LocalPreloadState {
    fn stash_superseded(&mut self, key: Option<LocalPreloadKey>, handle: Option<JoinHandle<()>>) {
        self.superseded.retain(|entry| !entry.handle.is_finished());
        if let (Some(key), Some(handle)) = (key, handle) {
            if !handle.is_finished() {
                self.superseded.push(DetachedPreload { key, handle });
            }
        }
    }
}

impl LiveDictationBackend {
    /// Register an observer receiving overlay loading status and model download progress updates
    /// from background local ASR auto-download/preloading.
    pub fn set_local_preload_observer(&self, observer: Arc<dyn LocalPreloadObserver>) {
        let mut preload = lock_unpoisoned(&self.inner.local_preload);
        preload.observer = Some(observer);
    }

    /// Return the catalog model ID currently being downloaded automatically (by background preload
    /// or an active on-demand dictation download).
    pub fn active_local_download_model_id(&self) -> Option<String> {
        let preload = lock_unpoisoned(&self.inner.local_preload);
        preload.downloading_model_id.clone().or_else(|| {
            preload
                .dictation_download
                .as_ref()
                .map(|(_, id, _)| id.clone())
        })
    }

    /// Cancel an active automatic local model download/preload targeting `model_id` (e.g., when
    /// the user clicks Cancel in Settings → Local Models). Returns `true` if a matching task was active.
    pub fn cancel_local_preload_if_matching(&self, model_id: &str) -> bool {
        let _emit_guard = lock_unpoisoned(&self.inner.loading_emit_lock);
        let (cancelled, clear_observer) = {
            let mut preload = lock_unpoisoned(&self.inner.local_preload);
            let cancelled_dictation =
                if let Some((_, ref dl_id, ref dl_cancel)) = preload.dictation_download {
                    if dl_id == model_id {
                        dl_cancel.store(true, Ordering::Release);
                        true
                    } else {
                        false
                    }
                } else {
                    false
                };
            let matches_dl = preload.downloading_model_id.as_deref() == Some(model_id);
            let matches_desired = preload
                .desired
                .as_ref()
                .is_some_and(|key| key.matches_catalog_id(model_id));
            let active = preload.task.as_ref().is_some_and(|h| !h.is_finished());
            if !(active && (matches_dl || matches_desired)) {
                (cancelled_dictation, None)
            } else {
                preload.generation = preload.generation.wrapping_add(1);
                let prev_key = preload.desired.take();
                preload.ready = false;
                preload.downloading_model_id = None;
                if let Some(cancel) = preload.cancel_flag.take() {
                    cancel.store(true, Ordering::Release);
                }
                let prev_task = preload.task.take();
                preload.stash_superseded(prev_key, prev_task);
                let clear_obs = preload
                    .loading_generation
                    .take()
                    .and_then(|_| preload.observer.clone());
                (true, clear_obs)
            }
        };
        if let Some(observer) = clear_observer {
            observer.on_loading_status(None);
        }
        cancelled
    }

    /// Synchronize background local ASR model auto-download & preloading with `config`
    /// (non-blocking, coalesced).
    ///
    /// - In [`DaemonMode::Local`]: if the configured curated offline model is not yet cached and
    ///   its runtime is compiled in, automatically downloads it with `AppState::Loading` progress
    ///   updates before warming it in RAM; releases any cached Nemotron streaming preview when
    ///   `config.streaming` is disabled.
    /// - In cloud modes: cancels any in-flight download/preload and unloads cached local weights.
    pub fn sync_local_preload_state(&self, config: &DaemonConfig) {
        let Some(local) = self.inner.local_transcriber.clone() else {
            return;
        };
        if *self.inner.shutdown_tx.borrow() {
            return;
        }
        if !config.uses_transcription() || config.mode != DaemonMode::Local {
            self.unload_local_model();
            return;
        }
        if config.local_preview != LocalPreviewMode::Streaming {
            local.unload_streaming_preview();
        }

        let key = LocalPreloadKey::from_config(config);
        let mut preload = lock_unpoisoned(&self.inner.local_preload);
        if preload.shutting_down {
            return;
        }
        if preload.desired.as_ref() == Some(&key)
            && (preload.ready || preload.task.as_ref().is_some_and(|h| !h.is_finished()))
        {
            return;
        }
        if let Some(prev_cancel) = preload.cancel_flag.take() {
            prev_cancel.store(true, Ordering::Release);
        }
        let prev_key = preload.desired.take();
        let prev_task = preload.task.take();
        preload.stash_superseded(prev_key, prev_task);
        preload.downloading_model_id = None;

        preload.generation = preload.generation.wrapping_add(1);
        let my_gen = preload.generation;
        if preload.loading_generation.is_some() {
            // Transfer loading-overlay ownership to `my_gen` so the replacement task either
            // updates it smoothly for a new download or clears it immediately if already cached.
            preload.loading_generation = Some(my_gen);
        }
        let cancel_flag = Arc::new(AtomicBool::new(false));
        preload.desired = Some(key.clone());
        preload.ready = false;
        preload.cancel_flag = Some(Arc::clone(&cancel_flag));

        let state_for_task = Arc::clone(&self.inner);
        let model = key.model.clone();
        let language = key.language.clone();
        let cancel_for_task = Arc::clone(&cancel_flag);
        // Spawn and store `preload.task` under the same `local_preload` lock so concurrent
        // coalescing, `unload_local_model_if_matching`, and `shutdown()` always observe the task.
        let task = tokio::spawn(async move {
            let model_for_log = model.clone();

            // 1. Auto-download missing curated offline models before loading weights.
            let local_for_probe = Arc::clone(&local);
            let model_for_probe = model.clone();
            let probe_res = tokio::task::spawn_blocking(move || {
                local_for_probe.missing_download_spec(model_for_probe.as_deref())
            })
            .await;

            let missing_spec = match probe_res {
                Ok(Ok(spec)) => spec,
                Ok(Err(err)) => {
                    clear_loading_for_gen(&state_for_task, my_gen);
                    tracing::debug!(
                        model = model_for_log.as_deref().unwrap_or("default"),
                        error = ?err,
                        "local ASR preload skipped (runtime unavailable or invalid model)"
                    );
                    return;
                }
                Err(join_err) => {
                    clear_loading_for_gen(&state_for_task, my_gen);
                    tracing::warn!(error = %join_err, "local ASR cache probe task panicked");
                    return;
                }
            };

            let mut downloaded_now = false;
            if let Some(spec) = missing_spec {
                if let Some((cache, downloader)) = local.auto_downloader() {
                    if cancel_for_task.load(Ordering::Acquire) {
                        clear_loading_for_gen(&state_for_task, my_gen);
                        return;
                    }
                    publish_loading_for_gen(
                        &state_for_task,
                        my_gen,
                        &cancel_for_task,
                        format!("Downloading {}", spec.id),
                    );
                    tracing::info!(
                        model = spec.id,
                        "local ASR model not cached yet; downloading automatically"
                    );

                    let mut last_label = format!("Downloading {}", spec.id);
                    let owned_transfer = Arc::new(AtomicBool::new(false));
                    let owned_start = Arc::clone(&owned_transfer);
                    let state_start = Arc::clone(&state_for_task);
                    let state_cb = Arc::clone(&state_for_task);
                    let cancel_cb = Arc::clone(&cancel_for_task);
                    let dl_res = downloader
                        .ensure_downloaded_observing(
                            &cache,
                            spec,
                            &cancel_for_task,
                            move || {
                                owned_start.store(true, Ordering::Release);
                                set_downloading_model_for_gen(&state_start, my_gen, Some(spec.id));
                            },
                            |progress, from_peer| {
                                let label = format_model_download_status(spec.id, &progress);
                                if label != last_label {
                                    last_label = label.clone();
                                    publish_loading_for_gen(&state_cb, my_gen, &cancel_cb, label);
                                }
                                if !from_peer {
                                    notify_download_progress(&state_cb, my_gen, progress);
                                }
                            },
                        )
                        .await;

                    let was_owner = owned_transfer.load(Ordering::Acquire);
                    match dl_res {
                        Ok(_) => {
                            downloaded_now = true;
                            if was_owner {
                                finish_preload_download(&state_for_task, my_gen, spec.id, Ok(()));
                            }
                            publish_loading_for_gen(
                                &state_for_task,
                                my_gen,
                                &cancel_for_task,
                                format!("Loading {}", spec.id),
                            );
                        }
                        Err(LocalAsrError::Cancelled) => {
                            if was_owner {
                                finish_preload_download(&state_for_task, my_gen, spec.id, Err(""));
                            }
                            clear_loading_for_gen(&state_for_task, my_gen);
                            return;
                        }
                        Err(err) => {
                            let msg = err.to_string();
                            tracing::warn!(
                                model = spec.id,
                                error = %msg,
                                "automatic local ASR model download failed"
                            );
                            if was_owner {
                                finish_preload_download(
                                    &state_for_task,
                                    my_gen,
                                    spec.id,
                                    Err(&msg),
                                );
                            }
                            clear_loading_for_gen(&state_for_task, my_gen);
                            return;
                        }
                    }
                }
            }

            if !downloaded_now {
                clear_loading_for_gen(&state_for_task, my_gen);
            }
            if cancel_for_task.load(Ordering::Acquire) {
                clear_loading_for_gen(&state_for_task, my_gen);
                return;
            }

            // 2. Load the offline model into RAM.
            let cancel_for_blocking = Arc::clone(&cancel_for_task);
            let res = tokio::task::spawn_blocking(move || {
                local.preload(model.as_deref(), language.as_deref(), &cancel_for_blocking)
            })
            .await;

            clear_loading_for_gen(&state_for_task, my_gen);

            match res {
                Ok(Ok(true)) => {
                    let observer = {
                        let mut preload = lock_unpoisoned(&state_for_task.local_preload);
                        if !preload.shutting_down
                            && preload.generation == my_gen
                            && !cancel_for_task.load(Ordering::Acquire)
                        {
                            preload.ready = true;
                            tracing::info!(
                                model = model_for_log.as_deref().unwrap_or("default"),
                                "local ASR model preloaded"
                            );
                            preload.observer.clone()
                        } else {
                            None
                        }
                    };
                    if let Some(observer) = observer {
                        observer.on_preload_ready(model_for_log.as_deref());
                    }
                }
                Ok(Ok(false)) => {
                    tracing::debug!(
                        model = model_for_log.as_deref().unwrap_or("default"),
                        "local ASR preload skipped (not downloaded, runtime unavailable, or cancelled)"
                    );
                }
                Ok(Err(err)) => {
                    tracing::warn!(
                        model = model_for_log.as_deref().unwrap_or("default"),
                        error = ?err,
                        "local ASR preload failed"
                    );
                }
                Err(join_err) => {
                    tracing::warn!(error = %join_err, "local ASR preload task panicked");
                }
            }
        });
        preload.task = Some(task);
    }

    /// Cancel any in-flight local download/preload and release cached local ASR models
    /// (offline + streaming) from RAM (e.g., after switching away from local mode or clicking Unload).
    pub fn unload_local_model(&self) {
        {
            let _emit_guard = lock_unpoisoned(&self.inner.loading_emit_lock);
            let clear_observer = {
                let mut preload = lock_unpoisoned(&self.inner.local_preload);
                preload.generation = preload.generation.wrapping_add(1);
                let prev_key = preload.desired.take();
                preload.ready = false;
                preload.downloading_model_id = None;
                if let Some(cancel) = preload.cancel_flag.take() {
                    cancel.store(true, Ordering::Release);
                }
                let prev_task = preload.task.take();
                preload.stash_superseded(prev_key, prev_task);
                preload
                    .loading_generation
                    .take()
                    .and_then(|_| preload.observer.clone())
            };
            if let Some(observer) = clear_observer {
                observer.on_loading_status(None);
            }
        }
        if let Some(local) = &self.inner.local_transcriber {
            local.unload();
        }
    }

    /// Release only the cached local streaming preview model (Nemotron) without evicting the
    /// active offline engine.
    pub fn unload_local_streaming_preview(&self) {
        if let Some(local) = &self.inner.local_transcriber {
            local.unload_streaming_preview();
        }
    }

    /// Cancel and await any active or superseded in-flight local download/preload targeting `model_id`,
    /// unloading cached weights when `model_id` was the active preload target (prevents Windows
    /// sharing violations when deleting model files without evicting an unrelated newer model).
    pub async fn unload_local_model_if_matching(&self, model_id: &str) -> bool {
        let (active_matched, superseded_matched, tasks_to_await) = {
            let _emit_guard = lock_unpoisoned(&self.inner.loading_emit_lock);
            let (active_matched, superseded_matched, tasks_to_await, clear_observer) = {
                let mut preload = lock_unpoisoned(&self.inner.local_preload);
                preload
                    .superseded
                    .retain(|entry| !entry.handle.is_finished());

                let mut tasks = Vec::new();
                let mut active_matched = false;
                let mut superseded_matched = false;
                let mut clear_observer = None;

                if let Some((_, ref dl_id, ref dl_cancel)) = preload.dictation_download {
                    if dl_id == model_id {
                        dl_cancel.store(true, Ordering::Release);
                    }
                }

                if preload
                    .desired
                    .as_ref()
                    .is_some_and(|key| key.matches_catalog_id(model_id))
                {
                    active_matched = true;
                    preload.generation = preload.generation.wrapping_add(1);
                    preload.desired = None;
                    preload.ready = false;
                    preload.downloading_model_id = None;
                    clear_observer = preload
                        .loading_generation
                        .take()
                        .and_then(|_| preload.observer.clone());
                    if let Some(cancel) = preload.cancel_flag.take() {
                        cancel.store(true, Ordering::Release);
                    }
                    if let Some(task) = preload.task.take() {
                        tasks.push(task);
                    }
                }

                let mut remaining = Vec::with_capacity(preload.superseded.len());
                for entry in std::mem::take(&mut preload.superseded) {
                    if entry.key.matches_catalog_id(model_id) {
                        superseded_matched = true;
                        tasks.push(entry.handle);
                    } else {
                        remaining.push(entry);
                    }
                }
                preload.superseded = remaining;

                (active_matched, superseded_matched, tasks, clear_observer)
            };
            if let Some(observer) = clear_observer {
                observer.on_loading_status(None);
            }
            (active_matched, superseded_matched, tasks_to_await)
        };
        for task in tasks_to_await {
            let _ = task.await;
        }
        if active_matched {
            if let Some(local) = &self.inner.local_transcriber {
                let local = Arc::clone(local);
                let _ = tokio::task::spawn_blocking(move || local.unload()).await;
            }
        }
        active_matched || superseded_matched
    }
}

pub(super) fn format_model_download_status(model_id: &str, progress: &DownloadProgress) -> String {
    let part = if progress.total_files > 1 {
        format!("{}/{}, ", progress.file_index, progress.total_files)
    } else {
        String::new()
    };
    if let Some(total) = progress.total_bytes.filter(|&t| t > 0) {
        let pct = progress
            .bytes_downloaded
            .saturating_mul(100)
            .checked_div(total)
            .unwrap_or(0)
            .min(100);
        format!("Downloading {model_id} ({part}{pct}%)")
    } else {
        let mb = progress.bytes_downloaded / (1024 * 1024);
        format!("Downloading {model_id} ({part}{mb} MB)")
    }
}

fn set_downloading_model_for_gen(state: &LiveBackendState, my_gen: u64, model_id: Option<&str>) {
    let _emit_guard = lock_unpoisoned(&state.loading_emit_lock);
    let mut preload = lock_unpoisoned(&state.local_preload);
    if preload.generation == my_gen {
        preload.downloading_model_id = model_id.map(ToOwned::to_owned);
    }
}

fn publish_loading_for_gen(
    state: &LiveBackendState,
    my_gen: u64,
    cancel_flag: &AtomicBool,
    detail: String,
) {
    let _emit_guard = lock_unpoisoned(&state.loading_emit_lock);
    let observer = {
        let mut preload = lock_unpoisoned(&state.local_preload);
        if preload.shutting_down
            || preload.generation != my_gen
            || cancel_flag.load(Ordering::Acquire)
        {
            None
        } else {
            preload.loading_generation = Some(my_gen);
            preload.observer.clone()
        }
    };
    if let Some(obs) = observer {
        obs.on_loading_status(Some(detail));
    }
}

fn clear_loading_for_gen(state: &LiveBackendState, my_gen: u64) {
    let _emit_guard = lock_unpoisoned(&state.loading_emit_lock);
    let observer = {
        let mut preload = lock_unpoisoned(&state.local_preload);
        if preload.loading_generation == Some(my_gen) {
            preload.loading_generation = None;
            preload.observer.clone()
        } else {
            None
        }
    };
    if let Some(obs) = observer {
        obs.on_loading_status(None);
    }
}

fn notify_download_progress(state: &LiveBackendState, my_gen: u64, progress: DownloadProgress) {
    let _emit_guard = lock_unpoisoned(&state.loading_emit_lock);
    let observer = {
        let preload = lock_unpoisoned(&state.local_preload);
        if preload.shutting_down || preload.generation != my_gen {
            None
        } else {
            preload.observer.clone()
        }
    };
    if let Some(obs) = observer {
        obs.on_download_progress(progress);
    }
}

fn finish_preload_download(
    state: &LiveBackendState,
    my_gen: u64,
    model_id: &str,
    result: Result<(), &str>,
) {
    let _emit_guard = lock_unpoisoned(&state.loading_emit_lock);
    let observer = {
        let mut preload = lock_unpoisoned(&state.local_preload);
        if preload.generation == my_gen {
            preload.downloading_model_id = None;
        }
        let same_model_restarted = preload.generation != my_gen
            && preload.downloading_model_id.as_deref() == Some(model_id);
        let dictation_same_model = preload
            .dictation_download
            .as_ref()
            .is_some_and(|(_, id, _)| id == model_id);
        if preload.shutting_down || same_model_restarted || dictation_same_model {
            // A newer preload generation or active dictation transfer is downloading the same
            // model; do not let a stale cancelled task clear its UI download state.
            None
        } else {
            preload.observer.clone()
        }
    };
    if let Some(obs) = observer {
        obs.on_download_finished(model_id, result);
    }
}

pub(super) fn start_dictation_download(
    state: &LiveBackendState,
    run_id: u64,
    model_id: &str,
    cancel_flag: Arc<AtomicBool>,
) {
    let _emit_guard = lock_unpoisoned(&state.loading_emit_lock);
    let mut preload = lock_unpoisoned(&state.local_preload);
    if !preload.shutting_down {
        preload.dictation_download = Some((run_id, model_id.to_owned(), cancel_flag));
    }
}

pub(super) fn notify_dictation_download_progress(
    state: &LiveBackendState,
    run_id: u64,
    progress: DownloadProgress,
) {
    let _emit_guard = lock_unpoisoned(&state.loading_emit_lock);
    let observer = {
        let preload = lock_unpoisoned(&state.local_preload);
        let matches = preload
            .dictation_download
            .as_ref()
            .is_some_and(|(id, _, _)| *id == run_id);
        if preload.shutting_down || !matches {
            None
        } else {
            preload.observer.clone()
        }
    };
    if let Some(obs) = observer {
        obs.on_download_progress(progress);
    }
}

pub(super) fn finish_dictation_download(
    state: &LiveBackendState,
    run_id: u64,
    model_id: &str,
    result: Result<(), &str>,
) {
    let _emit_guard = lock_unpoisoned(&state.loading_emit_lock);
    let observer = {
        let mut preload = lock_unpoisoned(&state.local_preload);
        if preload
            .dictation_download
            .as_ref()
            .is_some_and(|(id, _, _)| *id == run_id)
        {
            preload.dictation_download = None;
        }
        let preload_same_model = preload.downloading_model_id.as_deref() == Some(model_id);
        let newer_dictation_same_model = preload
            .dictation_download
            .as_ref()
            .is_some_and(|(_, id, _)| id == model_id);
        if preload.shutting_down || preload_same_model || newer_dictation_same_model {
            None
        } else {
            preload.observer.clone()
        }
    };
    if let Some(obs) = observer {
        obs.on_download_finished(model_id, result);
    }
}
