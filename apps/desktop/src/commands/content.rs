use std::collections::BTreeMap;
use std::sync::Arc;

use pulsescribe_core::prompts::{
    build_prompt_overrides_from_editor_state, unknown_app_contexts, PromptEditorContext,
    PromptsConfig,
};
use pulsescribe_core::user_file::FileProblem;
use pulsescribe_core::vocabulary::{
    analyze_vocabulary_text, DEEPGRAM_KEYWORD_LIMIT, LOCAL_KEYWORD_LIMIT,
};
use pulsescribe_core::TranscriptEntry;
use pulsescribe_platform::{ArboardClipboard, ClipboardBackend};
use serde::Serialize;
use tauri::State;

use crate::state::DesktopState;

#[derive(Debug, Clone, Serialize)]
pub struct HistoryEntryPayload {
    pub timestamp: String,
    pub text: String,
    pub mode: Option<String>,
    pub language: Option<String>,
    pub app: Option<String>,
    pub refined: bool,
}

impl From<TranscriptEntry> for HistoryEntryPayload {
    fn from(entry: TranscriptEntry) -> Self {
        Self {
            timestamp: entry.timestamp,
            text: entry.text,
            mode: entry.mode,
            language: entry.language,
            app: entry.app,
            refined: entry.refined,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct VocabularyPayload {
    pub keywords: Vec<String>,
    pub local_limit: usize,
    pub deepgram_limit: usize,
    pub problem: Option<FileProblem>,
}

#[derive(Debug, Clone, Serialize)]
pub struct PromptsPayload {
    pub contexts: Vec<PromptContextInfo>,
    pub drafts: BTreeMap<String, String>,
    pub defaults: BTreeMap<String, String>,
    pub problem: Option<FileProblem>,
}

#[derive(Debug, Clone, Serialize)]
pub struct PromptContextInfo {
    pub key: String,
    pub label: String,
    pub description: String,
}

fn build_prompts_payload(config: &PromptsConfig, problem: Option<FileProblem>) -> PromptsPayload {
    let defaults_cfg = PromptsConfig::defaults();
    let mut drafts = BTreeMap::new();
    let mut defaults = BTreeMap::new();
    let mut contexts = Vec::with_capacity(PromptEditorContext::ALL.len());
    for ctx in PromptEditorContext::ALL {
        let key = ctx.as_str().to_owned();
        drafts.insert(key.clone(), config.editor_text(ctx));
        defaults.insert(key.clone(), defaults_cfg.editor_text(ctx));
        contexts.push(PromptContextInfo {
            key,
            label: ctx.label().to_owned(),
            description: ctx.description().to_owned(),
        });
    }
    PromptsPayload {
        contexts,
        drafts,
        defaults,
        problem,
    }
}

pub(super) fn check_app_mappings(drafts: &BTreeMap<String, String>) -> Result<(), String> {
    let text = drafts.get(PromptEditorContext::AppMappings.as_str());
    match text.and_then(|text| unknown_app_contexts(text).next()) {
        Some((app, context)) => Err(format!(
            "Unknown context \"{context}\" for {app}. Use default, email, chat, or code."
        )),
        None => Ok(()),
    }
}

#[tauri::command]
pub async fn get_history(
    state: State<'_, DesktopState>,
    limit: Option<usize>,
) -> Result<Vec<HistoryEntryPayload>, String> {
    let count = limit.unwrap_or(100).clamp(1, 500);
    let history = Arc::clone(&state.history);
    tokio::task::spawn_blocking(move || {
        history
            .get_recent_transcripts(count)
            .into_iter()
            .map(HistoryEntryPayload::from)
            .collect()
    })
    .await
    .map_err(|err| format!("Failed to read history: {err}"))
}

#[tauri::command]
pub async fn clear_history(state: State<'_, DesktopState>) -> Result<(), String> {
    let history = Arc::clone(&state.history);
    tokio::task::spawn_blocking(move || history.clear().map_err(|err| err.to_string()))
        .await
        .map_err(|err| format!("Failed to clear history: {err}"))?
}

#[tauri::command]
pub async fn delete_history_entry(
    state: State<'_, DesktopState>,
    timestamp: String,
    text: String,
) -> Result<bool, String> {
    let history = Arc::clone(&state.history);
    tokio::task::spawn_blocking(move || {
        history
            .delete_entry(&timestamp, &text)
            .map_err(|err| err.to_string())
    })
    .await
    .map_err(|err| format!("Failed to delete history entry: {err}"))?
}

#[tauri::command]
pub async fn copy_text_to_clipboard(text: String) -> Result<(), String> {
    tokio::task::spawn_blocking(move || {
        ArboardClipboard
            .write_text(&text)
            .map_err(|err| err.to_string())
    })
    .await
    .map_err(|err| format!("Clipboard task failed: {err}"))?
}

#[tauri::command]
pub fn get_vocabulary(state: State<'_, DesktopState>) -> VocabularyPayload {
    // Checked first: if the file is repaired in between, saving still reads it again.
    let problem = state.vocabulary.file_problem();
    let loaded = state.vocabulary.load_state();
    VocabularyPayload {
        keywords: loaded.keywords(),
        local_limit: LOCAL_KEYWORD_LIMIT,
        deepgram_limit: DEEPGRAM_KEYWORD_LIMIT,
        problem,
    }
}

#[tauri::command]
pub async fn save_vocabulary(
    state: State<'_, DesktopState>,
    raw_text: String,
) -> Result<VocabularyPayload, String> {
    let vocab = Arc::clone(&state.vocabulary);
    tokio::task::spawn_blocking(move || {
        let analysis = analyze_vocabulary_text(Some(&raw_text));
        let saved = vocab
            .save_state(&analysis.keywords)
            .map_err(|err| err.to_string())?;
        Ok(VocabularyPayload {
            keywords: saved.keywords(),
            local_limit: LOCAL_KEYWORD_LIMIT,
            deepgram_limit: DEEPGRAM_KEYWORD_LIMIT,
            problem: None,
        })
    })
    .await
    .map_err(|err| format!("Vocabulary save task failed: {err}"))?
}

#[tauri::command]
pub fn get_prompts(state: State<'_, DesktopState>) -> PromptsPayload {
    // Checked first: if the file is repaired in between, saving still reads it again.
    let problem = state.prompts.file_problem();
    build_prompts_payload(&state.prompts.load(), problem)
}

#[tauri::command]
pub async fn save_prompts(
    state: State<'_, DesktopState>,
    drafts: BTreeMap<String, String>,
) -> Result<PromptsPayload, String> {
    check_app_mappings(&drafts)?;
    let prompts = Arc::clone(&state.prompts);
    tokio::task::spawn_blocking(move || {
        let existing = prompts.load();
        let overrides = build_prompt_overrides_from_editor_state(&existing, &drafts, None, None);
        let saved = prompts
            .save_overrides(&overrides)
            .map_err(|err| err.to_string())?;
        Ok(build_prompts_payload(&saved, None))
    })
    .await
    .map_err(|err| format!("Prompts save task failed: {err}"))?
}

#[tauri::command]
pub async fn reset_prompts(state: State<'_, DesktopState>) -> Result<PromptsPayload, String> {
    let prompts = Arc::clone(&state.prompts);
    tokio::task::spawn_blocking(move || {
        prompts.reset_to_defaults().map_err(|err| err.to_string())?;
        Ok(build_prompts_payload(&PromptsConfig::defaults(), None))
    })
    .await
    .map_err(|err| format!("Prompts reset task failed: {err}"))?
}
