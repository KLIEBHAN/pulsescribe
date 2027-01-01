// Shared state, DOM element references, constants, and pure draft helpers for the Settings UI.

export const VALID_ROUTES = new Set([
  "general",
  "models",
  "prompts",
  "vocabulary",
  "history",
  "onboarding",
  "diagnostics",
  "changelog",
]);

export const PROVIDER_IDS = ["deepgram", "openai", "groq", "openai_compatible", "local"];

export const LANGUAGE_CODES = ["auto", "de", "en", "fr", "es", "it", "nl", "pt", "pl"];

export const API_KEY_ENV_KEYS = [
  "DEEPGRAM_API_KEY",
  "OPENAI_API_KEY",
  "GROQ_API_KEY",
  "OPENROUTER_API_KEY",
  "GEMINI_API_KEY",
  "OPENAI_COMPATIBLE_API_KEY",
  "PULSESCRIBE_REFINE_API_KEY",
];

export const ONBOARDING_STEP_IDS = [
  "choose_goal",
  "permissions",
  "hotkey",
  "test_dictation",
  "cheat_sheet",
];

export const STREAMING_PREVIEW_ENGINE = "sherpa_online_transducer";

export const EMPTY_HOTKEY_OK = { normalized: "", level: "ok", message: null };
export const HOTKEY_SLOTS = ["toggle", "hold", "secondary_toggle", "secondary_hold"];

export const GENERAL_TABS = ["dictation", "refine", "hotkeys", "app", "keys"];

export const PROVIDER_API_KEYS = {
  deepgram: "DEEPGRAM_API_KEY",
  openai: "OPENAI_API_KEY",
  groq: "GROQ_API_KEY",
  openrouter: "OPENROUTER_API_KEY",
  gemini: "GEMINI_API_KEY",
};

export const REASONING_EFFORTS = ["low", "medium", "high", "xhigh", "max"];
export const CUSTOM_SERVER_MODEL_SENTINEL = "__pulsescribe_custom_model__";

export const UPDATE_COMMANDS = {
  check: "check_for_updates",
  download: "download_update",
  install: "install_update",
};

export function emptyServerModels() {
  return {
    seq: 0,
    lastUrl: null,
    loading: false,
    loaded: false,
    models: [],
    error: null,
    customInput: false,
    debounceTimer: null,
  };
}

// Raising `seq` also drops a pending response.
export function resetServerModels(sm) {
  clearTimeout(sm.debounceTimer);
  Object.assign(sm, emptyServerModels(), { seq: sm.seq + 1 });
}

export function emptyHotkeyValidation() {
  return { toggle: null, hold: null, secondary_toggle: null, secondary_hold: null };
}

export function draftHasSecondaryHotkeys(draft) {
  if (!draft) return false;
  return Boolean(
    (draft.secondary_toggle_hotkey || "").trim() ||
    (draft.secondary_hold_hotkey || "").trim(),
  );
}

export function draftUsesTranscription(draft) {
  if (!draft) return true;
  return draft.recording_mode !== "audio_clipboard" || draftHasSecondaryHotkeys(draft);
}

export function draftUsesAudioClipboard(draft) {
  if (!draft) return false;
  return draft.recording_mode === "audio_clipboard" || draftHasSecondaryHotkeys(draft);
}

export function draftSendsAudioToModel(draft) {
  return Boolean(draft?.audio_refine) && draftUsesAudioClipboard(draft);
}

// The transcription provider also steps in when the AI model fails for a recording.
export function draftUsesTranscriptionProvider(draft) {
  return draftUsesTranscription(draft) || draftSendsAudioToModel(draft);
}

export function draftUsesRefine(draft) {
  return Boolean(draft.refine && draftUsesTranscription(draft)) || draftSendsAudioToModel(draft);
}

export function inferOnboardingChoice(settingsMode, savedChoice) {
  if (settingsMode === "groq" || settingsMode === "openai" || settingsMode === "openai_compatible") {
    return "advanced";
  }
  if (settingsMode === "local") return "private";
  return savedChoice || "fast";
}

export function buildOnboardingGoalPatch(choice, currentSettings) {
  if (choice === "advanced") return null;
  if (choice === "private") {
    return currentSettings?.mode === "local"
      ? null
      : { mode: "local", refine: false, api_keys: {} };
  }
  if (choice === "fast") {
    return currentSettings?.mode === "deepgram"
      ? null
      : { mode: "deepgram", api_keys: {} };
  }
  return null;
}

export const state = {
  route: "general",
  navSeq: 0,
  daemonEventSeq: 0,
  configReloadSeq: 0,
  app: null,
  settings: null,
  draft: null,
  apiKeyDrafts: {},
  apiKeyClears: new Set(),
  hotkeyValidation: emptyHotkeyValidation(),
  serverModels: emptyServerModels(),
  refineModels: emptyServerModels(),
  generalTab: "dictation",
  showAllApiKeys: false,
  devices: [],
  autostart: null,
  autostartPending: null,
  permissions: null,
  models: null,
  downloadProgress: {},
  localDownloadsInFlight: new Set(),
  prompts: null,
  activePromptTab: "default",
  promptDrafts: {},
  dirtyPrompts: false,
  vocabulary: null,
  vocabKeywords: [],
  dirtyVocab: false,
  history: [],
  historyQuery: "",
  historyFilter: "all",
  expandedHistory: new Set(),
  diagnostics: null,
  changelog: null,
  updateState: null,
  themePref: { theme: "system", accent: "blue" },
  committedUiLanguagePref: "system",
  uiLanguageSaveSeq: 0,
  uiLanguageSaveChain: Promise.resolve(),
  onboardingStep: "choose_goal",
  onboardingChoice: "fast",
  onboardingHotkeys: { toggle: "", hold: "" },
  onboardingHotkeyValidation: { toggle: null, hold: null },
  dirtyOnboardingHotkeys: false,
  testModeEnabled: false,
  dirtySettings: false,
  savingSettings: false,
  settingsRev: 0,
  promptsRev: 0,
  vocabRev: 0,
};

// Takes over the settings as they are saved now. The save bar writes the whole draft, so its unedited
// fields have to follow changes made elsewhere (setup wizard, model page, `.env`). Edited fields
// differ from `base`, the values the draft started from.
export function adoptSettings(next, base = state.settings) {
  // A save in progress brings its own result.
  if (state.savingSettings) return;
  state.settings = next;
  if (!state.dirtySettings || !state.draft || !base) {
    state.draft = structuredClone(next);
    return;
  }
  for (const [key, value] of Object.entries(next)) {
    // Objects describe the saved API keys, whose edits are kept outside the draft.
    if (typeof value === "object" || state.draft[key] === base[key]) {
      state.draft[key] = structuredClone(value);
    }
  }
}

export function isWindows() {
  return state.app?.platform === "windows";
}

// OpenAI-compatible servers whose models can be listed. Both rows share the discovery logic.
export const TRANSCRIPTION_SERVER = {
  models: () => state.serverModels,
  isActive: (d) => draftUsesTranscriptionProvider(d) && d.mode === "openai_compatible",
  urlField: "openai_compatible_base_url",
  modelField: "openai_compatible_model",
  apiKeyEnv: "OPENAI_COMPATIBLE_API_KEY",
  forRefinement: false,
  rowId: "openai-compatible-model-row",
  controlId: "setting-openai-compatible-model",
  statusId: "server-models-status",
  refreshId: "btn-refresh-server-models",
  title: "general.customModelTitle",
  description: "general.customModelDesc",
  emptyOption: "general.customModelDefault",
  loadedOne: "general.customModelLoadedOne",
  loaded: "general.customModelLoaded",
  error: "general.customModelError",
  refresh: "general.customModelRefresh",
  refreshAria: "general.customModelRefreshAria",
  placeholder: "whisper-1",
};

export const REFINE_SERVER = {
  models: () => state.refineModels,
  isActive: (d) => draftUsesRefine(d) && d.refine_provider === "openai_compatible",
  urlField: "refine_base_url",
  modelField: "refine_model",
  apiKeyEnv: "PULSESCRIBE_REFINE_API_KEY",
  forRefinement: true,
  rowId: "row-refine-model",
  controlId: "setting-refine-model",
  statusId: "refine-models-status",
  refreshId: "btn-test-refine-server",
  title: "general.refineModelTitle",
  description: "general.refineServerModelDesc",
  emptyOption: "general.refineServerModelNone",
  loadedOne: "general.refineServerConnectedOne",
  loaded: "general.refineServerConnected",
  error: "general.refineServerError",
  refresh: "general.refineServerTest",
  refreshAria: "general.refineServerTestAria",
  placeholder: "gpt-6.3-astra",
};

const DOM_IDS = {
  shell: "shell",
  pageTitle: "page-title",
  daemonBadge: "daemon-badge",
  topbarActions: "topbar-actions",
  viewRoot: "view-root",
  errorBanner: "error-banner",
  errorBannerText: "error-banner-text",
  stickySaveBar: "sticky-save-bar",
  stickySaveLabel: "sticky-save-label",
  navStatusDot: "nav-status-dot",
  toastStack: "toast-stack",
  confirmDialog: "confirm-dialog",
  confirmTitle: "confirm-title",
  confirmMessage: "confirm-message",
  confirmCancel: "confirm-cancel",
  confirmOk: "confirm-ok",
  confirmDiscard: "confirm-discard",
  btnToggleSidebar: "btn-toggle-sidebar",
  btnExpandSidebar: "btn-expand-sidebar",
  btnUpdate: "btn-update",
};

export const dom = {};

export function initDom() {
  if (typeof document === "undefined") return dom;
  for (const [key, id] of Object.entries(DOM_IDS)) {
    dom[key] = document.getElementById(id);
  }
  return dom;
}

initDom();

// Wired by `app.js` so extracted controllers and views never import `app.js`.
export const appCallbacks = {
  render: () => {},
  navigate: async () => {},
  updateDirtyBar: () => {},
  updateDaemonBadge: () => {},
  renderTopbarActions: () => {},
  syncTestHotkeyMode: async () => {},
  confirmUnsavedChanges: async () => true,
};

export function configureAppCallbacks(callbacks) {
  Object.assign(appCallbacks, callbacks);
}
