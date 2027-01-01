use pulsescribe_local_asr::{
    resolve_model_spec, LocalAsrError, LocalRuntimeCapabilities, ModelSpec, ModelStatus,
};
use serde::Serialize;
use tauri::{AppHandle, State};

use crate::state::DesktopState;
use crate::window::{
    emit_to_main_if_open, MODEL_DOWNLOAD_FINISHED_EVENT, MODEL_DOWNLOAD_PROGRESS_EVENT,
};

#[derive(Debug, Clone, Serialize)]
pub struct LocalModelsPayload {
    pub models: Vec<ModelStatus>,
    pub active_downloads: Vec<String>,
    pub loaded_model_id: Option<String>,
    pub capabilities: LocalRuntimeCapabilities,
}

/// Resolve a non-empty explicit model identifier against the local ASR catalog.
pub fn resolve_explicit_model_spec(model_id: &str) -> Result<&'static ModelSpec, String> {
    let trimmed = model_id.trim();
    if trimmed.is_empty() {
        return Err("Model ID must not be empty".to_owned());
    }
    resolve_model_spec(Some(trimmed)).ok_or_else(|| format!("Unknown local model '{trimmed}'"))
}

#[tauri::command]
pub async fn list_local_models(
    state: State<'_, DesktopState>,
) -> Result<LocalModelsPayload, String> {
    let cache = state.local_asr.cache().clone();
    let models = tokio::task::spawn_blocking(move || cache.list_statuses())
        .await
        .map_err(|err| format!("Failed to scan model cache: {err}"))?;
    let mut active_downloads = state.active_download_ids();
    if let Some(auto_id) = state.backend.active_local_download_model_id() {
        if !active_downloads.contains(&auto_id) {
            active_downloads.push(auto_id);
        }
    }
    Ok(LocalModelsPayload {
        models,
        active_downloads,
        loaded_model_id: state.local_asr.loaded_model_id(),
        capabilities: LocalRuntimeCapabilities::current(),
    })
}

#[tauri::command]
pub async fn download_local_model(
    app: AppHandle,
    state: State<'_, DesktopState>,
    model_id: String,
) -> Result<LocalModelsPayload, String> {
    let spec = resolve_explicit_model_spec(&model_id)?;
    let guard = state.begin_download(spec.id)?;
    let cancel_flag = guard
        .cancel_flag()
        .expect("download guard always carries a cancel flag");

    let cache = state.local_asr.cache().clone();
    let downloader = state.downloader.clone();
    let app_clone = app.clone();
    let download_res = downloader
        .ensure_downloaded(&cache, spec, cancel_flag, |progress| {
            emit_to_main_if_open(&app_clone, MODEL_DOWNLOAD_PROGRESS_EVENT, &progress);
        })
        .await;

    drop(guard);
    let result = download_res.map(drop).map_err(|err| download_error(&err));
    emit_to_main_if_open(
        &app,
        MODEL_DOWNLOAD_FINISHED_EVENT,
        &serde_json::json!({ "model_id": spec.id, "ok": result.is_ok(), "error": result.as_ref().err() }),
    );
    result?;
    let current_cfg = state.daemon.config();
    if current_cfg.mode == pulsescribe_daemon::DaemonMode::Local
        && resolve_model_spec(current_cfg.model.as_deref()).is_some_and(|cur| cur.id == spec.id)
    {
        state.backend.sync_local_preload_state(&current_cfg);
    }
    list_local_models(state).await
}

/// Message for a failed download. Empty if the user cancelled it, which the UI does not report as
/// an error.
pub fn download_error(err: &LocalAsrError) -> String {
    if err.is_cancelled() {
        String::new()
    } else {
        err.to_string()
    }
}

#[tauri::command]
pub fn cancel_model_download(state: State<'_, DesktopState>, model_id: String) -> bool {
    let Ok(spec) = resolve_explicit_model_spec(&model_id) else {
        return false;
    };
    let manual = state.cancel_download(spec.id);
    let auto = state.backend.cancel_local_preload_if_matching(spec.id);
    manual || auto
}

#[tauri::command]
pub async fn delete_local_model(
    state: State<'_, DesktopState>,
    model_id: String,
) -> Result<LocalModelsPayload, String> {
    let spec = resolve_explicit_model_spec(&model_id)?;
    let _guard = state.begin_delete(spec.id)?;
    if spec.engine.is_streaming_preview() {
        state.backend.unload_local_streaming_preview();
    } else {
        let _ = state.backend.unload_local_model_if_matching(spec.id).await;
        if state.local_asr.loaded_model_id().as_deref() == Some(spec.id) {
            // Unload cached weights directly so an unrelated active auto-download/preload for a
            // newly configured model is not cancelled.
            let local_asr = state.local_asr.clone();
            let _ = tokio::task::spawn_blocking(move || local_asr.unload()).await;
        }
    }
    let cache = state.local_asr.cache().clone();
    tokio::task::spawn_blocking(move || cache.remove_managed(spec))
        .await
        .map_err(|err| format!("Failed to delete model: {err}"))?
        .map_err(|err| err.to_string())?;
    drop(_guard);
    list_local_models(state).await
}

#[tauri::command]
pub async fn unload_local_model(state: State<'_, DesktopState>) -> Result<(), String> {
    let backend = state.backend.clone();
    tokio::task::spawn_blocking(move || backend.unload_local_model())
        .await
        .map_err(|err| format!("Failed to unload local model: {err}"))
}
