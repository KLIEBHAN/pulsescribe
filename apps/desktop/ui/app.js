import { FALLBACK_APP_VERSION, invoke, listen } from "./api.js";
import {
  applyStaticTranslations,
  detectSystemLanguage,
  getUiLanguagePref,
  localizeDaemonStatus,
  localizeHotkeyMessage,
  localizePromptContext,
  setUiLanguagePref,
  t,
} from "./i18n.js";

const VALID_ROUTES = new Set([
  "general",
  "models",
  "prompts",
  "vocabulary",
  "history",
  "onboarding",
  "diagnostics",
  "changelog",
]);

const PROVIDER_IDS = ["deepgram", "openai", "groq", "openai_compatible", "local"];

const LANGUAGE_CODES = ["auto", "de", "en", "fr", "es", "it", "nl", "pt", "pl"];

const API_KEY_ENV_KEYS = [
  "DEEPGRAM_API_KEY",
  "OPENAI_API_KEY",
  "GROQ_API_KEY",
  "OPENROUTER_API_KEY",
  "GEMINI_API_KEY",
  "OPENAI_COMPATIBLE_API_KEY",
  "PULSESCRIBE_REFINE_API_KEY",
];

const ONBOARDING_STEP_IDS = [
  "choose_goal",
  "permissions",
  "hotkey",
  "test_dictation",
  "cheat_sheet",
];

const STREAMING_PREVIEW_ENGINE = "sherpa_online_transducer";

function emptyServerModels() {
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
function resetServerModels(sm) {
  clearTimeout(sm.debounceTimer);
  Object.assign(sm, emptyServerModels(), { seq: sm.seq + 1 });
}

const state = {
  route: "general",
  navSeq: 0,
  app: null,
  settings: null,
  draft: null,
  apiKeyDrafts: {},
  apiKeyClears: new Set(),
  hotkeyValidation: { toggle: null, hold: null, secondary_toggle: null, secondary_hold: null },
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
  testModeEnabled: false,
  dirtySettings: false,
  settingsRev: 0,
  promptsRev: 0,
  vocabRev: 0,
};

const dom = {
  shell: document.getElementById("shell"),
  pageTitle: document.getElementById("page-title"),
  daemonBadge: document.getElementById("daemon-badge"),
  topbarActions: document.getElementById("topbar-actions"),
  viewRoot: document.getElementById("view-root"),
  errorBanner: document.getElementById("error-banner"),
  errorBannerText: document.getElementById("error-banner-text"),
  stickySaveBar: document.getElementById("sticky-save-bar"),
  stickySaveLabel: document.getElementById("sticky-save-label"),
  navStatusDot: document.getElementById("nav-status-dot"),
  toastStack: document.getElementById("toast-stack"),
  confirmDialog: document.getElementById("confirm-dialog"),
  confirmTitle: document.getElementById("confirm-title"),
  confirmMessage: document.getElementById("confirm-message"),
  confirmCancel: document.getElementById("confirm-cancel"),
  confirmOk: document.getElementById("confirm-ok"),
  confirmDiscard: document.getElementById("confirm-discard"),
  btnToggleSidebar: document.getElementById("btn-toggle-sidebar"),
  btnExpandSidebar: document.getElementById("btn-expand-sidebar"),
};

function el(tag, attrs = {}, children = []) {
  const node = document.createElement(tag);
  for (const [key, val] of Object.entries(attrs)) {
    if (val === undefined || val === null || val === false) continue;
    if (key === "className") node.className = val;
    else if (key === "text") node.textContent = val;
    else if (key === "dataset") Object.assign(node.dataset, val);
    else if (key === "value" && (tag === "input" || tag === "textarea" || tag === "select" || tag === "progress")) {
      node.value = val;
    } else if (key.startsWith("on") && typeof val === "function") {
      node.addEventListener(key.slice(2).toLowerCase(), val);
    } else if (val === true) {
      node.setAttribute(key, "");
    } else {
      node.setAttribute(key, String(val));
    }
  }
  for (const child of Array.isArray(children) ? children : [children]) {
    if (child === null || child === undefined || child === false) continue;
    node.append(typeof child === "string" ? document.createTextNode(child) : child);
  }
  return node;
}

function icon(id, cls = "ic") {
  const svg = document.createElementNS("http://www.w3.org/2000/svg", "svg");
  svg.setAttribute("class", cls);
  svg.setAttribute("aria-hidden", "true");
  const use = document.createElementNS("http://www.w3.org/2000/svg", "use");
  use.setAttribute("href", `#${id}`);
  svg.appendChild(use);
  return svg;
}

function showError(message) {
  dom.errorBannerText.textContent = String(message?.message || message);
  dom.errorBanner.hidden = false;
}

function clearError() {
  dom.errorBanner.hidden = true;
  dom.errorBannerText.textContent = "";
}

function showToast(message, kind = "success") {
  const toast = el("div", { className: `toast toast-${kind}` }, [
    icon(kind === "error" ? "ic-alert" : "ic-check", "ic ic-sm"),
    el("span", { text: message }),
  ]);
  dom.toastStack.appendChild(toast);
  setTimeout(() => toast.remove(), 2800);
}

async function runSafe(fn) {
  try {
    return await fn();
  } catch (err) {
    showError(err);
    return undefined;
  }
}

// Resolves to true, false, or "discard" when the optional third button was used.
function confirmAction({
  title,
  message,
  confirmLabel = t("common.confirm"),
  discardLabel = null,
  destructive = false,
}) {
  return new Promise((resolve) => {
    dom.confirmTitle.textContent = title;
    dom.confirmMessage.textContent = message;
    dom.confirmOk.textContent = confirmLabel;
    dom.confirmOk.className = destructive ? "btn btn-danger" : "btn btn-primary";
    dom.confirmDiscard.hidden = !discardLabel;
    dom.confirmDiscard.textContent = discardLabel ?? "";

    const cleanup = (accepted) => {
      dom.confirmDialog.removeEventListener("close", onClose);
      dom.confirmDialog.removeEventListener("cancel", onDialogCancel);
      dom.confirmOk.removeEventListener("click", onOk);
      dom.confirmCancel.removeEventListener("click", onCancel);
      dom.confirmDiscard.removeEventListener("click", onDiscard);
      resolve(accepted);
    };
    const onOk = () => dom.confirmDialog.close("ok");
    const onCancel = () => dom.confirmDialog.close("cancel");
    const onDiscard = () => dom.confirmDialog.close("discard");
    const onDialogCancel = () => { dom.confirmDialog.returnValue = "cancel"; };
    const onClose = () => {
      const { returnValue } = dom.confirmDialog;
      cleanup(returnValue === "discard" ? "discard" : returnValue === "ok");
    };

    dom.confirmDialog.returnValue = "cancel";
    dom.confirmOk.addEventListener("click", onOk);
    dom.confirmCancel.addEventListener("click", onCancel);
    dom.confirmDiscard.addEventListener("click", onDiscard);
    dom.confirmDialog.addEventListener("cancel", onDialogCancel);
    dom.confirmDialog.addEventListener("close", onClose);
    dom.confirmDialog.showModal();
    if (destructive) {
      dom.confirmDialog.focus();
    } else {
      dom.confirmOk.focus();
    }
  });
}

function applyThemePref(pref) {
  state.themePref = pref;
  document.documentElement.dataset.theme = pref.theme;
  document.documentElement.dataset.accent = pref.accent;
  for (const btn of document.querySelectorAll("[data-theme-choice]")) {
    const active = btn.dataset.themeChoice === pref.theme;
    btn.classList.toggle("active", active);
    btn.setAttribute("aria-pressed", active ? "true" : "false");
  }
  for (const btn of document.querySelectorAll("[data-accent-choice]")) {
    const active = btn.dataset.accentChoice === pref.accent;
    btn.classList.toggle("active", active);
    btn.setAttribute("aria-pressed", active ? "true" : "false");
  }
}

function updateDaemonBadge() {
  const app = state.app;
  if (!app) return;
  const st = app.daemon_state || "idle";
  const status = localizeDaemonStatus(app);
  dom.daemonBadge.textContent = status.label;
  dom.daemonBadge.className = "badge " + (
    st === "error" ? "badge-error"
      : st === "recording" || st === "listening" ? "badge-success"
      : st === "transcribing" || st === "refining" || st === "loading" ? "badge-warning"
      : "badge-neutral"
  );

  const perms = state.permissions;
  const missingPerm = perms && (
    perms.microphone !== "authorized" || !perms.accessibility || !perms.input_monitoring
  );
  const hasUpdateAttention = state.updateState && (
    state.updateState.status === "ready" || state.updateState.status === "available"
  );
  dom.navStatusDot.className = "nav-dot" + (
    st === "error" ? " error" : (missingPerm || hasUpdateAttention) ? " warn" : ""
  );
}

// Pages with edits that need saving. All of them share the save bar.
const EDITABLE_PAGES = {
  general: { isDirty: () => state.dirtySettings, save: saveSettingsAction, discard: discardSettings },
  prompts: { isDirty: () => state.dirtyPrompts, save: savePromptsAction, discard: discardPrompts },
  vocabulary: { isDirty: () => state.dirtyVocab, save: saveVocabularyAction, discard: discardVocabulary },
};

const dirtyRoutes = () =>
  Object.keys(EDITABLE_PAGES).filter((route) => EDITABLE_PAGES[route].isDirty());

let reportedUnsaved = false;

function updateDirtyBar() {
  const dirty = dirtyRoutes();
  dom.stickySaveBar.hidden = !dirty.includes(state.route);
  const hasKeyChanges = state.route === "general" &&
    (Object.keys(state.apiKeyDrafts).length > 0 || state.apiKeyClears.size > 0);
  dom.stickySaveLabel.textContent = hasKeyChanges
    ? t("common.unsavedWithKeys")
    : t("common.unsavedChanges");
  for (const item of document.querySelectorAll(".nav-item[data-route]")) {
    const elsewhere = item.dataset.route !== state.route && dirty.includes(item.dataset.route);
    item.classList.toggle("has-unsaved", elsewhere);
    if (elsewhere) item.title = t("common.unsavedChanges");
    else item.removeAttribute("title");
  }
  const unsaved = dirty.length > 0;
  if (unsaved !== reportedUnsaved) {
    reportedUnsaved = unsaved;
    invoke("set_unsaved_changes", { unsaved }).catch(() => {});
  }
}

// Returns whether everything is saved. Stops at the first page that could not be saved.
async function saveAllPages() {
  for (const route of dirtyRoutes()) {
    if (state.route !== route) await navigate(route);
    await EDITABLE_PAGES[route].save();
    if (EDITABLE_PAGES[route].isDirty()) return false;
  }
  // Another page may have been edited meanwhile.
  const [remaining] = dirtyRoutes();
  if (remaining && remaining !== state.route) await navigate(remaining);
  return !remaining;
}

// Offers to save before an action that would lose edits. Resolves to false if it must not go on.
async function confirmUnsavedChanges() {
  const dirty = dirtyRoutes();
  if (dirty.length === 0) return true;
  if (dom.confirmDialog.open) return false;
  const choice = await confirmAction({
    title: t("unsaved.title"),
    message: t("unsaved.message", { pages: dirty.map((route) => t(`route.${route}`)).join(", ") }),
    confirmLabel: t("common.save"),
    discardLabel: t("common.discard"),
  });
  if (choice === "discard") return true;
  return choice === true && saveAllPages();
}

function formatBytes(bytes) {
  if (!bytes || bytes <= 0) return "0 MB";
  const mb = bytes / (1024 * 1024);
  return mb >= 1024 ? `${(mb / 1024).toFixed(2)} GB` : `${Math.round(mb)} MB`;
}

function localDateKey(date) {
  const pad = (n) => String(n).padStart(2, "0");
  return `${date.getFullYear()}-${pad(date.getMonth() + 1)}-${pad(date.getDate())}`;
}

function formatDayHeading(isoTimestamp) {
  const datePart = (isoTimestamp || "").slice(0, 10);
  if (!datePart) return t("history.earlier");
  const now = new Date();
  const today = localDateKey(now);
  const yesterday = localDateKey(new Date(now.getFullYear(), now.getMonth(), now.getDate() - 1));
  if (datePart === today) return t("history.today");
  if (datePart === yesterday) return t("history.yesterday");
  return datePart;
}

function formatTimeOnly(isoTimestamp) {
  return (isoTimestamp || "").slice(11, 16) || "--:--";
}

async function syncTestHotkeyMode(route) {
  const shouldEnable = route === "onboarding" && state.onboardingStep === "test_dictation";
  if (shouldEnable !== state.testModeEnabled) {
    state.testModeEnabled = shouldEnable;
    try { await invoke("set_test_hotkey_mode", { enabled: shouldEnable }); } catch { /* ignore */ }
  }
}

async function navigate(route) {
  const seq = ++state.navSeq;
  state.route = VALID_ROUTES.has(route) ? route : "general";
  dom.pageTitle.textContent = t(`route.${state.route}`);
  for (const btn of document.querySelectorAll("[data-route]")) {
    const active = btn.dataset.route === state.route;
    btn.classList.toggle("active", active);
    if (active) btn.setAttribute("aria-current", "page");
    else btn.removeAttribute("aria-current");
  }
  clearError();
  await loadRouteData(state.route, seq);
  if (seq !== state.navSeq) return;
  await syncTestHotkeyMode(state.route);
  if (seq !== state.navSeq) return;
  render();
  updateDirtyBar();
}

async function loadRouteData(route, seq) {
  try {
    if (route === "general") {
      const [settings, devices, models, autostart] = await Promise.all([
        invoke("get_settings"),
        invoke("list_audio_devices").catch(() => []),
        state.models ? Promise.resolve(state.models) : invoke("list_local_models").catch(() => null),
        invoke("get_autostart").catch(() => null),
      ]);
      if (seq !== state.navSeq) return;
      state.settings = settings;
      if (!state.dirtySettings) state.draft = structuredClone(settings);
      state.devices = devices;
      state.autostart = autostart;
      if (models) {
        reconcileDownloadProgress(models);
        state.models = models;
      }
      requestServerModels(TRANSCRIPTION_SERVER);
      requestServerModels(REFINE_SERVER);
    } else if (route === "models") {
      const [models, settings] = await Promise.all([
        invoke("list_local_models"),
        invoke("get_settings"),
      ]);
      if (seq !== state.navSeq) return;
      reconcileDownloadProgress(models);
      state.models = models;
      state.settings = settings;
      if (!state.dirtySettings) state.draft = structuredClone(settings);
    } else if (route === "prompts") {
      const prompts = await invoke("get_prompts");
      if (seq !== state.navSeq) return;
      state.prompts = prompts;
      if (!state.dirtyPrompts) state.promptDrafts = { ...prompts.drafts };
    } else if (route === "vocabulary") {
      const vocab = await invoke("get_vocabulary");
      if (seq !== state.navSeq) return;
      state.vocabulary = vocab;
      if (!state.dirtyVocab) state.vocabKeywords = [...vocab.keywords];
    } else if (route === "history") {
      const history = await invoke("get_history", { limit: 200 });
      if (seq !== state.navSeq) return;
      state.history = history;
    } else if (route === "onboarding") {
      const [app, settings, perms] = await Promise.all([
        invoke("get_app_state"),
        invoke("get_settings"),
        invoke("check_permissions"),
      ]);
      if (seq !== state.navSeq) return;
      state.app = app;
      state.settings = settings;
      state.permissions = perms;
      state.onboardingHotkeys = {
        toggle: settings.toggle_hotkey || "",
        hold: settings.hold_hotkey || "",
      };
      state.onboardingHotkeyValidation = { toggle: null, hold: null };
      if (app?.onboarding_step && app.onboarding_step !== "done") {
        state.onboardingStep = app.onboarding_step;
      } else {
        state.onboardingStep = "choose_goal";
      }
      if (app?.onboarding_choice) {
        state.onboardingChoice = app.onboarding_choice;
      }
    } else if (route === "diagnostics") {
      const [perms, models, updateState] = await Promise.all([
        invoke("check_permissions"),
        invoke("list_local_models").catch(() => null),
        invoke("get_update_state").catch(() => null),
      ]);
      if (seq !== state.navSeq) return;
      state.permissions = perms;
      if (models) {
        reconcileDownloadProgress(models);
        state.models = models;
      }
      if (updateState) {
        state.updateState = updateState;
      }
      updateDaemonBadge();
    } else if (route === "changelog") {
      if (!state.changelog) {
        const entries = await invoke("get_changelog");
        if (seq !== state.navSeq) return;
        state.changelog = entries;
      }
    }
  } catch (err) {
    if (seq === state.navSeq) showError(err);
  }
}

function makeSwitch(checked, label, onToggle) {
  const btn = el("button", {
    type: "button",
    className: "switch",
    role: "switch",
    "aria-checked": checked ? "true" : "false",
    "aria-label": label,
    onClick: () => {
      const next = btn.getAttribute("aria-checked") !== "true";
      btn.setAttribute("aria-checked", next ? "true" : "false");
      onToggle(next);
    },
  });
  return btn;
}

function renderTopbarActions() {
  dom.topbarActions.replaceChildren();
  const st = state.app?.daemon_state || "idle";
  const isRecording = st === "listening" || st === "recording";
  const isProcessing = st === "transcribing" || st === "refining";

  if (state.route === "general") {
    const label = isRecording
      ? t("action.stopDictation")
      : isProcessing
      ? t("action.cancelDictation")
      : t("action.startDictation");
    dom.topbarActions.append(
      el("button", {
        type: "button",
        className: isRecording || isProcessing ? "btn btn-danger" : "btn btn-primary",
        onClick: () => runSafe(() => invoke(isProcessing ? "cancel_dictation" : "toggle_dictation")),
      }, [
        icon(isRecording || isProcessing ? "ic-square" : "ic-play", "ic ic-sm"),
        el("span", { text: label }),
      ]),
    );
  } else if (state.route === "models") {
    if (state.models?.loaded_model_id) {
      dom.topbarActions.append(
        el("button", {
          type: "button",
          className: "btn",
          onClick: () => runSafe(async () => {
            await invoke("unload_local_model");
            const models = await invoke("list_local_models");
            reconcileDownloadProgress(models);
            state.models = models;
            showToast(t("models.unloadedToast"));
            render();
          }),
        }, [el("span", { text: t("action.unloadRam") })]),
      );
    }
    dom.topbarActions.append(
      el("button", {
        type: "button",
        className: "btn",
        onClick: () => runSafe(async () => {
          const models = await invoke("list_local_models");
          reconcileDownloadProgress(models);
          state.models = models;
          showToast(t("models.refreshedToast"));
          render();
        }),
      }, [icon("ic-refresh", "ic ic-sm"), el("span", { text: t("common.refresh") })]),
    );
  } else if (state.route === "prompts") {
    dom.topbarActions.append(
      el("button", {
        type: "button",
        className: "btn btn-danger-ghost",
        onClick: () => runSafe(async () => {
          const ok = await confirmAction({
            title: t("prompts.resetTitle"),
            message: t("prompts.resetMessage"),
            confirmLabel: t("prompts.resetConfirm"),
            destructive: true,
          });
          if (!ok) return;
          state.promptsRev += 1;
          state.prompts = await invoke("reset_prompts");
          state.promptDrafts = { ...state.prompts.drafts };
          state.dirtyPrompts = false;
          showToast(t("prompts.resetToast"));
          render();
        }),
      }, [el("span", { text: t("action.resetDefaults") })]),
    );
  } else if (state.route === "history") {
    if (state.history.length > 0) {
      dom.topbarActions.append(
        el("button", {
          type: "button",
          className: "btn btn-danger-ghost",
          onClick: () => runSafe(async () => {
            const ok = await confirmAction({
              title: t("history.clearTitle"),
              message: t("history.clearMessage", { count: state.history.length }),
              confirmLabel: t("history.clearConfirm"),
              destructive: true,
            });
            if (!ok) return;
            await invoke("clear_history");
            state.history = [];
            showToast(t("history.clearedToast"));
            render();
          }),
        }, [icon("ic-trash", "ic ic-sm"), el("span", { text: t("action.clearAll") })]),
      );
    }
  } else if (state.route === "diagnostics") {
    dom.topbarActions.append(
      el("button", {
        type: "button",
        className: "btn",
        onClick: () => runSafe(() => invoke("open_config_dir")),
      }, [icon("ic-folder", "ic ic-sm"), el("span", { text: t("action.configFolder") })]),
      el("button", {
        type: "button",
        className: "btn btn-primary",
        onClick: () => runSafe(async () => {
          state.diagnostics = await invoke("export_diagnostics");
          showToast(t("diag.exportedToast"));
          render();
        }),
      }, [icon("ic-download", "ic ic-sm"), el("span", { text: t("action.exportDiagnostics") })]),
    );
  } else if (state.route === "changelog") {
    dom.topbarActions.append(
      el("button", {
        type: "button",
        className: "btn",
        onClick: () => runSafe(() => invoke("open_release_url", {
          url: "https://github.com/KLIEBHAN/pulsescribe/releases",
        })),
      }, [icon("ic-external-link", "ic ic-sm"), el("span", { text: t("action.githubReleases") })]),
    );
  }
}

function setDraftField(key, value) {
  if (!state.draft) return;
  state.draft[key] = value;
  state.settingsRev += 1;
  state.dirtySettings = true;
  updateDirtyBar();
}

const EMPTY_HOTKEY_OK = { normalized: "", level: "ok", message: null };
const HOTKEY_SLOTS = ["toggle", "hold", "secondary_toggle", "secondary_hold"];

function emptyHotkeyValidation() {
  return { toggle: null, hold: null, secondary_toggle: null, secondary_hold: null };
}

function draftHasSecondaryHotkeys(draft) {
  if (!draft) return false;
  return Boolean(
    (draft.secondary_toggle_hotkey || "").trim() ||
    (draft.secondary_hold_hotkey || "").trim(),
  );
}

function draftUsesTranscription(draft) {
  if (!draft) return true;
  return draft.recording_mode !== "audio_clipboard" || draftHasSecondaryHotkeys(draft);
}

// The transcription provider also steps in when the AI model fails for a recording.
function draftUsesTranscriptionProvider(draft) {
  return draftUsesTranscription(draft) || draftSendsAudioToModel(draft);
}

function draftSendsAudioToModel(draft) {
  return Boolean(draft?.audio_refine) && draftUsesAudioClipboard(draft);
}

function draftUsesAudioClipboard(draft) {
  if (!draft) return false;
  return draft.recording_mode === "audio_clipboard" || draftHasSecondaryHotkeys(draft);
}

// Refinement details apply to transcripts, to recordings sent straight to the model, or to both.
function syncRefineVisibility() {
  const d = state.draft;
  const details = document.getElementById("refine-details");
  if (!d || !details) return;
  details.hidden = !draftUsesRefine(d);
  const ownServer = d.refine_provider === "openai_compatible";
  for (const id of ["row-refine-base-url", "row-refine-api-key", "row-refine-effort"]) {
    document.getElementById(id).hidden = !ownServer;
  }
  document.getElementById("audio-refine-provider-hint").hidden = !d.audio_refine || ownServer;
  updateServerModelRow(REFINE_SERVER);
  requestServerModels(REFINE_SERVER);
  const keyList = document.getElementById("api-key-list");
  if (keyList) renderApiKeyList(keyList);
  updateApiKeysTabBadge();
}

function draftUsesRefine(draft) {
  return Boolean(draft.refine && draftUsesTranscription(draft)) || draftSendsAudioToModel(draft);
}

function recordingModeDescription(draft) {
  if (draft.recording_mode !== "audio_clipboard") return t("general.recordingModeDescTranscribe");
  return draft.audio_refine
    ? t("general.recordingModeDescAudioRefine")
    : t("general.recordingModeDescAudio", { shortcut: state.app?.paste_shortcut || "⌘V" });
}

function syncRecordingModeVisibility() {
  const d = state.draft;
  if (!d) return;
  const usesAudio = draftUsesAudioClipboard(d);
  const setHidden = (id, hidden) => {
    const node = document.getElementById(id);
    if (node) node.hidden = hidden;
  };
  setHidden("row-audio-refine", !usesAudio);
  // Without effect while recordings go to the model: only files are pasted by this option.
  setHidden("row-audio-auto-paste", !usesAudio || Boolean(d.audio_refine));
  setHidden("row-auto-paste", !draftUsesTranscriptionProvider(d));
  const modeDesc = document.getElementById("recording-mode-desc");
  if (modeDesc) modeDesc.textContent = recordingModeDescription(d);
  for (const node of document.querySelectorAll("[data-requires-transcribe='1']")) {
    node.hidden = !draftUsesTranscription(d);
  }
  for (const node of document.querySelectorAll("[data-requires-provider='1']")) {
    node.hidden = !draftUsesTranscriptionProvider(d);
  }
  requestServerModels(TRANSCRIPTION_SERVER);
  syncRefineVisibility();
}

async function validateSingleHotkey(slot, value, otherProposedList) {
  const trimmed = (value ?? "").trim();
  // Empty disables that slot (e.g. macOS defaults to toggle="" and hold="fn", and secondary
  // hotkeys are opt-in and empty by default).
  if (!trimmed) return EMPTY_HOTKEY_OK;
  const normalized = trimmed.toLowerCase();
  const kind = slot === "hold" || slot === "secondary_hold" ? "hold" : "toggle";
  // Recognize any persisted shortcut already owned by PulseScribe in either primary or secondary
  // slot of the same kind so moving an active Carbon toggle between slots skips a self-blocked
  // probe while `otherHotkeys` still rejects duplicates across proposed slots.
  const ownedPeers = kind === "toggle"
    ? [state.settings?.toggle_hotkey ?? "", state.settings?.secondary_toggle_hotkey ?? ""]
    : [state.settings?.hold_hotkey ?? "", state.settings?.secondary_hold_hotkey ?? ""];
  const ownedCurrent = ownedPeers.find((p) => p.trim().toLowerCase() === normalized)
    ?? (state.settings?.[`${slot}_hotkey`] ?? "");
  return invoke("validate_hotkey", {
    kind,
    value: trimmed,
    toggleCurrent: kind === "toggle" ? ownedCurrent : "",
    holdCurrent: kind === "hold" ? ownedCurrent : "",
    replaceOther: true,
    otherHotkeys: otherProposedList,
  });
}

async function validateAllHotkeys(draft) {
  const values = {
    toggle: (draft?.toggle_hotkey ?? "").trim(),
    hold: (draft?.hold_hotkey ?? "").trim(),
    secondary_toggle: (draft?.secondary_toggle_hotkey ?? "").trim(),
    secondary_hold: (draft?.secondary_hold_hotkey ?? "").trim(),
  };
  const results = await Promise.all(
    HOTKEY_SLOTS.map((slot) => {
      const others = HOTKEY_SLOTS.filter((s) => s !== slot).map((s) => values[s]);
      return validateSingleHotkey(slot, values[slot], others);
    }),
  );
  return Object.fromEntries(HOTKEY_SLOTS.map((slot, idx) => [slot, results[idx]]));
}

function discardSettings() {
  state.settingsRev += 1;
  state.draft = structuredClone(state.settings);
  state.apiKeyDrafts = {};
  state.apiKeyClears.clear();
  state.hotkeyValidation = emptyHotkeyValidation();
  // Results obtained with discarded addresses or keys say nothing about the saved ones.
  resetServerModels(state.serverModels);
  resetServerModels(state.refineModels);
  state.dirtySettings = false;
}

async function saveSettingsAction() {
  if (!state.draft) return;
  clearError();

  // Capture a consistent snapshot upfront so edits made while validation or saving
  // are in flight are never validated against stale drafts or discarded on completion.
  const saveRev = state.settingsRev;
  const submittedDraft = structuredClone(state.draft);
  const submittedKeyDrafts = {};
  const submittedKeyClears = new Set();
  const apiKeysPatch = {};
  for (const [k, v] of Object.entries(state.apiKeyDrafts)) {
    const trimmed = (v || "").trim();
    if (trimmed) {
      apiKeysPatch[k] = trimmed;
      submittedKeyDrafts[k] = v;
    }
  }
  for (const k of state.apiKeyClears) {
    if (!Object.prototype.hasOwnProperty.call(apiKeysPatch, k)) {
      apiKeysPatch[k] = "";
      submittedKeyClears.add(k);
    }
  }

  const validation = await runSafe(() => validateAllHotkeys(submittedDraft));
  if (!validation) return;
  state.hotkeyValidation = validation;
  for (const slot of HOTKEY_SLOTS) updateHotkeyNoteNode(slot);
  const invalidSlot = HOTKEY_SLOTS.find((slot) => validation[slot]?.level === "error");
  if (invalidSlot) {
    selectGeneralTab("hotkeys");
    document.getElementById(`input-${invalidSlot.replace("_", "-")}-hotkey`)?.focus();
    return;
  }

  const patch = {
    recording_mode: submittedDraft.recording_mode || "transcribe",
    mode: submittedDraft.mode,
    model: submittedDraft.model,
    local_model: submittedDraft.local_model,
    language: submittedDraft.language,
    refine: submittedDraft.refine,
    refine_provider: submittedDraft.refine_provider,
    refine_model: submittedDraft.refine_model,
    refine_base_url: submittedDraft.refine_base_url ?? "",
    refine_reasoning_effort: submittedDraft.refine_reasoning_effort ?? "",
    audio_refine: Boolean(submittedDraft.audio_refine),
    context: submittedDraft.context,
    voice_commands: submittedDraft.voice_commands,
    streaming: submittedDraft.streaming,
    local_preview: submittedDraft.local_preview,
    deepgram_warm_websocket: submittedDraft.deepgram_warm_websocket,
    overlay_enabled: submittedDraft.overlay_enabled,
    sound_enabled: submittedDraft.sound_enabled,
    auto_paste: submittedDraft.auto_paste,
    audio_auto_paste: Boolean(submittedDraft.audio_auto_paste),
    show_rtf: submittedDraft.show_rtf,
    input_device: submittedDraft.input_device,
    toggle_hotkey: submittedDraft.toggle_hotkey,
    hold_hotkey: submittedDraft.hold_hotkey,
    secondary_toggle_hotkey: submittedDraft.secondary_toggle_hotkey ?? "",
    secondary_hold_hotkey: submittedDraft.secondary_hold_hotkey ?? "",
    transcribing_timeout_secs: Number(submittedDraft.transcribing_timeout_secs) || 45,
    openai_compatible_base_url: submittedDraft.openai_compatible_base_url,
    openai_compatible_model: submittedDraft.openai_compatible_model,
    openrouter_provider_order: submittedDraft.openrouter_provider_order,
    openrouter_allow_fallbacks: submittedDraft.openrouter_allow_fallbacks,
    api_keys: apiKeysPatch,
  };
  await runSafe(async () => {
    const saved = await invoke("save_settings", { patch });
    state.settings = saved;
    state.app = await invoke("get_app_state");
    updateDaemonBadge();
    if (state.settingsRev === saveRev) {
      state.draft = structuredClone(saved);
      state.apiKeyDrafts = {};
      state.apiKeyClears.clear();
      state.hotkeyValidation = emptyHotkeyValidation();
      state.dirtySettings = false;
      updateDirtyBar();
      showToast(t("settings.saved"));
      render();
      requestServerModels(TRANSCRIPTION_SERVER);
      requestServerModels(REFINE_SERVER);
    } else {
      for (const [k, v] of Object.entries(submittedKeyDrafts)) {
        if (state.apiKeyDrafts[k] === v) delete state.apiKeyDrafts[k];
      }
      for (const k of submittedKeyClears) {
        if (!Object.prototype.hasOwnProperty.call(state.apiKeyDrafts, k)) {
          state.apiKeyClears.delete(k);
        }
      }
      if (state.draft) {
        state.draft.api_keys_configured = saved.api_keys_configured;
        state.draft.api_keys_masked = saved.api_keys_masked;
      }
      state.dirtySettings = true;
      updateDirtyBar();
      showToast(t("settings.savedPartial"));
    }
  });
}

function updateHotkeyNoteNode(slot) {
  const host = document.getElementById(`hotkey-note-${slot}`);
  if (!host) return;
  const v = state.hotkeyValidation[slot];
  if (!v || !v.message) {
    host.replaceChildren();
    return;
  }
  const cls = v.level === "error" ? "badge-error" : v.level === "warning" ? "badge-warning" : "badge-success";
  host.replaceChildren(el("span", { className: `badge ${cls}`, text: localizeHotkeyMessage(v.message) }));
}

async function validateHotkeyField(slot, value) {
  await runSafe(async () => {
    const others = HOTKEY_SLOTS
      .filter((s) => s !== slot)
      .map((s) => state.draft?.[`${s}_hotkey`] ?? state.settings?.[`${s}_hotkey`] ?? "");
    const res = await validateSingleHotkey(slot, value, others);
    state.hotkeyValidation[slot] = res;
    // Update badge in place so focus on the next Tab target is never stolen.
    updateHotkeyNoteNode(slot);
  });
}

// Key names from `crates/core/src/hotkey.rs` by physical key.
const HOTKEY_KEY_NAMES = {
  ArrowDown: "down", ArrowLeft: "left", ArrowRight: "right", ArrowUp: "up",
  Backspace: "backspace", CapsLock: "capslock", End: "end", Enter: "enter", Escape: "esc",
  Home: "home", PageDown: "pagedown", PageUp: "pageup", Space: "space", Tab: "tab",
};
const MAC_HOTKEY_KEY_NAMES = {
  Backquote: "`", Backslash: "\\", BracketLeft: "[", BracketRight: "]", Comma: ",",
  Delete: "forwarddelete", Equal: "=", Minus: "-", Period: ".", Quote: "'", Semicolon: ";", Slash: "/",
};

const HOTKEY_MODIFIER_KEYS = new Set(["Alt", "AltGraph", "Control", "Meta", "Shift"]);

function isWindows() {
  return state.app?.platform === "windows";
}

// Name of the pressed key without modifiers, or null if it cannot be part of a hotkey.
function hotkeyKeyName(e) {
  if (/^F\d+$/.test(e.code)) return e.code.toLowerCase();
  if (HOTKEY_KEY_NAMES[e.code]) return HOTKEY_KEY_NAMES[e.code];
  if (!isWindows()) {
    // macOS hotkeys are key positions, named after the US layout.
    return MAC_HOTKEY_KEY_NAMES[e.code] ?? e.code.match(/^(?:Key|Digit)(.)$/)?.[1].toLowerCase() ?? null;
  }
  // Windows hotkeys are the characters of the active layout. The number pad has its own key codes.
  if (e.code === "Delete") return "delete";
  if (e.code.startsWith("Numpad")) return null;
  const letterOrDigit = String.fromCharCode(e.keyCode);
  if (/^[A-Z0-9]$/.test(letterOrDigit)) return letterOrDigit.toLowerCase();
  return e.key.length === 1 && e.key !== "+" ? e.key.toLowerCase() : null;
}

function hotkeyModifiers(e) {
  const windows = isWindows();
  const altGr = windows && e.getModifierState("AltGraph");
  return [
    !windows && e.metaKey && "cmd",
    (e.ctrlKey || altGr) && "ctrl",
    (e.altKey || altGr) && "alt",
    e.shiftKey && "shift",
    windows && e.metaKey && "win",
  ].filter(Boolean);
}

// The hotkey field that is recording keys, or null.
let hotkeyCapture = null;
// Runs start and stop one after the other, so a slow start cannot leave the hotkeys turned off.
let hotkeyCaptureCalls = Promise.resolve();

function callHotkeyCapture(cmd) {
  const call = hotkeyCaptureCalls.then(() => invoke(cmd));
  hotkeyCaptureCalls = call.catch(() => {});
  return call;
}

async function startHotkeyCapture({ slot, input, button, noteId, onChange }) {
  clearError();
  endHotkeyCapture();
  const capture = {
    slot, input, button, onChange,
    value: input.value, placeholder: input.placeholder,
    ready: false, modifiers: [], key: null,
  };
  hotkeyCapture = capture;
  input.readOnly = true;
  input.value = "";
  input.placeholder = "";
  button.textContent = t("common.cancel");
  input.focus();
  try {
    const start = await callHotkeyCapture("start_hotkey_capture");
    if (start === "busy") throw new Error(t("general.hotkeyRecordBusy"));
    if (hotkeyCapture !== capture) return;
    // Earlier keys could still trigger the global hotkeys.
    capture.ready = true;
    input.placeholder = t("general.hotkeyRecordPrompt");
    if (start === "ready_without_fn") {
      capture.hint = el("span", { className: "badge badge-warning", text: t("general.hotkeyRecordFnBlocked") });
      document.getElementById(noteId)?.append(capture.hint);
    }
  } catch (err) {
    if (hotkeyCapture === capture) endHotkeyCapture();
    showError(err);
  }
}

// Leaves the field with the recorded hotkey, or with its previous value.
function endHotkeyCapture({ save = false } = {}) {
  const capture = hotkeyCapture;
  if (!capture) return;
  hotkeyCapture = null;
  callHotkeyCapture("stop_hotkey_capture").catch(showError);
  const { input, button } = capture;
  if (save && input.value !== capture.value) capture.onChange(input.value);
  else input.value = capture.value;
  input.readOnly = false;
  input.placeholder = capture.placeholder;
  button.textContent = t("general.hotkeyRecord");
  capture.hint?.remove();
  // A key that is still held must not type into the field. Blur also validates the value.
  input.blur();
}

function showCapturedHotkey(modifiers, key) {
  hotkeyCapture.modifiers = modifiers;
  // A key recorded earlier is still held, because its release would have completed the hotkey.
  hotkeyCapture.key = key ?? hotkeyCapture.key;
  hotkeyCapture.input.value = [...modifiers, hotkeyCapture.key].filter(Boolean).join("+");
}

// Releasing the key completes the hotkey, releasing a modifier before it does not: a held key repeats
// and could start a dictation as soon as the global hotkeys are back.
function onHotkeyModifierReleased(remainingModifiers) {
  const { slot, modifiers, key } = hotkeyCapture;
  if (key) return;
  if (isWindows() && slot.endsWith("hold") && modifiers.length > 1) endHotkeyCapture({ save: true });
  else showCapturedHotkey(remainingModifiers, null);
}

function onHotkeyCaptureKey(e) {
  if (hotkeyCapture?.input !== e.target) return;
  e.preventDefault();
  if (e.repeat || !hotkeyCapture.ready) return;
  const modifiers = hotkeyModifiers(e);
  // macOS sends a single event per press of Caps Lock: keydown for on, keyup for off.
  const macCapsLock = e.code === "CapsLock" && !isWindows();
  if (e.type === "keydown" || macCapsLock) {
    if (e.code === "Escape" && modifiers.length === 0) {
      endHotkeyCapture();
      return;
    }
    showCapturedHotkey(modifiers, hotkeyKeyName(e));
  }
  if (e.type === "keydown" && !macCapsLock) return;
  if (HOTKEY_MODIFIER_KEYS.has(e.key)) onHotkeyModifierReleased(modifiers);
  else if (hotkeyCapture.key) endHotkeyCapture({ save: true });
}

// macOS reports Fn through the daemon because the WebView does not see it.
function onCapturedFnKey(pressed) {
  if (!hotkeyCapture?.ready) return;
  const { modifiers, key } = hotkeyCapture;
  if (pressed) showCapturedHotkey(modifiers, key ?? "fn");
  else if (key === "fn") endHotkeyCapture({ save: true });
}

function setHotkeyDraft(slot, value) {
  setDraftField(`${slot}_hotkey`, value);
  if (slot.startsWith("secondary_")) syncRecordingModeVisibility();
}

// Field for a hotkey and the button that records the pressed keys into it. `attrs` go to the field,
// hints about the recording to the element `noteId`.
function hotkeyControls(slot, { labelId, noteId, onChange, onBlur, ...attrs }) {
  const input = el("input", {
    type: "text",
    ...attrs,
    onInput: () => onChange(input.value),
    onKeydown: onHotkeyCaptureKey,
    onKeyup: onHotkeyCaptureKey,
    onBlur: () => {
      if (hotkeyCapture?.input === input) endHotkeyCapture();
      onBlur?.(input.value);
    },
  });
  const button = el("button", {
    type: "button",
    className: "btn",
    text: t("general.hotkeyRecord"),
    "aria-describedby": labelId,
    // Keeps the focus in the field, whose blur would end the recording before the click does.
    onMousedown: (e) => e.preventDefault(),
    onClick: () => {
      if (hotkeyCapture?.input === input) endHotkeyCapture();
      else startHotkeyCapture({ slot, input, button, noteId, onChange });
    },
  });
  return [input, button];
}

function applyUiLanguageToDom(nextPref) {
  const { pref, resolved } = setUiLanguagePref(nextPref);
  if (state.app) {
    state.app.ui_language = pref;
    state.app.resolved_ui_language = resolved;
  }
  applyStaticTranslations();
  dom.pageTitle.textContent = t(`route.${state.route}`);
  updateDaemonBadge();
  updateDirtyBar();
  render();
  return { pref, resolved };
}

function enqueueUiLanguageSave({ pref, resolved, silent = false }) {
  const seq = ++state.uiLanguageSaveSeq;
  const run = async () => {
    if (seq !== state.uiLanguageSaveSeq) return;
    try {
      await invoke("save_ui_language", { language: pref, resolved });
      state.committedUiLanguagePref = pref;
      if (!silent && seq === state.uiLanguageSaveSeq) {
        showToast(t("general.uiLangSaved"));
      }
    } catch (err) {
      if (silent) return;
      if (seq === state.uiLanguageSaveSeq) {
        applyUiLanguageToDom(state.committedUiLanguagePref);
        showError(err);
      }
    }
  };
  state.uiLanguageSaveChain = state.uiLanguageSaveChain.then(run, run);
  return state.uiLanguageSaveChain;
}

function applyUiLanguageChange(nextPref) {
  clearError();
  const { pref, resolved } = applyUiLanguageToDom(nextPref);
  return enqueueUiLanguageSave({ pref, resolved, silent: false });
}

const REASONING_EFFORTS = ["low", "medium", "high", "xhigh", "max"];
const CUSTOM_SERVER_MODEL_SENTINEL = "__pulsescribe_custom_model__";

// OpenAI-compatible servers whose models can be listed. Both rows share the code below.
const TRANSCRIPTION_SERVER = {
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
const REFINE_SERVER = {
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

function renderServerModelRowContent(rowNode, server) {
  const d = state.draft;
  if (!rowNode || !d) return;
  const sm = server.models();
  const current = (d[server.modelField] || "").trim();
  const hasUrl = Boolean((d[server.urlField] || "").trim());
  const models = sm.models;
  const matchesList = current === "" || models.includes(current);
  const showSelect = models.length > 0 && !sm.customInput && matchesList;

  let statusText = t(server.description);
  let statusClass = "row-sub";
  if (sm.loading) {
    statusText = t("general.customModelLoading");
  } else if (sm.error) {
    statusText = t(server.error, { error: sm.error });
    statusClass = "row-sub row-sub-error";
  } else if (sm.loaded && models.length > 0) {
    statusText = models.length === 1
      ? t(server.loadedOne)
      : t(server.loaded, { count: models.length });
  } else if (sm.loaded && models.length === 0) {
    statusText = t("general.customModelEmpty");
  }

  const ctrlChildren = [];
  if (showSelect) {
    const options = [
      el("option", { value: "", text: t(server.emptyOption), selected: current === "" }),
      ...models.map((id) => el("option", { value: id, text: id, selected: current === id })),
      el("option", {
        value: CUSTOM_SERVER_MODEL_SENTINEL,
        text: t("general.customModelCustomOption"),
      }),
    ];
    ctrlChildren.push(
      el("select", {
        className: "select",
        id: server.controlId,
        "aria-label": t(server.title),
        onChange: (e) => {
          if (e.target.value === CUSTOM_SERVER_MODEL_SENTINEL) {
            sm.customInput = true;
            updateServerModelRow(server);
            document.getElementById(`${server.controlId}-input`)?.focus();
            return;
          }
          setDraftField(server.modelField, e.target.value);
        },
      }, options),
    );
  } else {
    ctrlChildren.push(
      el("input", {
        className: "input",
        id: `${server.controlId}-input`,
        type: "text",
        "aria-label": t(server.title),
        value: d[server.modelField],
        placeholder: server.placeholder,
        onInput: (e) => setDraftField(server.modelField, e.target.value),
      }),
    );
    if (models.length > 0) {
      ctrlChildren.push(
        el("button", {
          type: "button",
          id: `${server.controlId}-list`,
          className: "btn",
          text: t("general.customModelPickList", { count: models.length }),
          onClick: () => {
            sm.customInput = false;
            const latest = (state.draft?.[server.modelField] || "").trim();
            // Back to the empty option, so no model is picked on the user's behalf.
            if (latest && !models.includes(latest)) setDraftField(server.modelField, "");
            // A focused text field would keep manual input open.
            document.activeElement?.blur();
            updateServerModelRow(server);
            document.getElementById(server.controlId)?.focus();
          },
        }),
      );
    }
  }

  ctrlChildren.push(
    el("button", {
      type: "button",
      id: server.refreshId,
      className: "btn",
      disabled: sm.loading || !hasUrl,
      "aria-label": t(server.refreshAria),
      title: t(server.refreshAria),
      onClick: () => requestServerModels(server, { force: true, explicit: true }),
    }, [icon("ic-refresh", "ic ic-sm"), el("span", { text: t(server.refresh) })]),
  );

  rowNode.replaceChildren(
    el("div", { className: "row-copy" }, [
      el("div", { className: "row-title", text: t(server.title) }),
      el("div", {
        className: statusClass,
        id: server.statusId,
        role: "status",
        text: statusText,
      }),
    ]),
    el("div", { className: "row-ctrl row-ctrl-wide" }, ctrlChildren),
  );
}

// Providers other than the user's own server have a default model and no list.
function renderRefineModelRowContent(rowNode) {
  const d = state.draft;
  if (d.refine_provider === "openai_compatible") {
    renderServerModelRowContent(rowNode, REFINE_SERVER);
    return;
  }
  rowNode.replaceChildren(
    el("div", { className: "row-copy" }, [
      el("div", { className: "row-title", text: t("general.refineModelTitle") }),
      el("div", { className: "row-sub", text: t("general.refineModelDesc") }),
    ]),
    el("div", { className: "row-ctrl" }, [
      el("input", {
        className: "input",
        type: "text",
        "aria-label": t("general.refineModelTitle"),
        value: d.refine_model,
        placeholder: t("general.refineModelPlaceholder"),
        onInput: (e) => setDraftField("refine_model", e.target.value),
      }),
    ]),
  );
}

function updateServerModelRow(server) {
  const rowNode = document.getElementById(server.rowId);
  if (!rowNode) return;
  const inputId = `${server.controlId}-input`;
  const active = document.activeElement;
  const inputFocused = active?.id === inputId;
  const selectionStart = inputFocused ? active.selectionStart : null;
  const selectionEnd = inputFocused ? active.selectionEnd : null;
  if (inputFocused) {
    // Keep manual input open while the user is actively typing so a late /models response
    // never swaps the focused text field out from under their cursor.
    server.models().customInput = true;
  }
  if (server === REFINE_SERVER) renderRefineModelRowContent(rowNode);
  else renderServerModelRowContent(rowNode, server);
  if (inputFocused) {
    const nextInput = document.getElementById(inputId);
    if (nextInput) {
      nextInput.focus();
      if (selectionStart !== null && selectionEnd !== null) {
        try {
          nextInput.setSelectionRange(selectionStart, selectionEnd);
        } catch { /* ignore unsupported selectionRange */ }
      }
    }
  }
}

// The user must ask for it before a saved key goes to an address it was not saved for.
function wouldSendSavedKeyToNewUrl(server, url) {
  const env = server.apiKeyEnv;
  return Boolean(state.settings?.api_keys_configured?.[env])
    && !(state.apiKeyDrafts[env] || "").trim()
    && !state.apiKeyClears.has(env)
    && url !== (state.settings[server.urlField] || "").trim();
}

// `force` ignores the cached result, `explicit` marks a click on the refresh/test button.
function requestServerModels(server, { force = false, explicit = false, debounceMs = 0 } = {}) {
  const sm = server.models();
  if (sm.debounceTimer) {
    clearTimeout(sm.debounceTimer);
    sm.debounceTimer = null;
  }
  const d = state.draft;
  if (!d || !server.isActive(d)) return;

  const url = (d[server.urlField] || "").trim();
  const cached = url === sm.lastUrl && (sm.loading || sm.loaded || sm.error);
  if (!url || (!explicit && (force || !cached) && wouldSendSavedKeyToNewUrl(server, url))) {
    // Drop the result of the previous address, if there is one.
    if (sm.lastUrl === null && !sm.loading) return;
    resetServerModels(sm);
    updateServerModelRow(server);
    return;
  }

  if (!force && cached) return;

  if (debounceMs > 0) {
    sm.debounceTimer = setTimeout(() => {
      sm.debounceTimer = null;
      requestServerModels(server, { force, explicit });
    }, debounceMs);
    return;
  }

  const reqSeq = ++sm.seq;
  sm.lastUrl = url;
  sm.loading = true;
  sm.error = null;
  updateServerModelRow(server);

  // A late response must not redraw the row while another provider is being edited there.
  const showResult = () => {
    if (state.draft && server.isActive(state.draft)) updateServerModelRow(server);
  };
  invoke("list_openai_compatible_models", {
    baseUrl: url,
    apiKeyOverride: (state.apiKeyDrafts[server.apiKeyEnv] || "").trim() || null,
    clearSavedApiKey: state.apiKeyClears.has(server.apiKeyEnv),
    forRefinement: server.forRefinement,
  })
    .then((models) => {
      if (reqSeq !== sm.seq) return;
      sm.loading = false;
      sm.loaded = true;
      sm.models = Array.isArray(models) ? models : [];
      sm.error = null;
      if (sm.models.length === 0) sm.customInput = false;
      showResult();
    })
    .catch((err) => {
      if (reqSeq !== sm.seq) return;
      sm.loading = false;
      sm.loaded = false;
      sm.models = [];
      sm.error = String(err?.message || err);
      showResult();
    });
}

const GENERAL_TABS = ["dictation", "refine", "hotkeys", "app", "keys"];

// Toggles the panels in place, so unsaved input and focus in other tabs survive.
function selectGeneralTab(id) {
  state.generalTab = id;
  for (const tab of GENERAL_TABS) {
    const btn = document.getElementById(`general-tab-${tab}`);
    const panel = document.getElementById(`general-panel-${tab}`);
    if (!btn || !panel) return;
    const selected = tab === id;
    btn.classList.toggle("active", selected);
    btn.setAttribute("aria-selected", selected ? "true" : "false");
    btn.tabIndex = selected ? 0 : -1;
    if (selected) btn.focus();
    panel.hidden = !selected;
  }
  dom.viewRoot.scrollTop = 0;
}

const PROVIDER_API_KEYS = {
  deepgram: "DEEPGRAM_API_KEY",
  openai: "OPENAI_API_KEY",
  groq: "GROQ_API_KEY",
  openrouter: "OPENROUTER_API_KEY",
  gemini: "GEMINI_API_KEY",
};

// Keys the current draft cannot work without. Own servers may run without one.
function requiredApiKeys(draft) {
  const keys = new Set();
  if (draftUsesTranscriptionProvider(draft)) keys.add(PROVIDER_API_KEYS[draft.mode]);
  if (draftUsesRefine(draft)) keys.add(PROVIDER_API_KEYS[draft.refine_provider || "groq"]);
  keys.delete(undefined);
  return keys;
}

function updateApiKeysTabBadge() {
  const badge = document.getElementById("general-keys-missing");
  if (!badge || !state.draft) return;
  badge.hidden = ![...requiredApiKeys(state.draft)].some((envKey) =>
    !state.apiKeyDrafts[envKey] &&
    (state.apiKeyClears.has(envKey) || !state.draft.api_keys_configured?.[envKey]));
}

// Keys in use come first. Unused providers without a key stay behind a button.
function renderApiKeyList(panel) {
  const d = state.draft;
  const required = requiredApiKeys(d);
  const inUse = (envKey) => required.has(envKey) ||
    (envKey === TRANSCRIPTION_SERVER.apiKeyEnv && TRANSCRIPTION_SERVER.isActive(d));
  const known = (envKey) => Boolean(d.api_keys_configured?.[envKey]) ||
    Boolean(state.apiKeyDrafts[envKey]) || state.apiKeyClears.has(envKey);
  // Shown next to its server URL.
  const all = API_KEY_ENV_KEYS.filter((envKey) => envKey !== REFINE_SERVER.apiKeyEnv);
  const first = [...all.filter(inUse), ...all.filter((k) => !inUse(k) && known(k))];
  const rest = all.filter((k) => !first.includes(k));
  const visible = state.showAllApiKeys ? [...first, ...rest] : first;
  const rows = visible.map((k) => renderApiKeyRow(k, { required: required.has(k) }));
  if (rows.length === 0) {
    rows.push(el("div", { className: "panel-row" }, [
      el("div", { className: "row-sub", text: t("apiKey.noneNeeded") }),
    ]));
  }
  if (!state.showAllApiKeys && rest.length > 0) {
    rows.push(el("div", { className: "panel-row" }, [
      el("button", {
        type: "button",
        id: "btn-more-api-keys",
        className: "btn btn-sm btn-ghost",
        text: t("apiKey.showMore", { count: rest.length }),
        onClick: () => {
          state.showAllApiKeys = true;
          renderApiKeyList(panel);
          panel.querySelectorAll("input")[first.length]?.focus();
        },
      }),
    ]));
  }
  panel.replaceChildren(...rows);
}

// `onCommit` runs when the user finished editing or removed the key.
function renderApiKeyRow(envKey, { id, hidden = false, required = false, onCommit } = {}) {
  const d = state.draft;
  const label = t(`apiKey.${envKey}`);
  const configured = Boolean(d.api_keys_configured?.[envKey]);
  const masked = d.api_keys_masked?.[envKey];
  const badgeNode = el("span");
  const updateBadge = () => {
    const [cls, text] = state.apiKeyDrafts[envKey]
      ? ["badge-warning", t("apiKey.pendingUpdate")]
      : state.apiKeyClears.has(envKey)
      ? ["badge-warning", t("apiKey.pendingRemoval")]
      : configured
      ? ["badge-success", t("apiKey.saved", { masked: masked || "••••" })]
      : required
      ? ["badge-warning", t("apiKey.required")]
      : ["badge-neutral", t("apiKey.notConfigured")];
    badgeNode.className = `badge ${cls}`;
    badgeNode.textContent = text;
    updateApiKeysTabBadge();
  };
  updateBadge();

  const inputNode = el("input", {
    className: "input input-sm mono",
    type: "password",
    autocomplete: "off",
    "aria-label": label,
    value: state.apiKeyDrafts[envKey] || "",
    placeholder: configured ? t("apiKey.placeholderNew") : t("apiKey.placeholderPaste"),
    onInput: (e) => {
      const val = e.target.value;
      state.settingsRev += 1;
      if (val.trim()) {
        state.apiKeyDrafts[envKey] = val;
        state.apiKeyClears.delete(envKey);
        state.dirtySettings = true;
      } else {
        delete state.apiKeyDrafts[envKey];
      }
      updateBadge();
      updateDirtyBar();
    },
    onChange: onCommit,
  });

  return el("div", { className: "panel-row", id, hidden }, [
    el("div", { className: "row-copy" }, [
      el("div", { className: "row-title", text: label }),
      el("div", { className: "row-sub" }, [badgeNode]),
    ]),
    el("div", { className: "row-ctrl row-ctrl-wide" }, [
      inputNode,
      configured ? el("button", {
        type: "button",
        className: "btn btn-sm btn-danger-ghost",
        text: t("common.clear"),
        onClick: () => {
          state.settingsRev += 1;
          delete state.apiKeyDrafts[envKey];
          state.apiKeyClears.add(envKey);
          inputNode.value = "";
          updateBadge();
          state.dirtySettings = true;
          updateDirtyBar();
          showToast(t("apiKey.markedForRemoval", { label }));
          onCommit?.();
        },
      }) : null,
    ]),
  ]);
}

function renderGeneralView() {
  const d = state.draft;
  if (!d) return el("p", { className: "muted", text: t("general.loading") });

  const recordingMode = d.recording_mode === "audio_clipboard" ? "audio_clipboard" : "transcribe";
  const isAudioClipboard = recordingMode === "audio_clipboard";
  const usesAudioClipboard = draftUsesAudioClipboard(d);
  const usesTranscribe = draftUsesTranscription(d);
  const usesProvider = draftUsesTranscriptionProvider(d);
  const alternateMode = isAudioClipboard ? "transcribe" : "audio_clipboard";
  const alternateModeShort = t(`recordingMode.short.${alternateMode}`);
  const pasteShortcut = state.app?.paste_shortcut || "⌘V";

  const markTranscribeOnly = (node) => {
    node.dataset.requiresTranscribe = "1";
    node.hidden = !usesTranscribe;
    return node;
  };
  const markUsesProvider = (node) => {
    node.dataset.requiresProvider = "1";
    node.hidden = !usesProvider;
    return node;
  };

  // Dictation: recording mode, microphone, transcription provider
  const audioAutoPasteSwitch = makeSwitch(
    Boolean(d.audio_auto_paste),
    t("general.audioAutoPasteTitle"),
    (v) => setDraftField("audio_auto_paste", v),
  );
  audioAutoPasteSwitch.id = "switch-audio-auto-paste";
  const audioAutoPasteRow = el("div", {
    className: "panel-row",
    id: "row-audio-auto-paste",
    hidden: !usesAudioClipboard || Boolean(d.audio_refine),
  }, [
    el("div", { className: "row-copy" }, [
      el("div", { className: "row-title", text: t("general.audioAutoPasteTitle") }),
      el("div", {
        className: "row-sub",
        text: t("general.audioAutoPasteDesc", { shortcut: pasteShortcut }),
      }),
    ]),
    el("div", { className: "row-ctrl" }, [audioAutoPasteSwitch]),
  ]);

  const audioRefineSwitch = makeSwitch(
    Boolean(d.audio_refine),
    t("general.audioRefineTitle"),
    (v) => {
      setDraftField("audio_refine", v);
      syncRecordingModeVisibility();
    },
  );
  audioRefineSwitch.id = "switch-audio-refine";
  const audioRefineRow = el("div", {
    className: "panel-row",
    id: "row-audio-refine",
    hidden: !usesAudioClipboard,
  }, [
    el("div", { className: "row-copy" }, [
      el("div", { className: "row-title", text: t("general.audioRefineTitle") }),
      el("div", { className: "row-sub", text: t("general.audioRefineDesc") }),
      el("div", {
        className: "row-sub row-sub-error",
        id: "audio-refine-provider-hint",
        hidden: !d.audio_refine || d.refine_provider === "openai_compatible",
        text: t("general.audioRefineProviderHint", { provider: t("provider.openai_compatible") }),
      }),
    ]),
    el("div", { className: "row-ctrl" }, [audioRefineSwitch]),
  ]);

  const deviceOptions = [
    el("option", { value: "", text: t("general.systemDefault"), selected: !d.input_device }),
    ...state.devices.map((dev) => el("option", {
      value: dev.name,
      text: `${dev.name}${dev.is_default ? t("general.defaultSuffix") : ""}`,
      selected: d.input_device === dev.name,
    })),
  ];
  // The system default is used until a saved but missing device is connected again.
  if (d.input_device && !state.devices.some((dev) => dev.name === d.input_device)) {
    deviceOptions.push(el("option", {
      value: d.input_device,
      text: `${d.input_device}${t("general.disconnectedSuffix")}`,
      selected: true,
    }));
  }

  const providerPanel = el("div", { className: "panel" }, [
    el("div", { className: "panel-row" }, [
      el("div", { className: "row-copy" }, [
        el("div", { className: "row-title", text: t("general.recordingModeTitle") }),
        el("div", {
          className: "row-sub",
          id: "recording-mode-desc",
          text: recordingModeDescription(d),
        }),
      ]),
      el("div", { className: "row-ctrl" }, [
        el("select", {
          className: "select",
          id: "setting-recording-mode",
          "aria-label": t("general.recordingModeTitle"),
          onChange: (e) => {
            setDraftField("recording_mode", e.target.value);
            render();
            requestServerModels(TRANSCRIPTION_SERVER);
            requestServerModels(REFINE_SERVER);
          },
        }, [
          el("option", {
            value: "transcribe",
            text: t("recordingMode.transcribe"),
            selected: !isAudioClipboard,
          }),
          el("option", {
            value: "audio_clipboard",
            text: t("recordingMode.audio_clipboard"),
            selected: isAudioClipboard,
          }),
        ]),
      ]),
    ]),
    audioRefineRow,
    audioAutoPasteRow,
    el("div", { className: "panel-row" }, [
      el("div", { className: "row-copy" }, [
        el("div", { className: "row-title", text: t("general.micTitle") }),
        el("div", { className: "row-sub", text: t("general.micDesc") }),
      ]),
      el("div", { className: "row-ctrl" }, [
        el("select", {
          className: "select",
          "aria-label": t("general.micTitle"),
          onChange: (e) => setDraftField("input_device", e.target.value),
        }, deviceOptions),
      ]),
    ]),
    markUsesProvider(
      el("div", { className: "panel-row" }, [
        el("div", { className: "row-copy" }, [
          el("div", { className: "row-title", text: t("general.providerTitle") }),
          el("div", { className: "row-sub", text: t("general.providerDesc") }),
        ]),
        el("div", { className: "row-ctrl" }, [
          el("select", {
            className: "select",
            id: "setting-mode",
            "aria-label": t("general.providerTitle"),
            onChange: (e) => {
              setDraftField("mode", e.target.value);
              render();
              requestServerModels(TRANSCRIPTION_SERVER);
            },
          }, PROVIDER_IDS.map((id) => el("option", { value: id, text: t(`provider.${id}`), selected: d.mode === id }))),
        ]),
      ]),
    ),
  ]);

  if (d.mode === "local") {
    const offlineModels = (state.models?.models || []).filter((m) => m.engine !== STREAMING_PREVIEW_ENGINE);
    const nemotronInstalled = Boolean(
      (state.models?.models || []).find((m) => m.engine === STREAMING_PREVIEW_ENGINE)?.installed,
    );
    const ACTIVE_PREVIEW_UNSUPPORTED_ENGINES = new Set([
      "sherpa_offline_canary",
      "sherpa_offline_cohere",
      "sherpa_offline_qwen3_asr",
    ]);
    const previewMode = ["true", "streaming", "false"].includes(d.local_preview)
      ? d.local_preview
      : "true";
    const localPreviewHintText = (modeVal, modelId = state.draft?.local_model) => {
      if (modeVal === "streaming") {
        return nemotronInstalled
          ? t("general.localPreviewDescStreaming")
          : t("general.localPreviewDescStreamingMissing");
      }
      if (modeVal === "false") {
        return t("general.localPreviewDescOff");
      }
      const selectedModel = offlineModels.find((m) => m.id === modelId);
      if (selectedModel && ACTIVE_PREVIEW_UNSUPPORTED_ENGINES.has(selectedModel.engine)) {
        return t("general.localPreviewDescActiveUnsupported");
      }
      return t("general.localPreviewDescActive");
    };
    const modelOptions = offlineModels.length > 0
      ? offlineModels
      : [{ id: d.local_model || "large-v3-turbo", display_name: d.local_model || "large-v3-turbo" }];
    const formatLocalModelOption = (m) => `${m.display_name || m.id}${m.installed ? t("general.installedSuffix") : ""}`;
    const selectedLocalModel = modelOptions.find((m) => m.id === d.local_model) || modelOptions[0];
    providerPanel.append(
      markUsesProvider(
        el("div", { className: "panel-row" }, [
          el("div", { className: "row-copy" }, [
            el("div", { className: "row-title", text: t("general.localModelTitle") }),
            el("div", { className: "row-sub", text: t("general.localModelDesc") }),
          ]),
          el("div", { className: "row-ctrl row-ctrl-wide" }, [
            el("select", {
              className: "select",
              id: "setting-local-model",
              "aria-label": t("general.localModelTitle"),
              title: selectedLocalModel ? formatLocalModelOption(selectedLocalModel) : "",
              onChange: (e) => {
                setDraftField("local_model", e.target.value);
                const picked = modelOptions.find((m) => m.id === e.target.value);
                e.target.title = picked ? formatLocalModelOption(picked) : "";
                const hint = document.getElementById("local-preview-hint");
                if (hint) {
                  hint.textContent = localPreviewHintText(
                    state.draft?.local_preview || "true",
                    e.target.value,
                  );
                }
              },
            }, modelOptions.map((m) =>
              el("option", { value: m.id, text: formatLocalModelOption(m), selected: d.local_model === m.id }),
            )),
            el("button", { type: "button", className: "btn", text: t("common.manage"), onClick: () => navigate("models") }),
          ]),
        ]),
      ),
      markTranscribeOnly(
        el("div", { className: "panel-row" }, [
          el("div", { className: "row-copy" }, [
            el("div", { className: "row-title", text: t("general.localPreviewTitle") }),
            el("div", {
              className: "row-sub",
              id: "local-preview-hint",
              text: localPreviewHintText(previewMode, d.local_model),
            }),
          ]),
          el("div", { className: "row-ctrl" }, [
            el("select", {
              className: "select",
              id: "setting-local-preview",
              "aria-label": t("general.localPreviewTitle"),
              onChange: (e) => {
                setDraftField("local_preview", e.target.value);
                const hint = document.getElementById("local-preview-hint");
                if (hint) hint.textContent = localPreviewHintText(e.target.value);
              },
            }, [
              el("option", { value: "true", text: t("general.localPreviewActive"), selected: previewMode === "true" }),
              el("option", { value: "streaming", text: t("general.localPreviewStreaming"), selected: previewMode === "streaming" }),
              el("option", { value: "false", text: t("general.localPreviewOff"), selected: previewMode === "false" }),
            ]),
          ]),
        ]),
      ),
    );
  } else if (d.mode === "openai_compatible") {
    const modelRow = markUsesProvider(
      el("div", { className: "panel-row", id: "openai-compatible-model-row" }),
    );
    renderServerModelRowContent(modelRow, TRANSCRIPTION_SERVER);
    providerPanel.append(
      markUsesProvider(
        el("div", { className: "panel-row" }, [
          el("div", { className: "row-copy" }, [
            el("div", { className: "row-title", text: t("general.endpointUrlTitle") }),
            el("div", { className: "row-sub", text: t("general.endpointUrlDesc") }),
          ]),
          el("div", { className: "row-ctrl" }, [
            el("input", {
              className: "input",
              id: "setting-openai-compatible-url",
              type: "url",
              "aria-label": t("general.endpointUrlTitle"),
              value: d.openai_compatible_base_url,
              placeholder: "http://localhost:8000/v1",
              onInput: (e) => {
                setDraftField("openai_compatible_base_url", e.target.value);
                const refreshBtn = document.getElementById("btn-refresh-server-models");
                if (refreshBtn) {
                  refreshBtn.disabled = state.serverModels.loading || !e.target.value.trim();
                }
                requestServerModels(TRANSCRIPTION_SERVER, { debounceMs: 450 });
              },
              onBlur: () => requestServerModels(TRANSCRIPTION_SERVER),
            }),
          ]),
        ]),
      ),
      modelRow,
    );
  } else {
    providerPanel.append(
      markUsesProvider(
        el("div", { className: "panel-row" }, [
          el("div", { className: "row-copy" }, [
            el("div", { className: "row-title", text: t("general.cloudModelTitle") }),
            el("div", { className: "row-sub", text: t("general.cloudModelDesc") }),
          ]),
          el("div", { className: "row-ctrl" }, [
            el("input", {
              className: "input",
              type: "text",
              "aria-label": t("general.cloudModelTitle"),
              value: d.model,
              placeholder: d.mode === "deepgram" ? "nova-3" : t("general.cloudModelPlaceholder"),
              onInput: (e) => setDraftField("model", e.target.value),
            }),
          ]),
        ]),
      ),
    );
  }

  if (d.mode === "deepgram") {
    providerPanel.append(
      markTranscribeOnly(
        el("div", { className: "panel-row" }, [
          el("div", { className: "row-copy" }, [
            el("div", { className: "row-title", text: t("general.liveStreamingTitle") }),
            el("div", { className: "row-sub", text: t("general.liveStreamingDesc") }),
          ]),
          el("div", { className: "row-ctrl" }, [
            makeSwitch(d.streaming, t("general.liveStreamingTitle"), (v) => setDraftField("streaming", v)),
          ]),
        ]),
      ),
      markTranscribeOnly(
        el("div", { className: "panel-row" }, [
          el("div", { className: "row-copy" }, [
            el("div", { className: "row-title", text: t("general.warmSocketTitle") }),
            el("div", { className: "row-sub", text: t("general.warmSocketDesc") }),
          ]),
          el("div", { className: "row-ctrl" }, [
            makeSwitch(d.deepgram_warm_websocket, t("general.warmSocketTitle"), (v) => setDraftField("deepgram_warm_websocket", v)),
          ]),
        ]),
      ),
    );
  }

  providerPanel.append(
    markUsesProvider(
      el("div", { className: "panel-row" }, [
        el("div", { className: "row-copy" }, [
          el("div", { className: "row-title", text: t("general.dictationLangTitle") }),
          el("div", { className: "row-sub", text: t("general.dictationLangDesc") }),
        ]),
        el("div", { className: "row-ctrl" }, [
          el("select", {
            className: "select",
            "aria-label": t("general.dictationLangTitle"),
            onChange: (e) => setDraftField("language", e.target.value),
          }, LANGUAGE_CODES.map((code) => el("option", { value: code, text: t(`lang.${code}`), selected: d.language === code }))),
        ]),
      ]),
    ),
  );

  providerPanel.append(
    el("div", {
      className: "panel-row",
      id: "row-auto-paste",
      hidden: !usesProvider,
    }, [
      el("div", { className: "row-copy" }, [
        el("div", { className: "row-title", text: t("general.autoPasteTitle") }),
        el("div", { className: "row-sub", text: t("general.autoPasteDesc", { shortcut: pasteShortcut }) }),
      ]),
      el("div", { className: "row-ctrl" }, [
        makeSwitch(d.auto_paste, t("general.autoPasteTitle"), (v) => setDraftField("auto_paste", v)),
      ]),
    ]),
  );

  // Refinement (toggles dependent block in place without destroying switch focus)
  const refineKeyRow = renderApiKeyRow("PULSESCRIBE_REFINE_API_KEY", {
    id: "row-refine-api-key",
    hidden: d.refine_provider !== "openai_compatible",
    onCommit: () => requestServerModels(REFINE_SERVER, { force: true }),
  });
  const refineModelRow = el("div", { className: "panel-row", id: "row-refine-model" });
  renderRefineModelRowContent(refineModelRow);
  const effort = d.refine_reasoning_effort || "";
  const refineEffortRow = el("div", {
    className: "panel-row",
    id: "row-refine-effort",
    hidden: d.refine_provider !== "openai_compatible",
  }, [
    el("div", { className: "row-copy" }, [
      el("div", { className: "row-title", text: t("general.refineEffortTitle") }),
      el("div", { className: "row-sub", text: t("general.refineEffortDesc") }),
    ]),
    el("div", { className: "row-ctrl" }, [
      el("select", {
        className: "select",
        id: "setting-refine-effort",
        "aria-label": t("general.refineEffortTitle"),
        onChange: (e) => setDraftField("refine_reasoning_effort", e.target.value),
      }, [
        el("option", { value: "", text: t("general.refineEffortDefault"), selected: !effort }),
        ...REASONING_EFFORTS.map((id) => el("option", {
          value: id,
          text: t(`general.refineEffort.${id}`),
          selected: effort === id,
        })),
        // Servers may know other levels, which can be set in `.env`.
        effort && !REASONING_EFFORTS.includes(effort)
          ? el("option", { value: effort, text: effort, selected: true })
          : null,
      ]),
    ]),
  ]);
  const refineDetails = el("div", { id: "refine-details", hidden: !draftUsesRefine(d) }, [
    el("div", { className: "panel-row" }, [
      el("div", { className: "row-copy" }, [
        el("div", { className: "row-title", text: t("general.refineProviderTitle") }),
      ]),
      el("div", { className: "row-ctrl" }, [
        el("select", {
          className: "select",
          "aria-label": t("general.refineProviderTitle"),
          id: "setting-refine-provider",
          onChange: (e) => {
            setDraftField("refine_provider", e.target.value);
            syncRefineVisibility();
          },
        }, [
          ["", t("general.refineProviderDefault")],
          ["groq", "Groq"],
          ["openrouter", "OpenRouter"],
          ["openai", "OpenAI"],
          ["gemini", "Google Gemini"],
          ["openai_compatible", t("provider.openai_compatible")],
        ].map(([v, l]) => el("option", { value: v, text: l, selected: d.refine_provider === v }))),
      ]),
    ]),
    el("div", {
      className: "panel-row",
      id: "row-refine-base-url",
      hidden: d.refine_provider !== "openai_compatible",
    }, [
      el("div", { className: "row-copy" }, [
        el("div", { className: "row-title", text: t("general.refineBaseUrlTitle") }),
        el("div", { className: "row-sub", text: t("general.refineBaseUrlDesc") }),
      ]),
      el("div", { className: "row-ctrl" }, [
        el("input", {
          className: "input",
          type: "url",
          id: "setting-refine-base-url",
          "aria-label": t("general.refineBaseUrlTitle"),
          value: d.refine_base_url || "",
          placeholder: "http://localhost:8317/v1",
          onInput: (e) => {
            setDraftField("refine_base_url", e.target.value);
            const testBtn = document.getElementById(REFINE_SERVER.refreshId);
            if (testBtn) testBtn.disabled = state.refineModels.loading || !e.target.value.trim();
          },
          onChange: () => requestServerModels(REFINE_SERVER),
        }),
      ]),
    ]),
    refineKeyRow,
    refineModelRow,
    refineEffortRow,
    el("div", { className: "panel-row" }, [
      el("div", { className: "row-copy" }, [
        el("div", { className: "row-title", text: t("general.voiceCommandsTitle") }),
        el("div", { className: "row-sub", text: t("general.voiceCommandsDesc") }),
      ]),
      el("div", { className: "row-ctrl" }, [
        makeSwitch(d.voice_commands, t("general.voiceCommandsTitle"), (v) => setDraftField("voice_commands", v)),
      ]),
    ]),
  ]);

  const refinePanel = el("div", { className: "panel" }, [
    markTranscribeOnly(
      el("div", { className: "panel-row" }, [
        el("div", { className: "row-copy" }, [
          el("div", { className: "row-title", text: t("general.refineToggleTitle") }),
          el("div", { className: "row-sub", text: t("general.refineToggleDesc") }),
        ]),
        el("div", { className: "row-ctrl" }, [
          makeSwitch(d.refine, t("general.refineToggleTitle"), (v) => {
            setDraftField("refine", v);
            syncRefineVisibility();
          }),
        ]),
      ]),
    ),
    refineDetails,
  ]);

  // Hotkeys
  const makeHotkeyNoteHost = (slot) => {
    const v = state.hotkeyValidation[slot];
    const badge = v && v.message
      ? el("span", {
          className: `badge ${v.level === "error" ? "badge-error" : v.level === "warning" ? "badge-warning" : "badge-success"}`,
          text: localizeHotkeyMessage(v.message),
        })
      : null;
    return el(
      "div",
      { className: "row-note", id: `hotkey-note-${slot}`, role: "alert" },
      badge ? [badge] : [],
    );
  };

  const hotkeyRow = (slot, title, desc, placeholder) => el("div", { className: "panel-row" }, [
    el("div", { className: "row-copy" }, [
      el("div", { className: "row-title", id: `hotkey-title-${slot}`, text: title }),
      el("div", { className: "row-sub", text: desc }),
      makeHotkeyNoteHost(slot),
    ]),
    el("div", { className: "row-ctrl" }, hotkeyControls(slot, {
      className: "input input-sm mono",
      id: `input-${slot.replace("_", "-")}-hotkey`,
      "aria-label": title,
      labelId: `hotkey-title-${slot}`,
      noteId: `hotkey-note-${slot}`,
      value: d[`${slot}_hotkey`] || "",
      placeholder,
      onChange: (value) => setHotkeyDraft(slot, value),
      onBlur: (value) => validateHotkeyField(slot, value),
    })),
  ]);
  const secondaryMode = { mode: alternateModeShort };
  const hotkeyPanel = el("div", { className: "panel" }, [
    hotkeyRow(
      "toggle",
      t("general.toggleHotkeyTitle"),
      t("general.toggleHotkeyDesc"),
      isWindows() ? "ctrl+alt+r" : "f19",
    ),
    hotkeyRow(
      "hold",
      t("general.holdHotkeyTitle"),
      t("general.holdHotkeyDesc"),
      isWindows() ? "ctrl+win" : "fn",
    ),
    hotkeyRow(
      "secondary_toggle",
      t("general.secondaryToggleHotkeyTitle", secondaryMode),
      t("general.secondaryToggleHotkeyDesc", secondaryMode),
      t("common.optional"),
    ),
    hotkeyRow(
      "secondary_hold",
      t("general.secondaryHoldHotkeyTitle", secondaryMode),
      t("general.secondaryHoldHotkeyDesc", secondaryMode),
      t("common.optional"),
    ),
  ]);

  // App: overlay, sound, startup, language (the last two apply without saving)
  const uiPref = getUiLanguagePref();
  const sysLangName = detectSystemLanguage() === "de" ? t("general.uiLangNameDe") : t("general.uiLangNameEn");
  const appPanel = el("div", { className: "panel" }, [
    el("div", { className: "panel-row" }, [
      el("div", { className: "row-copy" }, [
        el("div", { className: "row-title", text: t("general.overlayTitle") }),
        el("div", { className: "row-sub", text: t("general.overlayDesc") }),
      ]),
      el("div", { className: "row-ctrl" }, [
        makeSwitch(d.overlay_enabled, t("general.overlayTitle"), (v) => setDraftField("overlay_enabled", v)),
      ]),
    ]),
    el("div", { className: "panel-row" }, [
      el("div", { className: "row-copy" }, [
        el("div", { className: "row-title", text: t("general.soundTitle") }),
        el("div", { className: "row-sub", text: t("general.soundDesc") }),
      ]),
      el("div", { className: "row-ctrl" }, [
        makeSwitch(d.sound_enabled, t("general.soundTitle"), (v) => setDraftField("sound_enabled", v)),
      ]),
    ]),
    markUsesProvider(
      el("div", { className: "panel-row" }, [
        el("div", { className: "row-copy" }, [
          el("div", { className: "row-title", text: t("general.showRtfTitle") }),
          el("div", { className: "row-sub", text: t("general.showRtfDesc") }),
        ]),
        el("div", { className: "row-ctrl" }, [
          makeSwitch(d.show_rtf, t("general.showRtfTitle"), (v) => setDraftField("show_rtf", v)),
        ]),
      ]),
    ),
    state.autostart?.supported
      ? el("div", { className: "panel-row" }, [
          el("div", { className: "row-copy" }, [
            el("div", { className: "row-title", text: t("general.autostartTitle") }),
            el("div", {
              className: "row-sub",
              text: t("general.autostartDesc"),
            }),
          ]),
          el("div", { className: "row-ctrl" }, [
            (() => {
              const isPending = state.autostartPending !== null;
              const checked = isPending ? state.autostartPending : Boolean(state.autostart.enabled);
              const sw = makeSwitch(checked, t("general.autostartTitle"), async (next) => {
                if (state.autostartPending !== null) return;
                state.autostartPending = next;
                sw.disabled = true;
                clearError();
                try {
                  state.autostart = await invoke("set_autostart", { enabled: next });
                  showToast(state.autostart.enabled ? t("general.autostartEnabled") : t("general.autostartDisabled"));
                } catch (err) {
                  showError(err);
                  state.autostart = await invoke("get_autostart").catch(() => state.autostart);
                } finally {
                  state.autostartPending = null;
                  const currentSw = document.getElementById("autostart-switch");
                  if (currentSw) {
                    currentSw.setAttribute("aria-checked", state.autostart?.enabled ? "true" : "false");
                    currentSw.disabled = false;
                  }
                }
              });
              sw.id = "autostart-switch";
              sw.disabled = isPending;
              return sw;
            })(),
          ]),
        ])
      : null,
    el("div", { className: "panel-row" }, [
      el("div", { className: "row-copy" }, [
        el("div", { className: "row-title", text: t("general.uiLangTitle") }),
        el("div", { className: "row-sub", text: t("general.uiLangDesc") }),
      ]),
      el("div", { className: "row-ctrl" }, [
        el("select", {
          className: "select",
          id: "setting-ui-language",
          "aria-label": t("general.uiLangTitle"),
          onChange: (e) => applyUiLanguageChange(e.target.value),
        }, [
          el("option", { value: "system", text: t("general.uiLangSystem", { lang: sysLangName }), selected: uiPref === "system" }),
          el("option", { value: "en", text: t("general.uiLangNameEn"), selected: uiPref === "en" }),
          el("option", { value: "de", text: t("general.uiLangNameDe"), selected: uiPref === "de" }),
        ]),
      ]),
    ]),
  ]);

  const apiKeyPanel = el("div", { className: "panel", id: "api-key-list" });
  renderApiKeyList(apiKeyPanel);

  const panels = {
    dictation: providerPanel,
    refine: refinePanel,
    hotkeys: hotkeyPanel,
    app: appPanel,
    keys: apiKeyPanel,
  };
  // The refinement tab disappears when recordings are only copied as files.
  if (state.generalTab === "refine" && !usesProvider) state.generalTab = "dictation";
  return el("div", { className: "page-stack settings" }, [
    renderTabBar({
      idPrefix: "general-tab",
      ariaLabel: t("general.tabsAria"),
      selected: state.generalTab,
      panelId: (id) => `general-panel-${id}`,
      onSelect: selectGeneralTab,
      items: GENERAL_TABS.map((id) => ({
        id,
        label: t(`general.tab.${id}`),
        badge: id === "keys"
          ? el("span", {
              className: "badge badge-warning",
              id: "general-keys-missing",
              hidden: true,
              text: t("apiKey.missing"),
            })
          : null,
        attrs: id === "refine"
          ? { hidden: !usesProvider, dataset: { requiresProvider: "1" } }
          : {},
      })),
    }),
    ...GENERAL_TABS.map((id) => el("section", {
      className: "section",
      id: `general-panel-${id}`,
      role: "tabpanel",
      "aria-labelledby": `general-tab-${id}`,
      hidden: id !== state.generalTab,
    }, [
      el("p", { className: "section-desc", text: t(`general.tabDesc.${id}`) }),
      panels[id],
    ])),
  ]);
}

function reconcileDownloadProgress(modelsPayload) {
  const active = new Set(modelsPayload?.active_downloads || []);
  for (const id of Object.keys(state.downloadProgress)) {
    if (!active.has(id) && !state.localDownloadsInFlight.has(id)) {
      delete state.downloadProgress[id];
    }
  }
}

function updateModelProgressInPlace(progress) {
  const metaNode = document.getElementById(`dl-meta-${progress.model_id}`);
  const barNode = document.getElementById(`dl-bar-${progress.model_id}`);
  if (!metaNode || !barNode) return false;
  const pct = progress.total_bytes
    ? Math.min(100, Math.round((progress.bytes_downloaded / progress.total_bytes) * 100))
    : 0;
  metaNode.textContent = t("models.downloading", {
    file: progress.file,
    index: progress.file_index,
    total: progress.total_files,
    pct,
  });
  barNode.value = pct;
  return true;
}

function renderModelsView() {
  const data = state.models;
  if (!data) return el("p", { className: "muted", text: t("models.scanning") });

  const stack = el("div", { className: "page-stack" });
  const caps = data.capabilities || {};

  stack.append(
    el("section", { className: "section" }, [
      el("div", { className: "panel" }, [
        el("div", { className: "metrics-grid" }, [
          el("div", { className: "metric-cell" }, [
            el("span", { className: "metric-label", text: "whisper-rs" }),
            el("span", { className: "metric-value", text: caps.whisper_compiled ? t("common.ready") : t("models.slimBuild") }),
          ]),
          el("div", { className: "metric-cell" }, [
            el("span", { className: "metric-label", text: caps.coreml_compiled ? "CoreML / sherpa" : "sherpa-onnx" }),
            el("span", {
              className: "metric-value",
              text: caps.coreml_compiled && caps.sherpa_compiled
                ? `${t("common.ready")} (ANE)`
                : (caps.coreml_compiled || caps.sherpa_compiled)
                ? t("common.ready")
                : t("models.slimBuild"),
            }),
          ]),
          el("div", { className: "metric-cell" }, [
            el("span", { className: "metric-label", text: t("models.installed") }),
            el("span", {
              className: "metric-value tabular",
              text: `${data.models.filter((m) => m.installed).length} / ${data.models.length}`,
            }),
          ]),
          el("div", { className: "metric-cell" }, [
            el("span", { className: "metric-label", text: t("models.loadedInRam") }),
            el("span", {
              className: "metric-value metric-text",
              title: data.loaded_model_id || t("common.none"),
              text: data.loaded_model_id || t("common.none"),
            }),
          ]),
        ]),
      ]),
    ]),
  );

  const rows = data.models.map((m) => {
    const downloading = data.active_downloads.includes(m.id)
      || state.localDownloadsInFlight.has(m.id)
      || Boolean(state.downloadProgress[m.id]);
    const prog = state.downloadProgress[m.id];
    const pct = prog && prog.total_bytes
      ? Math.min(100, Math.round((prog.bytes_downloaded / prog.total_bytes) * 100))
      : 0;
    const isActive = state.settings?.mode === "local" && state.settings?.local_model === m.id;
    const isStreamingPreview = m.engine === STREAMING_PREVIEW_ENGINE;

    const sourceLabel = m.source === "hugging_face_hub_cache"
      ? t("models.sourceHf")
      : m.source === "pulse_scribe_cache"
      ? t("models.sourceLocal")
      : null;

    const copy = el("div", { className: "row-copy" }, [
      el("div", { className: "row-title" }, [
        el("span", { text: m.display_name }),
        " ",
        isActive ? el("span", { className: "badge badge-success", text: t("common.active") }) : null,
        isStreamingPreview ? el("span", { className: "badge badge-neutral", text: t("models.livePreview") }) : null,
      ]),
      el("div", { className: "row-sub tabular" }, [
        el("span", { text: `${m.id} · ${m.installed_bytes ? formatBytes(m.installed_bytes) : `~${m.approx_size_mb} MB`}` }),
        sourceLabel ? el("span", { text: ` · ${sourceLabel}` }) : null,
      ]),
    ]);

    if (downloading) {
      copy.append(
        el("div", {
          className: "meta tabular",
          id: `dl-meta-${m.id}`,
          text: prog
            ? t("models.downloading", {
                file: prog.file,
                index: prog.file_index,
                total: prog.total_files,
                pct,
              })
            : t("models.startingDownload"),
        }),
        el("progress", {
          className: "progress-bar",
          id: `dl-bar-${m.id}`,
          max: 100,
          value: pct,
          "aria-label": t("models.progressAria", { name: m.display_name }),
        }),
      );
    }

    const controls = el("div", { className: "row-ctrl" });
    if (downloading) {
      controls.append(
        el("button", {
          type: "button",
          className: "btn btn-sm btn-danger-ghost",
          text: t("common.cancel"),
          onClick: () => runSafe(async () => {
            const cancelled = await invoke("cancel_model_download", { modelId: m.id });
            delete state.downloadProgress[m.id];
            if (cancelled) {
              showToast(t("models.cancelling", { id: m.id }));
            } else {
              const models = await invoke("list_local_models");
              reconcileDownloadProgress(models);
              state.models = models;
            }
            render();
          }),
        }),
      );
    } else if (m.installed) {
      if (!isStreamingPreview && !isActive) {
        controls.append(
          el("button", {
            type: "button",
            className: "btn btn-sm",
            text: t("models.useModel"),
            onClick: () => runSafe(async () => {
              state.settings = await invoke("save_settings", {
                patch: { mode: "local", local_model: m.id, api_keys: {} },
              });
              if (!state.dirtySettings) {
                state.draft = structuredClone(state.settings);
              } else if (state.draft) {
                state.draft.mode = "local";
                state.draft.local_model = m.id;
              }
              state.app = await invoke("get_app_state");
              showToast(t("models.switchedToast", { id: m.id }));
              render();
            }),
          }),
        );
      }
      if (m.source === "pulse_scribe_cache") {
        controls.append(
          el("button", {
            type: "button",
            className: "btn btn-sm btn-danger-ghost",
            "aria-label": t("models.deleteAria", { name: m.display_name }),
            onClick: () => runSafe(async () => {
              const ok = await confirmAction({
                title: t("models.deleteTitle", { name: m.display_name }),
                message: t("models.deleteMessage"),
                confirmLabel: t("models.deleteConfirm"),
                destructive: true,
              });
              if (!ok) return;
              state.models = await invoke("delete_local_model", { modelId: m.id });
              showToast(t("models.deletedToast", { id: m.id }));
              render();
            }),
          }, [icon("ic-trash", "ic ic-sm")]),
        );
      }
    } else {
      controls.append(
        el("button", {
          type: "button",
          className: "btn btn-sm",
          onClick: async () => {
            clearError();
            state.localDownloadsInFlight.add(m.id);
            state.downloadProgress[m.id] = {
              model_id: m.id,
              file: t("models.connecting"),
              file_index: 1,
              total_files: 1,
              bytes_downloaded: 0,
              total_bytes: 0,
            };
            render();
            try {
              const models = await invoke("download_local_model", { modelId: m.id });
              state.localDownloadsInFlight.delete(m.id);
              delete state.downloadProgress[m.id];
              reconcileDownloadProgress(models);
              state.models = models;
              showToast(t("models.downloadedToast", { name: m.display_name }));
              render();
            } catch (e) {
              state.localDownloadsInFlight.delete(m.id);
              delete state.downloadProgress[m.id];
              showError(e);
              const models = await invoke("list_local_models").catch(() => state.models);
              reconcileDownloadProgress(models);
              state.models = models;
              render();
            }
          },
        }, [icon("ic-download", "ic ic-sm"), el("span", { text: t("models.download") })]),
      );
    }

    return el("div", { className: "panel-row" }, [copy, controls]);
  });

  stack.append(
    el("section", { className: "section" }, [
      el("h2", { className: "section-title", text: t("models.catalogTitle") }),
      el("p", { className: "section-desc", text: t("models.catalogDesc") }),
      el("div", { className: "panel" }, rows),
    ]),
  );

  return stack;
}

function setPromptDraft(key, value) {
  state.promptDrafts[key] = value;
  state.promptsRev += 1;
  state.dirtyPrompts = true;
  updateDirtyBar();
}

function discardPrompts() {
  state.promptDrafts = { ...state.prompts.drafts };
  state.promptsRev += 1;
  state.dirtyPrompts = false;
}

async function savePromptsAction() {
  clearError();
  const saveRev = state.promptsRev;
  const submittedDrafts = { ...state.promptDrafts };
  await runSafe(async () => {
    const saved = await invoke("save_prompts", { drafts: submittedDrafts });
    state.prompts = saved;
    if (state.promptsRev === saveRev) {
      state.promptDrafts = { ...saved.drafts };
      state.dirtyPrompts = false;
      showToast(t("prompts.savedToast"));
      render();
    } else {
      state.dirtyPrompts = true;
      updateDirtyBar();
      showToast(t("prompts.savedPartialToast"));
    }
  });
}

// Tab buttons with arrow-key navigation. `items`: `{ id, label, badge?, attrs? }`.
function renderTabBar({ idPrefix, ariaLabel, items, selected, panelId, onSelect }) {
  const bar = el("div", {
    className: "tab-bar",
    role: "tablist",
    "aria-label": ariaLabel,
    onKeydown: (e) => {
      if (e.key !== "ArrowRight" && e.key !== "ArrowLeft") return;
      e.preventDefault();
      const tabs = [...bar.children].filter((tab) => !tab.hidden);
      const idx = tabs.findIndex((tab) => tab.getAttribute("aria-selected") === "true");
      const step = e.key === "ArrowRight" ? 1 : -1;
      tabs[(idx + step + tabs.length) % tabs.length].click();
    },
  }, items.map((item) => el("button", {
    type: "button",
    role: "tab",
    id: `${idPrefix}-${item.id}`,
    tabindex: item.id === selected ? "0" : "-1",
    className: `tab-btn${item.id === selected ? " active" : ""}`,
    "aria-selected": item.id === selected ? "true" : "false",
    "aria-controls": panelId(item.id),
    onClick: () => onSelect(item.id),
    ...item.attrs,
  }, [el("span", { text: item.label }), item.badge ?? null])));
  return bar;
}

function renderPromptsView() {
  const data = state.prompts;
  if (!data) return el("p", { className: "muted", text: t("prompts.loading") });

  const currentCtx = data.contexts.find((c) => c.key === state.activePromptTab) || data.contexts[0];
  const currentLoc = localizePromptContext(currentCtx);
  const defaultVal = data.defaults[currentCtx.key] ?? "";
  const isModified = (key) => (state.promptDrafts[key] ?? "") !== (data.defaults[key] ?? "");

  const switchPromptTab = (key) => {
    state.activePromptTab = key;
    render();
    document.getElementById(`prompt-tab-${key}`)?.focus();
  };

  const renderTabs = () => renderTabBar({
    idPrefix: "prompt-tab",
    ariaLabel: t("prompts.contextsAria"),
    selected: currentCtx.key,
    panelId: () => "prompt-tabpanel",
    onSelect: switchPromptTab,
    items: data.contexts.map((ctx) => ({
      id: ctx.key,
      label: localizePromptContext(ctx).label,
      badge: isModified(ctx.key)
        ? el("span", { className: "badge badge-warning", text: t("common.custom") })
        : null,
    })),
  });
  const renderHeadStatus = () => isModified(currentCtx.key)
    ? el("button", {
        type: "button",
        className: "btn btn-sm btn-ghost",
        id: "prompt-head-status",
        text: t("prompts.revertSection"),
        onClick: () => {
          setPromptDraft(currentCtx.key, defaultVal);
          render();
        },
      })
    : el("span", {
        className: "badge badge-neutral",
        id: "prompt-head-status",
        text: t("common.default"),
      });

  return el("div", { className: "page-stack fill-page" }, [
    el("section", { className: "section" }, [
      renderTabs(),
      el("div", {
        className: "panel",
        id: "prompt-tabpanel",
        role: "tabpanel",
        "aria-labelledby": `prompt-tab-${currentCtx.key}`,
      }, [
        el("div", { className: "panel-row stack" }, [
          el("div", { className: "section-head" }, [
            el("div", { className: "row-title", text: currentLoc.label }),
            renderHeadStatus(),
          ]),
          el("p", { className: "section-desc", text: currentLoc.description }),
          el("textarea", {
            className: "textarea",
            id: "prompt-editor",
            "aria-label": t("prompts.editorAria", { label: currentLoc.label }),
            value: state.promptDrafts[currentCtx.key] ?? "",
            onInput: (e) => {
              const wasModified = isModified(currentCtx.key);
              setPromptDraft(currentCtx.key, e.target.value);
              if (isModified(currentCtx.key) === wasModified) return;
              document.querySelector(".tab-bar")?.replaceWith(renderTabs());
              document.getElementById("prompt-head-status")?.replaceWith(renderHeadStatus());
            },
          }),
        ]),
      ]),
    ]),
  ]);
}

function markVocabularyChanged() {
  state.vocabRev += 1;
  state.dirtyVocab = true;
  updateDirtyBar();
}

function discardVocabulary() {
  state.vocabKeywords = [...state.vocabulary.keywords];
  state.vocabRev += 1;
  state.dirtyVocab = false;
}

async function saveVocabularyAction() {
  clearError();
  const saveRev = state.vocabRev;
  const submittedText = state.vocabKeywords.join("\n");
  await runSafe(async () => {
    const saved = await invoke("save_vocabulary", { rawText: submittedText });
    state.vocabulary = saved;
    if (state.vocabRev === saveRev) {
      state.vocabKeywords = [...saved.keywords];
      state.dirtyVocab = false;
      showToast(t("vocab.savedToast", { count: state.vocabKeywords.length }));
      render();
    } else {
      state.dirtyVocab = true;
      updateDirtyBar();
      showToast(t("vocab.savedPartialToast"));
    }
  });
}

function renderVocabularyView() {
  const data = state.vocabulary;
  if (!data) return el("p", { className: "muted", text: t("vocab.loading") });

  const countBadge = el("span", { className: "badge tabular" });
  const chipsHost = el("div", { className: "panel-row stack" });

  const refreshVocabDom = () => {
    const count = state.vocabKeywords.length;
    const overLocal = count > data.local_limit;
    const overDeepgram = count > data.deepgram_limit;
    countBadge.className = `badge tabular ${overDeepgram ? "badge-error" : overLocal ? "badge-warning" : "badge-neutral"}`;
    countBadge.textContent = t("vocab.count", {
      count,
      local: data.local_limit,
      deepgram: data.deepgram_limit,
    });

    if (count === 0) {
      chipsHost.replaceChildren(
        el("div", { className: "empty-state" }, [
          icon("ic-book"),
          el("h3", { text: t("vocab.emptyTitle") }),
          el("p", { text: t("vocab.emptyDesc") }),
        ]),
      );
    } else {
      chipsHost.replaceChildren(
        el("div", { className: "chip-list" }, state.vocabKeywords.map((kw, idx) =>
          el("span", { className: "chip" }, [
            el("span", { text: kw }),
            el("button", {
              type: "button",
              className: "chip-remove",
              "aria-label": t("vocab.removeAria", { term: kw }),
              onClick: () => {
                state.vocabKeywords.splice(idx, 1);
                markVocabularyChanged();
                refreshVocabDom();
              },
            }, [icon("ic-x", "ic ic-sm")]),
          ]),
        )),
      );
    }
  };

  const addInput = el("input", {
    className: "input input-wide",
    id: "vocab-add-input",
    type: "text",
    "aria-label": t("vocab.inputAria"),
    placeholder: t("vocab.inputPlaceholder"),
    onKeydown: (e) => {
      if (e.key === "Enter") {
        e.preventDefault();
        addTermsFromInput();
      }
    },
  });

  const addTermsFromInput = () => {
    const raw = addInput.value.trim();
    if (!raw) return;
    const incoming = raw.split(/[\n,]+/).map((s) => s.trim()).filter(Boolean);
    const seen = new Set(state.vocabKeywords.map((k) => k.toLowerCase()));
    let changed = false;
    for (const term of incoming) {
      if (!seen.has(term.toLowerCase())) {
        state.vocabKeywords.push(term);
        seen.add(term.toLowerCase());
        changed = true;
      }
    }
    if (changed) markVocabularyChanged();
    addInput.value = "";
    refreshVocabDom();
    addInput.focus();
  };

  refreshVocabDom();

  return el("div", { className: "page-stack" }, [
    el("section", { className: "section" }, [
      el("div", { className: "section-head" }, [
        el("h2", { className: "section-title", text: t("vocab.sectionTitle") }),
        countBadge,
      ]),
      el("p", { className: "section-desc", text: t("vocab.sectionDesc") }),
      el("div", { className: "panel" }, [
        el("div", { className: "panel-row" }, [
          addInput,
          el("button", {
            type: "button",
            className: "btn",
            onClick: addTermsFromInput,
          }, [icon("ic-plus", "ic ic-sm"), el("span", { text: t("common.add") })]),
        ]),
        chipsHost,
      ]),
    ]),
  ]);
}

function renderHistoryList(container) {
  const q = state.historyQuery.trim().toLowerCase();
  const filtered = state.history.filter((entry) => {
    if (state.historyFilter === "refined" && !entry.refined) return false;
    if (!q) return true;
    return (entry.text || "").toLowerCase().includes(q)
      || (entry.app || "").toLowerCase().includes(q)
      || (entry.mode || "").toLowerCase().includes(q);
  });

  if (filtered.length === 0) {
    container.replaceChildren(
      el("div", { className: "panel" }, [
        el("div", { className: "empty-state" }, [
          icon("ic-clock"),
          el("h3", { text: q ? t("history.emptyMatchTitle") : t("history.emptyTitle") }),
          el("p", {
            text: q ? t("history.emptyMatchDesc") : t("history.emptyDesc"),
          }),
        ]),
      ]),
    );
    return;
  }

  const groups = new Map();
  for (const item of filtered) {
    const day = formatDayHeading(item.timestamp);
    if (!groups.has(day)) groups.set(day, []);
    groups.get(day).push(item);
  }

  const sections = [];
  for (const [day, items] of groups.entries()) {
    const rows = items.map((entry) => {
      const mode = entry.mode === "audio_clipboard"
        ? t("recordingMode.short.audio_clipboard")
        : entry.mode;
      const metaParts = [formatTimeOnly(entry.timestamp), mode, entry.language, entry.app].filter(Boolean);
      const key = `${entry.timestamp}|${entry.text}`;
      const textNode = el("div", {
        className: "history-text",
        text: entry.text,
        dataset: { matchAt: q ? (entry.text || "").toLowerCase().indexOf(q) : -1 },
      });
      const toggle = el("button", { type: "button", className: "link-btn history-toggle", hidden: true });
      const setExpanded = (expanded) => {
        textNode.classList.toggle("clamped", !expanded);
        toggle.setAttribute("aria-expanded", expanded ? "true" : "false");
        toggle.textContent = expanded ? t("history.showLess") : t("history.showMore");
        if (expanded) toggle.hidden = false;
      };
      setExpanded(state.expandedHistory.has(key));
      toggle.addEventListener("click", () => {
        const expanded = textNode.classList.contains("clamped");
        if (expanded) state.expandedHistory.add(key);
        else state.expandedHistory.delete(key);
        delete textNode.dataset.matchAt; // The user decides from here on.
        setExpanded(expanded);
      });
      textNode.expand = () => setExpanded(true);
      return el("div", { className: "panel-row history-row" }, [
        el("div", { className: "row-copy" }, [
          textNode,
          el("div", { className: "row-sub tabular" }, [
            el("span", { text: metaParts.join(" · ") }),
            entry.refined ? " " : null,
            entry.refined ? el("span", { className: "badge badge-neutral", text: t("history.refinedBadge") }) : null,
            toggle,
          ]),
        ]),
        el("div", { className: "row-ctrl" }, [
          el("button", {
            type: "button",
            className: "icon-btn",
            "aria-label": t("history.copyAria"),
            title: t("common.copy"),
            onClick: () => runSafe(async () => {
              await invoke("copy_text_to_clipboard", { text: entry.text });
              showToast(t("history.copiedToast"));
            }),
          }, [icon("ic-copy", "ic ic-sm")]),
          el("button", {
            type: "button",
            className: "icon-btn",
            "aria-label": t("history.deleteAria"),
            title: t("common.delete"),
            onClick: () => runSafe(async () => {
              await invoke("delete_history_entry", { timestamp: entry.timestamp, text: entry.text });
              state.history = await invoke("get_history", { limit: 200 });
              showToast(t("history.deletedToast"));
              renderHistoryList(container);
              renderTopbarActions();
            }),
          }, [icon("ic-trash", "ic ic-sm")]),
        ]),
      ]);
    });

    sections.push(
      el("section", { className: "section" }, [
        el("div", { className: "day-head" }, [
          el("span", { className: "day-title", text: day }),
          el("span", {
            className: "meta tabular",
            text: items.length === 1 ? t("history.entryOne") : t("history.entryMany", { count: items.length }),
          }),
        ]),
        el("div", { className: "panel" }, rows),
      ]),
    );
  }
  container.replaceChildren(...sections);
  syncHistoryToggles(container);
}

// Offers "Show more" only where text is cut off, and expands entries whose search match is hidden.
// Reads all sizes first to lay out once.
function syncHistoryToggles(container) {
  if (!container.isConnected) return;
  const measured = [...container.querySelectorAll(".history-text.clamped")].map((node) => {
    const cut = node.scrollHeight > node.clientHeight + 1;
    const matchAt = Number(node.dataset.matchAt ?? -1);
    if (!cut || matchAt < 0) return { node, cut, matchHidden: false };
    const range = document.createRange();
    // Lowercasing can lengthen text ("İ"), so the offset may lie past the end.
    const offset = Math.min(matchAt, node.firstChild.length - 1);
    range.setStart(node.firstChild, offset);
    range.setEnd(node.firstChild, offset + 1);
    const matchTop = range.getBoundingClientRect().top;
    return { node, cut, matchHidden: matchTop >= node.getBoundingClientRect().bottom - 1 };
  });
  for (const { node, cut, matchHidden } of measured) {
    if (matchHidden) node.expand();
    else node.parentElement.querySelector(".history-toggle").hidden = !cut;
  }
}

function renderHistoryView() {
  const stack = el("div", { className: "page-stack" });
  const listContainer = el("div", { className: "page-stack", id: "history-list" });

  const searchInput = el("input", {
    className: "input",
    id: "history-search",
    type: "search",
    value: state.historyQuery,
    placeholder: t("history.searchPlaceholder"),
    "aria-label": t("history.searchAria"),
    onInput: (e) => {
      state.historyQuery = e.target.value;
      renderHistoryList(listContainer);
    },
  });

  const btnAll = el("button", {
    type: "button",
    className: `seg-btn${state.historyFilter === "all" ? " active" : ""}`,
    "aria-pressed": state.historyFilter === "all" ? "true" : "false",
    text: t("history.filterAll"),
    onClick: () => setFilter("all"),
  });
  const btnRefined = el("button", {
    type: "button",
    className: `seg-btn${state.historyFilter === "refined" ? " active" : ""}`,
    "aria-pressed": state.historyFilter === "refined" ? "true" : "false",
    text: t("history.filterRefined"),
    onClick: () => setFilter("refined"),
  });

  const setFilter = (next) => {
    state.historyFilter = next;
    btnAll.classList.toggle("active", next === "all");
    btnAll.setAttribute("aria-pressed", next === "all" ? "true" : "false");
    btnRefined.classList.toggle("active", next === "refined");
    btnRefined.setAttribute("aria-pressed", next === "refined" ? "true" : "false");
    renderHistoryList(listContainer);
  };

  stack.append(
    el("div", { className: "toolbar" }, [
      el("div", { className: "search-wrap" }, [icon("ic-search", "ic ic-sm"), searchInput]),
      el("div", { className: "segmented", role: "group", "aria-label": t("history.filterAria") }, [btnAll, btnRefined]),
    ]),
    listContainer,
  );

  renderHistoryList(listContainer);
  // Runs once the list is on the page, and again when the window width changes.
  new ResizeObserver(() => syncHistoryToggles(listContainer)).observe(listContainer);
  return stack;
}

async function setOnboardingStepAction(stepId) {
  state.onboardingStep = stepId;
  await syncTestHotkeyMode("onboarding");
  try {
    await invoke("set_onboarding_state", { step: stepId, choice: state.onboardingChoice });
    if (state.app) {
      state.app.onboarding_step = stepId;
      state.app.onboarding_choice = state.onboardingChoice;
    }
  } catch { /* ignore */ }
  render();
}

function renderOnboardingView() {
  const stack = el("div", { className: "page-stack" });
  const currentIdx = Math.max(0, ONBOARDING_STEP_IDS.indexOf(state.onboardingStep));

  stack.append(
    el("div", { className: "stepper", role: "list" }, ONBOARDING_STEP_IDS.map((stepId, i) =>
      el("span", {
        role: "listitem",
        className: `step-pill${i === currentIdx ? " active" : i < currentIdx ? " done" : ""}`,
        "aria-current": i === currentIdx ? "step" : null,
        text: t(`onboarding.step.${stepId}`),
      }),
    )),
  );

  const panel = el("div", { className: "panel" });
  const step = state.onboardingStep;

  if (step === "choose_goal") {
    const choices = ["fast", "private", "advanced"].map((id) => ({
      id,
      title: t(`onboarding.choice.${id}.title`),
      desc: t(`onboarding.choice.${id}.desc`),
    }));
    panel.append(
      el("div", { className: "panel-row stack" }, [
        el("h2", { className: "section-title", text: t("onboarding.goalTitle") }),
        el("p", { className: "section-desc", text: t("onboarding.goalDesc") }),
        el("div", { className: "choice-grid" }, choices.map((c) => {
          const selected = state.onboardingChoice === c.id;
          return el("button", {
            type: "button",
            className: `choice-card${selected ? " selected" : ""}`,
            "aria-pressed": selected ? "true" : "false",
            onClick: () => { state.onboardingChoice = c.id; render(); },
          }, [
            el("div", { className: "row-title", text: c.title }),
            el("div", { className: "row-sub", text: c.desc }),
          ]);
        })),
      ]),
    );
  } else if (step === "permissions") {
    const perms = state.permissions || { microphone: "unknown", accessibility: false, input_monitoring: false };
    const permRow = (kind, title, desc, granted) => el("div", { className: "panel-row" }, [
      el("div", { className: "row-copy" }, [
        el("div", { className: "row-title", text: title }),
        el("div", { className: "row-sub", text: desc }),
      ]),
      el("div", { className: "row-ctrl" }, [
        el("span", {
          className: `badge ${granted ? "badge-success" : "badge-warning"}`,
          text: granted ? t("onboarding.perm.granted") : t("onboarding.perm.required"),
        }),
        !granted ? el("button", {
          type: "button",
          className: "btn btn-sm",
          text: t("onboarding.perm.request"),
          onClick: () => runSafe(async () => {
            await invoke("request_permission", { kind });
            state.permissions = await invoke("check_permissions");
            updateDaemonBadge();
            render();
          }),
        }) : null,
        !granted ? el("button", {
          type: "button",
          className: "btn btn-sm btn-ghost",
          text: t("onboarding.perm.openSettings"),
          onClick: () => runSafe(() => invoke("open_privacy_settings", { kind })),
        }) : null,
      ]),
    ]);
    panel.append(
      permRow("microphone", t("onboarding.perm.mic.title"), t("onboarding.perm.mic.desc"), perms.microphone === "authorized"),
      permRow("accessibility", t("onboarding.perm.acc.title"), t("onboarding.perm.acc.desc"), perms.accessibility),
      permRow("input_monitoring", t("onboarding.perm.input.title"), t("onboarding.perm.input.desc"), perms.input_monitoring),
    );
  } else if (step === "hotkey") {
    const wizBadge = (res) => {
      if (!res || !res.message) return null;
      const cls = res.level === "error" ? "badge-error" : res.level === "warning" ? "badge-warning" : "badge-success";
      return el("span", { className: `badge ${cls}`, text: localizeHotkeyMessage(res.message) });
    };
    const hotkeyField = (slot, title) => el("div", { className: "field" }, [
      el("label", { for: `wiz-${slot}`, id: `wiz-label-${slot}`, text: title }),
      el("div", { className: "field-row" }, hotkeyControls(slot, {
        className: "input mono",
        id: `wiz-${slot}`,
        labelId: `wiz-label-${slot}`,
        noteId: `wiz-hotkey-note-${slot}`,
        value: state.onboardingHotkeys[slot],
        onChange: (value) => {
          state.onboardingHotkeys[slot] = value;
          state.onboardingHotkeyValidation[slot] = null;
          document.getElementById(`wiz-hotkey-note-${slot}`)?.replaceChildren();
        },
      })),
      el("div", { className: "row-note", id: `wiz-hotkey-note-${slot}` }, [wizBadge(state.onboardingHotkeyValidation[slot])]),
    ]);
    panel.append(
      el("div", { className: "panel-row stack" }, [
        el("h2", { className: "section-title", text: t("onboarding.hotkeyTitle") }),
        el("div", { className: "field-grid" }, [
          hotkeyField("toggle", t("general.toggleHotkeyTitle")),
          hotkeyField("hold", t("general.holdHotkeyTitle")),
        ]),
      ]),
    );
  } else if (step === "test_dictation") {
    const transcript = state.app?.last_test_transcript;
    const testErr = state.app?.last_test_error;
    const st = state.app?.daemon_state || "idle";
    const isRecording = st === "listening" || st === "recording";
    const isProcessing = st === "transcribing" || st === "refining";
    panel.append(
      el("div", { className: "panel-row stack" }, [
        el("h2", { className: "section-title", text: t("onboarding.testTitle") }),
        el("p", {
          className: "section-desc",
          text: t("onboarding.testDesc"),
        }),
        el("div", { className: "row-ctrl" }, [
          isRecording
            ? el("button", {
                type: "button",
                className: "btn btn-danger",
                onClick: () => runSafe(() => invoke("toggle_dictation")),
              }, [icon("ic-square", "ic ic-sm"), el("span", { text: t("onboarding.testStop") })])
            : isProcessing
            ? el("button", {
                type: "button",
                className: "btn btn-danger",
                onClick: () => runSafe(() => invoke("cancel_dictation")),
              }, [icon("ic-x", "ic ic-sm"), el("span", { text: t("onboarding.testCancel") })])
            : el("button", {
                type: "button",
                className: "btn btn-primary",
                onClick: () => runSafe(() => invoke("start_test_dictation")),
              }, [icon("ic-mic", "ic ic-sm"), el("span", { text: t("onboarding.testStart") })]),
        ]),
        transcript ? el("pre", { className: "code-pre", text: transcript }) : null,
        testErr ? el("span", { className: "badge badge-error", text: testErr }) : null,
      ]),
    );
  } else {
    const toggleText = state.settings?.toggle_hotkey || t("common.notSet");
    const holdText = state.settings?.hold_hotkey || t("common.notSet");
    panel.append(
      el("div", { className: "panel-row stack" }, [
        el("h2", { className: "section-title", text: t("onboarding.readyTitle") }),
        el("p", {
          className: "section-desc",
          text: t("onboarding.readyDesc"),
        }),
        el("div", { className: "row-sub" }, [
          t("onboarding.toggleLabel"),
          el("span", { className: "kbd", text: toggleText }),
          t("onboarding.holdLabel"),
          el("span", { className: "kbd", text: holdText }),
        ]),
      ]),
    );
  }

  const navBar = el("div", { className: "panel-row" }, [
    currentIdx > 0
      ? el("button", {
          type: "button",
          className: "btn btn-ghost",
          text: t("common.back"),
          onClick: () => setOnboardingStepAction(ONBOARDING_STEP_IDS[currentIdx - 1]),
        })
      : el("span"),
    currentIdx < ONBOARDING_STEP_IDS.length - 1
      ? el("button", {
          type: "button",
          className: "btn btn-primary",
          text: t("common.continue"),
          onClick: () => runSafe(async () => {
            clearError();
            if (step === "choose_goal") {
              const patch = state.onboardingChoice === "private"
                ? { mode: "local", refine: false, api_keys: {} }
                : { mode: "deepgram", api_keys: {} };
              state.settings = await invoke("save_settings", { patch });
              if (!state.dirtySettings) state.draft = structuredClone(state.settings);
            } else if (step === "hotkey") {
              const toggleVal = state.onboardingHotkeys.toggle;
              const holdVal = state.onboardingHotkeys.hold;
              const validation = await validateAllHotkeys({
                toggle_hotkey: toggleVal,
                hold_hotkey: holdVal,
                secondary_toggle_hotkey: state.settings?.secondary_toggle_hotkey ?? "",
                secondary_hold_hotkey: state.settings?.secondary_hold_hotkey ?? "",
              });
              state.onboardingHotkeyValidation = {
                toggle: validation.toggle,
                hold: validation.hold,
              };
              const invalid = validation.toggle?.level === "error"
                ? validation.toggle
                : validation.hold?.level === "error"
                ? validation.hold
                : null;
              if (invalid) {
                showError(invalid.message || t("onboarding.hotkeyInvalid"));
                render();
                return;
              }
              state.settings = await invoke("save_settings", {
                patch: {
                  toggle_hotkey: toggleVal,
                  hold_hotkey: holdVal,
                  api_keys: {},
                },
              });
              state.onboardingHotkeyValidation = { toggle: null, hold: null };
              if (!state.dirtySettings) state.draft = structuredClone(state.settings);
            }
            await setOnboardingStepAction(ONBOARDING_STEP_IDS[currentIdx + 1]);
          }),
        })
      : el("button", {
          type: "button",
          className: "btn btn-primary",
          text: t("onboarding.finish"),
          onClick: () => runSafe(async () => {
            await invoke("set_onboarding_state", { step: "done", choice: state.onboardingChoice });
            state.onboardingStep = "choose_goal";
            state.app = await invoke("get_app_state");
            showToast(t("onboarding.completeToast"));
            await navigate("general");
          }),
        }),
  ]);
  panel.append(navBar);

  stack.append(panel);
  return stack;
}

function renderDiagnosticsView() {
  const stack = el("div", { className: "page-stack" });
  const app = state.app || {};
  const status = localizeDaemonStatus(app);
  const perms = state.permissions || { microphone: "unknown", accessibility: false, input_monitoring: false };
  const isError = app.daemon_state === "error";
  const missingPerms = perms.microphone !== "authorized" || !perms.accessibility || !perms.input_monitoring;

  const verdictCls = isError ? "error" : missingPerms ? "warn" : "";
  const verdictText = isError
    ? t("diag.verdictError")
    : missingPerms
    ? t("diag.verdictPerms")
    : t("diag.verdictOk");

  stack.append(
    el("div", { className: "verdict" }, [
      el("span", { className: `verdict-icon ${verdictCls}` }, [
        icon(isError ? "ic-alert" : missingPerms ? "ic-shield" : "ic-check"),
      ]),
      el("div", {}, [
        el("h2", { className: "verdict-title", text: verdictText }),
        el("div", { className: "meta", text: status.hint }),
      ]),
    ]),
  );

  stack.append(
    el("div", { className: "panel" }, [
      el("div", { className: "metrics-grid" }, [
        el("div", { className: "metric-cell" }, [
          el("span", { className: "metric-label", text: t("diag.metricVersion") }),
          el("span", { className: "metric-value tabular", text: `v${app.version || FALLBACK_APP_VERSION}` }),
        ]),
        el("div", { className: "metric-cell" }, [
          el("span", { className: "metric-label", text: t("diag.metricPlatform") }),
          el("span", { className: "metric-value", text: (app.platform || "desktop").toUpperCase() }),
        ]),
        el("div", { className: "metric-cell" }, [
          el("span", { className: "metric-label", text: t("diag.metricProvider") }),
          el("span", {
            className: "metric-value metric-text",
            text: app.recording_mode === "audio_clipboard"
              ? t("diag.modeAudioClipboard")
              : (app.mode || "deepgram"),
          }),
        ]),
        el("div", { className: "metric-cell" }, [
          el("span", { className: "metric-label", text: t("diag.metricModels") }),
          el("span", {
            className: "metric-value tabular",
            text: String((state.models?.models || []).filter((m) => m.installed).length),
          }),
        ]),
      ]),
    ]),
  );

  const upd = state.updateState;
  const updStatus = upd?.status || "idle";
  const updBusy = updStatus === "checking" || updStatus === "downloading" || updStatus === "preparing";
  const curVer = upd?.current_version || app.version || FALLBACK_APP_VERSION;
  const latVer = upd?.latest_version || "";
  const updateSubtitle = (() => {
    if (!upd) return t("diag.checkPrompt");
    if (updStatus === "checking") return t("diag.checkingUpdates");
    if (updStatus === "downloading") {
      return t("diag.downloadingUpdate", { latest: latVer, percent: upd.percent ?? 0 });
    }
    if (updStatus === "preparing") return t("diag.preparingUpdate", { latest: latVer });
    if (updStatus === "ready") {
      return upd.automatic
        ? t("diag.updateReadyAuto", { latest: latVer })
        : t("diag.updateReadyManual", { latest: latVer });
    }
    if (updStatus === "available") {
      return t("diag.updateAvailable", { latest: latVer, current: curVer });
    }
    if (updStatus === "error" && upd.manual && upd.error) return upd.error;
    if (updStatus === "idle" && latVer) return t("diag.upToDate", { current: curVer });
    return t("diag.checkPrompt");
  })();

  const updateControls = [];
  if (updStatus === "ready") {
    updateControls.push(
      el("button", {
        type: "button",
        className: "btn btn-sm btn-primary",
        id: "btn-install-update",
        text: upd.automatic ? t("diag.restartAndInstall") : t("diag.openInstaller"),
        onClick: () => runSafe(async () => {
          clearError();
          if (!(await confirmUnsavedChanges())) return; // The restart would lose them.
          const wasAuto = Boolean(state.updateState?.automatic);
          const next = await invoke("install_update");
          state.updateState = next;
          showToast(wasAuto ? t("diag.toastRestarting") : t("diag.toastInstallerOpened"));
          updateDaemonBadge();
          render();
        }),
      }),
    );
  } else if (updStatus === "available") {
    if (upd.can_install_in_app && upd.asset_name) {
      updateControls.push(
        el("button", {
          type: "button",
          className: "btn btn-sm btn-primary",
          id: "btn-download-update",
          text: t("diag.downloadUpdate"),
          onClick: () => runSafe(async () => {
            clearError();
            const next = await invoke("download_update");
            state.updateState = next;
            if (next.status === "error" && next.error) showError(next.error);
            updateDaemonBadge();
            render();
          }),
        }),
      );
    } else if (upd.release_url) {
      updateControls.push(
        el("button", {
          type: "button",
          className: "btn btn-sm btn-primary",
          text: t("diag.downloadRelease"),
          onClick: () => runSafe(() => invoke("open_release_url", { url: upd.release_url })),
        }),
      );
    }
  } else if (updStatus === "error" && upd.manual) {
    const canRetryDownload = upd.error_context === "download" && upd.can_install_in_app && upd.asset_name;
    updateControls.push(
      el("button", {
        type: "button",
        className: "btn btn-sm btn-primary",
        id: "btn-retry-update",
        text: t("diag.retryUpdate"),
        onClick: () => runSafe(async () => {
          clearError();
          const next = await invoke(canRetryDownload ? "download_update" : "check_for_updates");
          state.updateState = next;
          if (next.status === "error" && next.error) showError(next.error);
          else if (next.status === "idle") showToast(t("diag.toastUpToDate"));
          updateDaemonBadge();
          render();
        }),
      }),
    );
  }

  if (upd?.release_url && (updStatus === "available" || updStatus === "ready") && upd.can_install_in_app) {
    updateControls.push(
      el("button", {
        type: "button",
        className: "btn btn-sm",
        text: t("diag.releasePage"),
        onClick: () => runSafe(() => invoke("open_release_url", { url: upd.release_url })),
      }),
    );
  }

  if (updStatus !== "ready") {
    updateControls.push(
      el("button", {
        type: "button",
        className: "btn btn-sm",
        id: "btn-check-updates",
        disabled: updBusy,
        text: updStatus === "checking" ? t("diag.checkingUpdates") : t("diag.checkForUpdates"),
        onClick: () => runSafe(async () => {
          clearError();
          const next = await invoke("check_for_updates");
          state.updateState = next;
          if (next.status === "error" && next.error) {
            showError(next.error);
          } else if (next.status === "available" || next.status === "ready") {
            showToast(t("diag.toastUpdateAvailable"));
          } else if (next.status === "idle") {
            showToast(t("diag.toastUpToDate"));
          }
          updateDaemonBadge();
          render();
        }),
      }),
    );
  }

  const updateRowCopy = [
    el("div", { className: "row-title", text: t("diag.softwareUpdates") }),
    el("div", { className: "row-sub", id: "update-status-text", text: updateSubtitle }),
  ];
  if (updStatus === "downloading" || updStatus === "preparing") {
    const bar = el("progress", {
      className: "progress-bar",
      id: "update-progress-bar",
      max: "100",
    });
    bar.value = upd?.percent ?? 0;
    updateRowCopy.push(el("div", { className: "row-note" }, [bar]));
  }

  const updatePanelRows = [
    el("div", { className: "panel-row" }, [
      el("div", { className: "row-copy" }, updateRowCopy),
      el("div", { className: "row-ctrl" }, updateControls),
    ]),
  ];

  if (upd?.release_notes && (updStatus === "available" || updStatus === "downloading" || updStatus === "preparing" || updStatus === "ready")) {
    updatePanelRows.push(
      el("details", { className: "panel-details", open: updStatus === "ready" || updStatus === "available" }, [
        el("summary", {}, [
          el("div", {}, [
            el("div", { className: "row-title", text: t("diag.whatsNew", { latest: latVer }) }),
          ]),
          icon("ic-chevron-right", "ic chev"),
        ]),
        el("div", { className: "details-body" }, [
          el("pre", { className: "code-pre", text: upd.release_notes }),
        ]),
      ]),
    );
  }

  updatePanelRows.push(
    el("div", { className: "panel-row" }, [
      el("div", { className: "row-copy" }, [
        el("div", { className: "row-title", text: t("diag.configDirTitle") }),
        el("div", { className: "row-sub mono", text: app.config_dir || "~/.pulsescribe" }),
      ]),
      el("div", { className: "row-ctrl" }, [
        el("button", {
          type: "button",
          className: "btn btn-sm",
          text: t("common.open"),
          onClick: () => runSafe(() => invoke("open_config_dir")),
        }),
      ]),
    ]),
  );

  stack.append(
    el("section", { className: "section" }, [
      el("h2", { className: "section-title", text: t("diag.updatesSection") }),
      el("div", { className: "panel" }, updatePanelRows),
    ]),
  );

  if (state.diagnostics) {
    stack.append(
      el("div", { className: "panel" }, [
        el("details", { className: "panel-details", open: true }, [
          el("summary", {}, [
            el("div", {}, [
              el("div", { className: "row-title", text: t("diag.exportedBundle") }),
              el("div", { className: "row-sub mono", text: state.diagnostics.path }),
            ]),
            icon("ic-chevron-right", "ic chev"),
          ]),
          el("div", { className: "details-body" }, [
            el("pre", { className: "code-pre", text: state.diagnostics.preview }),
          ]),
        ]),
      ]),
    );
  }

  return stack;
}

function formatReleaseDate(isoDate) {
  if (!isoDate) return "";
  const match = /^(\d{4})-(\d{2})-(\d{2})$/.exec(isoDate.trim());
  if (!match) return isoDate;
  const dt = new Date(Date.UTC(Number(match[1]), Number(match[2]) - 1, Number(match[3])));
  if (Number.isNaN(dt.getTime())) return isoDate;
  const locale = document.documentElement.lang === "de" ? "de-DE" : "en-US";
  try {
    return new Intl.DateTimeFormat(locale, {
      year: "numeric",
      month: "short",
      day: "numeric",
      timeZone: "UTC",
    }).format(dt);
  } catch {
    return isoDate;
  }
}

function appendInlineMarkdown(parent, text) {
  if (!text) return;
  const pattern = /(\*\*[^*]+\*\*|`[^`]+`)/g;
  let lastIndex = 0;
  let match;
  while ((match = pattern.exec(text)) !== null) {
    if (match.index > lastIndex) {
      parent.append(document.createTextNode(text.slice(lastIndex, match.index)));
    }
    const token = match[0];
    if (token.startsWith("**") && token.endsWith("**")) {
      parent.append(el("strong", { text: token.slice(2, -2) }));
    } else if (token.startsWith("`") && token.endsWith("`")) {
      parent.append(el("code", { className: "inline-code", text: token.slice(1, -1) }));
    }
    lastIndex = pattern.lastIndex;
  }
  if (lastIndex < text.length) {
    parent.append(document.createTextNode(text.slice(lastIndex)));
  }
}

function renderChangelogView() {
  const stack = el("div", { className: "page-stack" });
  const entries = Array.isArray(state.changelog) ? state.changelog : [];
  const currentVersion = String(state.app?.version || "").replace(/^v/i, "");

  if (entries.length === 0) {
    stack.append(
      el("div", { className: "panel" }, [
        el("div", { className: "empty-state" }, [
          icon("ic-file-text", "ic"),
          el("h3", { text: t("changelog.emptyTitle") }),
          el("p", { text: t("changelog.emptyBody") }),
        ]),
      ]),
    );
    return stack;
  }

  const releaseRows = entries.map((entry, idx) => {
    const isInstalled = currentVersion !== "" && entry.version === currentVersion;
    const versionBadge = el("span", {
      className: "changelog-version mono tabular",
      text: `v${entry.version}`,
    });
    const badges = [versionBadge];
    if (isInstalled) {
      badges.push(el("span", {
        className: "badge badge-success",
        text: t("changelog.installedBadge"),
      }));
    }

    const changeNodes = (entry.changes || []).map((change) => {
      const li = el("li", { className: "changelog-item" });
      if (change.title) {
        const titleSpan = el("strong", { className: "changelog-item-title" });
        appendInlineMarkdown(titleSpan, change.title);
        li.append(titleSpan);
        li.append(document.createTextNode(" — "));
      }
      appendInlineMarkdown(li, change.body);
      return li;
    });

    const bodyChildren = [];
    if (changeNodes.length > 0) {
      bodyChildren.push(el("ul", { className: "changelog-items" }, changeNodes));
    }
    if (entry.note) {
      const noteEl = el("p", { className: "changelog-note" });
      appendInlineMarkdown(noteEl, entry.note);
      bodyChildren.push(noteEl);
    }

    return el("details", {
      className: "panel-details changelog-release",
      open: idx < 3,
    }, [
      el("summary", { className: "changelog-summary" }, [
        el("div", { className: "changelog-head" }, [
          el("div", { className: "changelog-badges" }, badges),
          el("div", { className: "changelog-title", text: entry.summary || `v${entry.version}` }),
        ]),
        el("div", { className: "changelog-meta" }, [
          entry.date ? el("time", {
            className: "changelog-date tabular",
            datetime: entry.date,
            text: formatReleaseDate(entry.date),
          }) : null,
          icon("ic-chevron-right", "ic chev"),
        ]),
      ]),
      el("div", { className: "details-body changelog-body" }, bodyChildren),
    ]);
  });

  stack.append(
    el("section", { className: "section" }, [
      el("div", { className: "section-head" }, [
        el("h2", { className: "section-title", text: t("changelog.sectionTitle") }),
      ]),
      el("p", { className: "section-desc", text: t("changelog.sectionDesc", { count: entries.length }) }),
      el("div", { className: "panel" }, releaseRows),
    ]),
  );

  return stack;
}

function render() {
  endHotkeyCapture();
  renderTopbarActions();
  let view;
  switch (state.route) {
    case "models": view = renderModelsView(); break;
    case "prompts": view = renderPromptsView(); break;
    case "vocabulary": view = renderVocabularyView(); break;
    case "history": view = renderHistoryView(); break;
    case "onboarding": view = renderOnboardingView(); break;
    case "diagnostics": view = renderDiagnosticsView(); break;
    case "changelog": view = renderChangelogView(); break;
    default: view = renderGeneralView(); break;
  }
  dom.viewRoot.replaceChildren(view);
  updateApiKeysTabBadge();
  updateDirtyBar();
}

async function bootstrap() {
  for (const btn of document.querySelectorAll("[data-route]")) {
    btn.addEventListener("click", () => navigate(btn.dataset.route));
  }

  const toggleSidebar = () => {
    const collapsed = dom.shell.classList.toggle("sidebar-collapsed");
    dom.btnToggleSidebar?.setAttribute("aria-expanded", collapsed ? "false" : "true");
    dom.btnExpandSidebar?.setAttribute("aria-expanded", collapsed ? "false" : "true");
    (collapsed ? dom.btnExpandSidebar : dom.btnToggleSidebar)?.focus();
  };
  dom.btnToggleSidebar?.addEventListener("click", toggleSidebar);
  dom.btnExpandSidebar?.addEventListener("click", toggleSidebar);

  document.getElementById("btn-dismiss-error")?.addEventListener("click", clearError);
  document.getElementById("btn-save-changes")?.addEventListener("click", () =>
    EDITABLE_PAGES[state.route]?.save());
  document.getElementById("btn-discard-changes")?.addEventListener("click", () => {
    EDITABLE_PAGES[state.route]?.discard();
    render();
    requestServerModels(TRANSCRIPTION_SERVER);
    requestServerModels(REFINE_SERVER);
  });

  for (const btn of document.querySelectorAll("[data-theme-choice]")) {
    btn.addEventListener("click", async () => {
      const next = { theme: btn.dataset.themeChoice, accent: state.themePref.accent };
      applyThemePref(next);
      try { await invoke("save_theme_preference", next); } catch { /* ignore */ }
    });
  }
  for (const btn of document.querySelectorAll("[data-accent-choice]")) {
    btn.addEventListener("click", async () => {
      const next = { theme: state.themePref.theme, accent: btn.dataset.accentChoice };
      applyThemePref(next);
      try { await invoke("save_theme_preference", next); } catch { /* ignore */ }
    });
  }

  // A reloaded window starts without edits.
  invoke("set_unsaved_changes", { unsaved: false }).catch(() => {});
  await listen("pulsescribe://confirm-close", async () => {
    if (await confirmUnsavedChanges()) await invoke("close_main_window");
  });

  await listen("pulsescribe://navigate", (ev) => {
    if (typeof ev.payload === "string") navigate(ev.payload);
  });

  await listen("pulsescribe://daemon-event", async (ev) => {
    const payload = ev.payload;
    if (!payload) return;
    if (payload.type === "captured_fn_key") {
      onCapturedFnKey(payload.pressed);
      return;
    }
    // A dictation started elsewhere (menu bar, IPC) needs its hotkeys back to be stopped.
    if (payload.type === "state_changed" && payload.state === "listening") endHotkeyCapture();
    if (payload.type === "state_changed" || payload.type === "test_transcript" || payload.type === "transcript_delivered") {
      state.app = await invoke("get_app_state");
      updateDaemonBadge();
      if (state.route === "history" && payload.type === "transcript_delivered") {
        state.history = await invoke("get_history", { limit: 200 });
        const listHost = document.getElementById("history-list");
        if (listHost) {
          renderHistoryList(listHost);
          renderTopbarActions();
        } else {
          render();
        }
      } else if (state.route === "onboarding" && state.onboardingStep === "test_dictation") {
        render();
      } else {
        renderTopbarActions();
      }
    }
  });

  await listen("pulsescribe://model-download-progress", (ev) => {
    const p = ev.payload;
    if (p && p.model_id) {
      state.downloadProgress[p.model_id] = p;
      if (state.route === "models" && !updateModelProgressInPlace(p)) {
        render();
      }
    }
  });

  await listen("pulsescribe://model-download-finished", async (ev) => {
    const p = ev.payload;
    if (!p || !p.model_id) return;
    delete state.downloadProgress[p.model_id];
    if (!state.localDownloadsInFlight.has(p.model_id)) {
      if (!p.ok && p.error) showError(p.error);
      try {
        const models = await invoke("list_local_models");
        reconcileDownloadProgress(models);
        state.models = models;
      } catch { /* ignore */ }
      if (state.route === "models" || state.route === "general" || state.route === "diagnostics") {
        render();
      }
    }
  });

  await listen("pulsescribe://update-state", (ev) => {
    const next = ev.payload;
    if (!next) return;
    const prevStatus = state.updateState?.status;
    state.updateState = next;
    updateDaemonBadge();
    if (state.route === "diagnostics") {
      if (next.status === "downloading" && prevStatus === "downloading") {
        const bar = document.getElementById("update-progress-bar");
        const sub = document.getElementById("update-status-text");
        if (bar && sub) {
          bar.value = next.percent ?? 0;
          sub.textContent = t("diag.downloadingUpdate", {
            latest: next.latest_version || "",
            percent: next.percent ?? 0,
          });
          return;
        }
      }
      render();
    }
  });

  await runSafe(async () => {
    const [app, themePref, perms, updateState] = await Promise.all([
      invoke("get_app_state"),
      invoke("get_theme_preference"),
      invoke("check_permissions"),
      invoke("get_update_state").catch(() => null),
    ]);
    state.app = app;
    state.permissions = perms;
    state.updateState = updateState;
    const { pref, resolved } = setUiLanguagePref(app.ui_language || "system");
    state.committedUiLanguagePref = pref;
    applyStaticTranslations();
    if (pref === "system" && app.resolved_ui_language && app.resolved_ui_language !== resolved) {
      enqueueUiLanguageSave({ pref: "system", resolved, silent: true });
    }
    applyThemePref(themePref);
    updateDaemonBadge();
    await navigate(app.initial_route || "general");
  });
}

bootstrap();
