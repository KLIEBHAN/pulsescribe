//! PulseScribe native Tauri v2 desktop shell wiring `DaemonRuntime`, native 60 FPS overlay,
//! native system tray, lazy Settings/Onboarding WebView, and typed IPC commands.

mod changelog;
mod commands;
mod logging;
mod state;
mod tray;
mod update_install;
mod updates;
mod window;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use pulsescribe_core::overlay_style::OverlayAction;
use pulsescribe_core::paths::AppPaths;
use pulsescribe_core::{load_ui_language_pref, PreferencesStore};
use pulsescribe_daemon::{
    cleanup_orphaned_clipboard_audio_files, clipboard_audio_dir_for_config, DaemonConfig,
    DaemonEvent, DaemonHandle, DaemonPlatform, DaemonRuntime, DaemonRuntimeOptions,
    LiveDictationBackend, LocalPreloadObserver,
};
use pulsescribe_local_asr::{DownloadProgress, LocalAsrManager, ModelDownloader};
use pulsescribe_overlay::{OverlayCommand, OverlayHandle};
use pulsescribe_platform::{
    PermissionKind, PermissionsChecker, SingleInstanceGuard, SingleInstanceOutcome,
};
use tauri::{AppHandle, Manager, RunEvent};

use crate::state::DesktopState;
use crate::tray::TrayController;
use crate::update_install::UpdateController;
use crate::updates::UpdateStateSnapshot;
use crate::window::{
    emit_to_main_if_open, emit_to_transcribe_if_open, open_or_focus_window, DAEMON_EVENT,
    MODEL_DOWNLOAD_FINISHED_EVENT, MODEL_DOWNLOAD_PROGRESS_EVENT, TRANSCRIBE_CONTEXT_CHANGED_EVENT,
    UPDATE_STATE_EVENT,
};

const UPDATE_INITIAL_CHECK_DELAY: Duration = Duration::from_secs(15);
const UPDATE_CHECK_INTERVAL: Duration = Duration::from_secs(3600);
/// A check can fail because the network is not back yet, as right after a wake. It gets one retry.
const UPDATE_RETRY_DELAY: Duration = Duration::from_secs(120);
const UPDATE_POLL_STEP: Duration = Duration::from_secs(60);

/// Wait until `interval` has passed on the wall clock.
///
/// Timers stand still while the computer sleeps. Short steps notice the lost time after a wake.
async fn sleep_wall_clock(interval: Duration) {
    let start = SystemTime::now();
    // An error means the clock was set back. The next check starts a new interval.
    while let Some(left) = start.elapsed().ok().and_then(|e| interval.checked_sub(e)) {
        if left.is_zero() {
            return;
        }
        tokio::time::sleep(left.min(UPDATE_POLL_STEP)).await;
    }
}

/// Push an updater state transition to the native tray menu and open Settings WebView.
pub(crate) fn publish_update_state(app: &AppHandle, snapshot: UpdateStateSnapshot) {
    let tray_app = app.clone();
    let tray_snapshot = snapshot.clone();
    let _ = app.run_on_main_thread(move || {
        if let Some(tray) = tray_app.try_state::<Arc<TrayController>>() {
            tray.update_update_state(&tray_snapshot);
        }
    });
    emit_to_main_if_open(app, UPDATE_STATE_EVENT, &snapshot);
}

/// Build a callback forwarding every [`UpdateController`] state change to tray + WebView.
pub(crate) fn make_update_listener(
    app: AppHandle,
) -> Arc<dyn Fn(UpdateStateSnapshot) + Send + Sync> {
    Arc::new(move |snapshot| publish_update_state(&app, snapshot))
}

/// Spawn a non-blocking update check on Tauri's async runtime (used by tray menu actions).
pub(crate) fn spawn_update_check(app: AppHandle, manual: bool) {
    tauri::async_runtime::spawn(async move {
        let Some(state) = app.try_state::<DesktopState>() else {
            return;
        };
        let updater = Arc::clone(&state.updater);
        let listener = make_update_listener(app.clone());
        let _ = updater.run_check(manual, listener).await;
    });
}

struct DesktopPreloadObserver {
    daemon: DaemonHandle,
    app: AppHandle,
}

impl LocalPreloadObserver for DesktopPreloadObserver {
    fn on_loading_status(&self, detail: Option<String>) {
        match detail {
            Some(text) => self.daemon.set_loading(Some(text)),
            None => self.daemon.finish_loading(),
        }
    }

    fn on_download_progress(&self, progress: DownloadProgress) {
        emit_to_main_if_open(&self.app, MODEL_DOWNLOAD_PROGRESS_EVENT, &progress);
    }

    fn on_download_finished(&self, model_id: &str, result: Result<(), &str>) {
        let payload = match result {
            Ok(()) => serde_json::json!({
                "model_id": model_id,
                "ok": true,
                "error": serde_json::Value::Null
            }),
            Err("") => serde_json::json!({
                "model_id": model_id,
                "ok": false,
                "error": serde_json::Value::Null
            }),
            Err(err) => serde_json::json!({
                "model_id": model_id,
                "ok": false,
                "error": err
            }),
        };
        emit_to_main_if_open(&self.app, MODEL_DOWNLOAD_FINISHED_EVENT, &payload);
    }
}

/// Platform-native overlay owner kept alive for the lifetime of the desktop event loop.
enum NativeOverlayOwner {
    #[cfg(target_os = "macos")]
    MacOs(#[allow(dead_code)] pulsescribe_overlay::macos::MacOsOverlay),
    #[cfg(target_os = "windows")]
    Windows(#[allow(dead_code)] pulsescribe_overlay::windows::WindowsOverlay),
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    None,
}

fn spawn_native_overlay(
    app_handle: AppHandle,
    permissions: Arc<dyn PermissionsChecker>,
) -> (Option<NativeOverlayOwner>, OverlayHandle) {
    let on_action = move |action: OverlayAction| {
        // Only macOS has a privacy page to open; elsewhere PulseScribe's own settings help most.
        if cfg!(target_os = "macos") && action == OverlayAction::MicrophoneSettings {
            let _ = permissions.open_privacy_settings(PermissionKind::Microphone);
            return;
        }
        let handle = app_handle.clone();
        let _ = app_handle.run_on_main_thread(move || {
            let _ = open_or_focus_window(&handle, "general");
        });
    };

    #[cfg(target_os = "macos")]
    {
        match pulsescribe_overlay::macos::MacOsOverlay::new(on_action) {
            Ok((overlay, handle)) => (Some(NativeOverlayOwner::MacOs(overlay)), handle),
            Err(err) => {
                tracing::warn!(error = %err, "macOS overlay unavailable; falling back to noop");
                (None, OverlayHandle::noop())
            }
        }
    }

    #[cfg(target_os = "windows")]
    {
        match pulsescribe_overlay::windows::WindowsOverlay::spawn(on_action) {
            Ok((overlay, handle)) => (Some(NativeOverlayOwner::Windows(overlay)), handle),
            Err(err) => {
                tracing::warn!(error = %err, "Windows overlay unavailable; falling back to noop");
                (None, OverlayHandle::noop())
            }
        }
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = on_action;
        (Some(NativeOverlayOwner::None), OverlayHandle::noop())
    }
}

fn resolve_config_dir() -> Result<PathBuf, String> {
    if let Ok(explicit) = std::env::var("PULSESCRIBE_CONFIG_DIR") {
        let trimmed = explicit.trim();
        if !trimmed.is_empty() {
            return Ok(PathBuf::from(trimmed));
        }
    }
    AppPaths::default_user()
        .map(|paths| paths.config_dir().to_path_buf())
        .ok_or_else(|| "Could not determine user home directory for ~/.pulsescribe".to_owned())
}

/// Start the PulseScribe desktop application and return the process exit code.
pub fn run() -> i32 {
    let config_dir = match resolve_config_dir() {
        Ok(dir) => dir,
        Err(err) => {
            eprintln!("PulseScribe startup error: {err}");
            return 1;
        }
    };

    // Acquire the single-instance lock BEFORE opening the rotating log file so a second launch
    // never shares or rotates `pulsescribe.log` concurrently with the running primary instance.
    let mut instance_guard = match SingleInstanceGuard::acquire(&config_dir) {
        Ok(SingleInstanceOutcome::Acquired(guard)) => Some(guard),
        Ok(SingleInstanceOutcome::AlreadyRunning) => {
            eprintln!(
                "PulseScribe is already running for {}; activated existing instance",
                config_dir.display()
            );
            return 0;
        }
        Err(err) => {
            eprintln!("PulseScribe single-instance lock unavailable ({err}); continuing startup");
            None
        }
    };

    logging::init_desktop_logging(&config_dir);

    let tokio_rt = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(err) => {
            eprintln!("PulseScribe Tokio runtime error: {err}");
            return 1;
        }
    };

    let store = Arc::new(PreferencesStore::new(&config_dir));
    let initial_config = DaemonConfig::from_store_startup(&store);
    tracing::info!(
        version = env!("CARGO_PKG_VERSION"),
        recording_mode = initial_config.recording_mode.as_str(),
        mode = initial_config.mode.as_str(),
        "PulseScribe desktop starting"
    );
    let platform = DaemonPlatform::native(true);
    let active_clipboard_file =
        pulsescribe_core::lock_unpoisoned(platform.clipboard.as_ref()).read_file();
    let clip_dir = clipboard_audio_dir_for_config(&config_dir);
    match active_clipboard_file {
        Ok(preserve_path) => {
            let cleaned_orphans =
                cleanup_orphaned_clipboard_audio_files(&clip_dir, preserve_path.as_deref());
            if cleaned_orphans > 0 {
                tracing::info!(
                    removed = cleaned_orphans,
                    "cleaned up orphaned temporary clipboard audio files from previous run"
                );
            }
        }
        Err(err) => {
            tracing::debug!(
                error = %err,
                "skipping startup clipboard audio cleanup after clipboard read error"
            );
        }
    }
    let permissions = Arc::clone(&platform.permissions);
    let local_asr = LocalAsrManager::from_config_dir(&config_dir);
    let downloader = match ModelDownloader::new() {
        Ok(d) => d,
        Err(err) => {
            eprintln!("PulseScribe model downloader error: {err}");
            return 1;
        }
    };
    let updater = Arc::new(UpdateController::new(env!("CARGO_PKG_VERSION")));

    let backend = match LiveDictationBackend::with_local_asr_and_downloader(
        &config_dir,
        Arc::clone(&permissions),
        local_asr.clone(),
        downloader.clone(),
    ) {
        Ok(b) => b,
        Err(err) => {
            eprintln!("PulseScribe dictation backend error: {err}");
            return 1;
        }
    };

    let daemon_runtime = tokio_rt.block_on(async {
        backend.sync_deepgram_warm_state(&initial_config).await;
        DaemonRuntime::spawn(
            Arc::clone(&store),
            initial_config,
            platform,
            Arc::new(backend.clone()),
            DaemonRuntimeOptions {
                defer_hotkey_registration: cfg!(target_os = "macos"),
                ..DaemonRuntimeOptions::default()
            },
        )
        .await
    });
    let daemon_handle = daemon_runtime.handle();

    let app = match tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .invoke_handler(tauri::generate_handler![
            commands::get_app_state,
            commands::get_settings,
            commands::save_settings,
            commands::list_openai_compatible_models,
            commands::validate_hotkey,
            commands::check_permissions,
            commands::request_permission,
            commands::open_privacy_settings,
            commands::list_audio_devices,
            commands::get_history,
            commands::clear_history,
            commands::delete_history_entry,
            commands::copy_text_to_clipboard,
            commands::get_vocabulary,
            commands::save_vocabulary,
            commands::get_prompts,
            commands::save_prompts,
            commands::reset_prompts,
            commands::list_local_models,
            commands::download_local_model,
            commands::cancel_model_download,
            commands::delete_local_model,
            commands::unload_local_model,
            commands::toggle_dictation,
            commands::start_test_dictation,
            commands::cancel_dictation,
            commands::set_test_hotkey_mode,
            commands::start_hotkey_capture,
            commands::stop_hotkey_capture,
            commands::set_onboarding_state,
            commands::get_theme_preference,
            commands::save_theme_preference,
            commands::save_ui_language,
            commands::set_unsaved_changes,
            commands::close_main_window,
            commands::open_config_dir,
            commands::open_release_url,
            commands::get_changelog,
            commands::get_autostart,
            commands::set_autostart,
            commands::export_diagnostics,
            commands::get_update_state,
            commands::check_for_updates,
            commands::download_update,
            commands::install_update,
            commands::get_file_transcription_context,
            commands::pick_audio_file,
            commands::take_opened_audio_file,
            commands::transcribe_audio_file,
            commands::cancel_file_transcription,
        ])
        .build(tauri::generate_context!())
    {
        Ok(app) => app,
        Err(err) => {
            eprintln!("PulseScribe Tauri build error: {err}");
            tokio_rt.block_on(async {
                daemon_runtime.shutdown().await;
                backend.shutdown().await;
            });
            return 1;
        }
    };

    #[cfg(target_os = "macos")]
    {
        // Keep PulseScribe as a clean menu-bar accessory (no idle Dock icon).
        let _ = app
            .handle()
            .set_activation_policy(tauri::ActivationPolicy::Accessory);
    }

    let (mut overlay_owner, overlay_handle) =
        spawn_native_overlay(app.handle().clone(), Arc::clone(&permissions));

    let (_, initial_ui_lang) = load_ui_language_pref(&store);
    overlay_handle.send(OverlayCommand::SetLanguage(initial_ui_lang));
    let tray = match TrayController::build(app.handle(), initial_ui_lang) {
        Ok(controller) => Arc::new(controller),
        Err(err) => {
            eprintln!("PulseScribe tray initialization error: {err}");
            drop(overlay_owner);
            tokio_rt.block_on(async {
                daemon_runtime.shutdown().await;
                backend.shutdown().await;
            });
            return 1;
        }
    };
    app.manage(Arc::clone(&tray));

    let desktop_state = DesktopState::new(
        config_dir,
        Arc::clone(&store),
        permissions,
        local_asr,
        downloader,
        daemon_handle.clone(),
        backend.clone(),
        overlay_handle.clone(),
        Arc::clone(&updater),
    );
    app.manage(desktop_state);

    if let Some(guard) = instance_guard.as_mut() {
        let activate_app = app.handle().clone();
        guard.start_activation_listener(move || {
            let handle = activate_app.clone();
            let _ = activate_app.run_on_main_thread(move || {
                if handle
                    .try_state::<DesktopState>()
                    .is_some_and(|s| s.is_quitting())
                {
                    return;
                }
                let _ = open_or_focus_window(&handle, "general");
            });
        });
    }

    // Subscribe BEFORE syncing initial local auto-download/preload and spawning the event bridge
    // so: (1) startup `AppState::Loading` events are buffered for overlay/tray, and (2) any
    // `ConfigReloaded` event is handled strictly after the initial startup sync completes.
    let bridge_events = daemon_handle.subscribe();

    // Wire loading-overlay & UI progress observer, then trigger initial local auto-download/preload
    // using the runtime's live config in case `.env` reloaded during Tauri/tray initialization.
    backend.set_local_preload_observer(Arc::new(DesktopPreloadObserver {
        daemon: daemon_handle.clone(),
        app: app.handle().clone(),
    }));
    {
        let _guard = tokio_rt.enter();
        let startup_config = daemon_handle.config();
        backend.sync_local_preload_state(&startup_config);
    }

    let bridge_app = app.handle().clone();
    let bridge_daemon = daemon_handle.clone();
    let bridge_backend = backend.clone();
    let bridge_overlay = overlay_handle.clone();
    let bridge_tray = Arc::clone(&tray);
    let mut bridge_task = Some(tokio_rt.spawn(async move {
        run_event_bridge(
            bridge_app,
            bridge_daemon,
            bridge_events,
            bridge_backend,
            bridge_overlay,
            bridge_tray,
        )
        .await;
    }));

    if cfg!(target_os = "macos") {
        tokio_rt.spawn_blocking(|| {
            match pulsescribe_platform::autostart::refresh_autostart_if_needed() {
                Ok(true) => {
                    tracing::info!("refreshed macOS LaunchAgent plist with AbandonProcessGroup");
                }
                Ok(false) => {}
                Err(err) => {
                    tracing::warn!(error = %err, "could not refresh macOS LaunchAgent plist");
                }
            }
        });
    }

    let update_stop = Arc::new(tokio::sync::Notify::new());
    let mut update_task = if updater.has_installed_target() {
        let sweep_ctrl = Arc::clone(&updater);
        tokio_rt.spawn_blocking(move || {
            let removed = sweep_ctrl.sweep_orphaned_staging_dirs();
            if removed > 0 {
                tracing::info!(
                    removed,
                    "cleaned up orphaned updater staging directories from previous run"
                );
            }
        });
        let upd_app = app.handle().clone();
        let upd_ctrl = Arc::clone(&updater);
        let upd_stop = Arc::clone(&update_stop);
        Some(tokio_rt.spawn(async move {
            tokio::select! {
                _ = upd_stop.notified() => return,
                _ = tokio::time::sleep(UPDATE_INITIAL_CHECK_DELAY) => {}
            }
            let mut is_retry = false;
            loop {
                let listener = make_update_listener(upd_app.clone());
                let _ = upd_ctrl.run_check(false, listener).await;
                is_retry = upd_ctrl.last_check_failed() && !is_retry;
                let interval = if is_retry {
                    UPDATE_RETRY_DELAY
                } else {
                    UPDATE_CHECK_INTERVAL
                };
                tokio::select! {
                    _ = upd_stop.notified() => return,
                    _ = sleep_wall_clock(interval) => {}
                }
            }
        }))
    } else {
        None
    };

    let open_onboarding_on_ready = !store.is_onboarding_complete();
    let mut daemon_runtime = Some(daemon_runtime);

    let exit_code = app.run_return(move |app_handle, event| match event {
        RunEvent::Ready => {
            if let Some(state) = app_handle.try_state::<DesktopState>() {
                state.daemon.ensure_hotkeys_registered();
            }
            if open_onboarding_on_ready {
                let _ = open_or_focus_window(app_handle, "onboarding");
            }
        }
        // Finder: "Open With" or a double-click. Only the first file, like a drop on the window.
        #[cfg(target_os = "macos")]
        RunEvent::Opened { urls } => {
            if let Some(path) = urls.iter().find_map(|url| url.to_file_path().ok()) {
                if let Err(err) = window::transcribe_opened_file(app_handle, path) {
                    tracing::warn!(error = %err, "could not transcribe the opened file");
                }
            }
        }
        RunEvent::WindowEvent {
            label,
            event: tauri::WindowEvent::CloseRequested { api, .. },
            ..
        } if label == window::MAIN_WINDOW_LABEL => {
            let unsaved = app_handle
                .try_state::<DesktopState>()
                .is_some_and(|s| s.has_unsaved_changes() && !s.is_quitting());
            if unsaved {
                api.prevent_close();
                window::emit_to_main_if_open(app_handle, window::CONFIRM_CLOSE_EVENT, &());
            }
        }
        RunEvent::WindowEvent {
            label,
            event: tauri::WindowEvent::Destroyed,
            ..
        } if label == window::MAIN_WINDOW_LABEL => {
            // Ensure closing onboarding/settings never leaves hotkeys in test mode or turned off.
            if let Some(state) = app_handle.try_state::<DesktopState>() {
                state.set_unsaved_changes(false);
                state.daemon.set_test_hotkey_mode(false);
                state.daemon.stop_hotkey_capture();
            }
        }
        RunEvent::WindowEvent {
            label,
            event: tauri::WindowEvent::Destroyed,
            ..
        } if label == window::TRANSCRIBE_WINDOW_LABEL => {
            if let Some(state) = app_handle.try_state::<DesktopState>() {
                state.cancel_file_transcription();
            }
        }
        RunEvent::ExitRequested { api, code, .. } => {
            let is_quitting = app_handle
                .try_state::<DesktopState>()
                .is_some_and(|s| s.is_quitting());
            // Keep tray + daemon + native overlay alive at 0 WebViews when the last window closes.
            if code.is_none() && !is_quitting {
                api.prevent_exit();
            }
        }
        RunEvent::Exit => {
            if let Some(state) = app_handle.try_state::<DesktopState>() {
                state.set_quitting();
                state.cancel_all_downloads();
                state.cancel_file_transcription();
                state.updater.shutdown();
            }
            update_stop.notify_one();
            overlay_handle.shutdown();
            drop(overlay_owner.take());
            let task = bridge_task.take();
            let upd = update_task.take();
            let upd_ctrl = Arc::clone(&updater);
            let runtime = daemon_runtime.take();
            tokio_rt.block_on(async {
                let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
                // Wait cooperatively so any in-flight check/download/DMG cleanup (background
                // timer, tray menu, or Settings UI) finishes before process exit.
                let _ = tokio::time::timeout_at(deadline, upd_ctrl.wait_until_idle()).await;
                if let Some(mut t) = upd {
                    if tokio::time::timeout_at(deadline, &mut t).await.is_err() {
                        t.abort();
                        let _ = t.await;
                    }
                }
                if let Some(t) = task {
                    t.abort();
                    let _ = t.await;
                }
                if let Some(rt) = runtime {
                    rt.shutdown().await;
                }
                backend.shutdown().await;
            });
            // Keep the single-instance lock until daemon and hotkey shutdown completes so a
            // quick relaunch cannot collide with resources still being released.
            drop(instance_guard.take());
        }
        _ => {}
    });

    exit_code
}

struct AbortOnDrop(tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

async fn run_event_bridge(
    app: AppHandle,
    daemon: pulsescribe_daemon::DaemonHandle,
    mut events: tokio::sync::broadcast::Receiver<DaemonEvent>,
    backend: LiveDictationBackend,
    overlay: OverlayHandle,
    tray: Arc<TrayController>,
) {
    let mut overlay_enabled = daemon.config().overlay_enabled;
    let (deepgram_sync_tx, mut deepgram_sync_rx) =
        tokio::sync::watch::channel::<Option<DaemonConfig>>(None);
    let deepgram_backend = backend.clone();
    let _deepgram_sync_worker = AbortOnDrop(tokio::spawn(async move {
        while deepgram_sync_rx.changed().await.is_ok() {
            let cfg = deepgram_sync_rx.borrow_and_update().clone();
            if let Some(cfg) = cfg {
                deepgram_backend.sync_deepgram_warm_state(&cfg).await;
            }
        }
    }));

    let schedule_tray_update =
        |app: &AppHandle,
         tray: &Arc<TrayController>,
         state: pulsescribe_core::AppState,
         detail: Option<String>,
         error: Option<pulsescribe_core::DaemonStatusError>| {
            let tray = Arc::clone(tray);
            let _ = app.run_on_main_thread(move || {
                tray.update_status(state, detail.as_deref(), error.as_ref());
            });
        };

    loop {
        match events.recv().await {
            Ok(event) => match &event {
                DaemonEvent::StateChanged {
                    state,
                    detail,
                    error,
                    ..
                } => {
                    if overlay_enabled {
                        overlay.send(OverlayCommand::ApplyState {
                            state: *state,
                            detail: detail.clone(),
                            error: error.clone(),
                        });
                    }
                    if let Some(st) = app.try_state::<DesktopState>() {
                        st.update_status(|s| {
                            s.state = *state;
                            s.detail = detail.clone();
                            s.error = error.clone();
                        });
                    }
                    schedule_tray_update(&app, &tray, *state, detail.clone(), error.clone());
                    emit_to_main_if_open(&app, DAEMON_EVENT, &event);
                }
                DaemonEvent::TranscriptDelivered { .. } => {
                    emit_to_main_if_open(&app, DAEMON_EVENT, &event);
                }
                DaemonEvent::TestTranscript { text, error, .. } => {
                    if let Some(st) = app.try_state::<DesktopState>() {
                        st.update_status(|s| {
                            s.last_test_transcript = Some(text.clone());
                            s.last_test_error = error.clone();
                        });
                    }
                    emit_to_main_if_open(&app, DAEMON_EVENT, &event);
                }
                DaemonEvent::ConfigReloaded => {
                    let reloaded = daemon.config();
                    overlay_enabled = reloaded.overlay_enabled;
                    if !overlay_enabled {
                        overlay.dismiss();
                    }
                    backend.sync_local_preload_state(&reloaded);
                    let _ = deepgram_sync_tx.send(Some(reloaded));
                    emit_to_main_if_open(&app, DAEMON_EVENT, &event);
                    emit_to_transcribe_if_open(&app, TRANSCRIBE_CONTEXT_CHANGED_EVENT, &());
                }
                DaemonEvent::AudioLevel { level } => {
                    if overlay_enabled {
                        overlay.send(OverlayCommand::AudioLevel(*level));
                    }
                    emit_to_main_if_open(&app, DAEMON_EVENT, &event);
                }
                DaemonEvent::InterimText { text, .. } => {
                    if overlay_enabled {
                        overlay.send(OverlayCommand::InterimText(text.clone()));
                    }
                    emit_to_main_if_open(&app, DAEMON_EVENT, &event);
                }
                DaemonEvent::CapturedFnKey { .. } => {
                    emit_to_main_if_open(&app, DAEMON_EVENT, &event);
                }
            },
            Err(tokio::sync::broadcast::error::RecvError::Lagged(skipped)) => {
                tracing::debug!(skipped, "desktop event bridge lagged; resyncing");
                let (current_state, current_detail, current_error) = daemon.status_snapshot();
                let current_cfg = daemon.config();
                overlay_enabled = current_cfg.overlay_enabled;
                if overlay_enabled {
                    overlay.send(OverlayCommand::ApplyState {
                        state: current_state,
                        detail: current_detail.clone(),
                        error: current_error.clone(),
                    });
                } else {
                    overlay.dismiss();
                }
                if let Some(st) = app.try_state::<DesktopState>() {
                    st.update_status(|s| {
                        s.state = current_state;
                        s.detail = current_detail.clone();
                        s.error = current_error.clone();
                    });
                }
                backend.sync_local_preload_state(&current_cfg);
                let _ = deepgram_sync_tx.send(Some(current_cfg));
                schedule_tray_update(
                    &app,
                    &tray,
                    current_state,
                    current_detail.clone(),
                    current_error.clone(),
                );
                emit_to_main_if_open(
                    &app,
                    DAEMON_EVENT,
                    &DaemonEvent::StateChanged {
                        state: current_state,
                        detail: current_detail,
                        error: current_error,
                        generation: 0,
                    },
                );
                emit_to_main_if_open(&app, DAEMON_EVENT, &DaemonEvent::ConfigReloaded);
                emit_to_transcribe_if_open(&app, TRANSCRIBE_CONTEXT_CHANGED_EVENT, &());
            }
            Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
        }
    }
}
