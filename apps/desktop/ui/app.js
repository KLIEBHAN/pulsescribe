// PulseScribe Settings UI entrypoint: routing, dirty-state tracking, topbar actions, and bootstrap.

import { invoke, listen } from "./api.js";
import { applyStaticTranslations, setUiLanguagePref, t } from "./i18n.js";
import { updateButton } from "./update-button.js";
import {
  REFINE_SERVER,
  TRANSCRIPTION_SERVER,
  VALID_ROUTES,
  adoptSettings,
  configureAppCallbacks,
  dom,
  inferOnboardingChoice,
  initDom,
  state,
} from "./ui-state.js";
import {
  applyThemePref,
  clearError,
  confirmAction,
  el,
  icon,
  runSafe,
  showError,
  showToast,
} from "./ui-kit.js";
import {
  discardSettings,
  endHotkeyCapture,
  enqueueUiLanguageSave,
  isHotkeyCaptureActive,
  onCapturedFnKey,
  requestServerModels,
  saveSettingsAction,
  updateApiKeysTabBadge,
} from "./settings-controller.js";
import { renderGeneralView } from "./view-general.js";
import {
  reconcileDownloadProgress,
  renderModelsView,
  updateModelProgressInPlace,
} from "./view-models.js";
import {
  discardPrompts,
  discardVocabulary,
  renderHistoryList,
  renderHistoryView,
  renderPromptsView,
  renderVocabularyView,
  savePromptsAction,
  saveVocabularyAction,
} from "./view-content.js";
import { renderOnboardingView } from "./view-onboarding.js";
import {
  applyUpdateState,
  renderChangelogView,
  renderDiagnosticsView,
  renderUpdateButton,
  runUpdateAction,
} from "./view-system.js";

const HISTORY_LOAD_LIMIT = 200;

function updateDaemonBadge() {
  const app = state.app;
  if (!app) return;
  const st = app.daemon_state || "idle";
  dom.daemonBadge.textContent = app.status_label || t("common.ready");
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
  dom.navStatusDot.className = "nav-dot" + (
    st === "error" ? " error" : missingPerm ? " warn" : ""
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

async function syncTestHotkeyMode(route) {
  const shouldEnable = route === "onboarding" && state.onboardingStep === "test_dictation";
  if (shouldEnable !== state.testModeEnabled) {
    state.testModeEnabled = shouldEnable;
    try { await invoke("set_test_hotkey_mode", { enabled: shouldEnable }); } catch { /* ignore */ }
  }
}

export async function navigate(route) {
  const seq = ++state.navSeq;
  if (route === "updates") {
    route = "general";
    state.generalTab = "app";
  }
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
      adoptSettings(settings);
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
      adoptSettings(settings);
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
      const history = await invoke("get_history", { limit: HISTORY_LOAD_LIMIT });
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
      adoptSettings(settings);
      state.permissions = perms;
      state.onboardingHotkeys = {
        toggle: settings.toggle_hotkey || "",
        hold: settings.hold_hotkey || "",
      };
      state.onboardingHotkeyValidation = { toggle: null, hold: null };
      state.dirtyOnboardingHotkeys = false;
      if (app?.onboarding_step && app.onboarding_step !== "done") {
        state.onboardingStep = app.onboarding_step;
      } else {
        state.onboardingStep = "choose_goal";
      }
      state.onboardingChoice = inferOnboardingChoice(settings?.mode, app?.onboarding_choice);
    } else if (route === "diagnostics") {
      const [perms, models] = await Promise.all([
        invoke("check_permissions"),
        invoke("list_local_models").catch(() => null),
      ]);
      if (seq !== state.navSeq) return;
      state.permissions = perms;
      if (models) {
        reconcileDownloadProgress(models);
        state.models = models;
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
            const message = state.history.length >= HISTORY_LOAD_LIMIT
              ? t("history.clearMessageAll")
              : t("history.clearMessage", { count: state.history.length });
            const ok = await confirmAction({
              title: t("history.clearTitle"),
              message,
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

// Redraws only what depends on the daemon state.
function renderDaemonControls() {
  if (state.route === "onboarding" && state.onboardingStep === "test_dictation") render();
  else renderTopbarActions();
}

let historySeq = 0;

async function refreshHistory() {
  if (state.route !== "history") return;
  const seq = ++historySeq;
  const history = await invoke("get_history", { limit: HISTORY_LOAD_LIMIT });
  if (state.route !== "history" || seq !== historySeq) return;
  state.history = history;
  const listHost = document.getElementById("history-list");
  if (listHost) {
    renderHistoryList(listHost);
    renderTopbarActions();
  } else {
    render();
  }
}

export function render() {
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
  renderUpdateButton();
  updateApiKeysTabBadge();
  updateDirtyBar();
}

configureAppCallbacks({
  render,
  navigate,
  updateDirtyBar,
  updateDaemonBadge,
  renderTopbarActions,
  syncTestHotkeyMode,
  confirmUnsavedChanges,
});

export async function bootstrap() {
  initDom();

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

  dom.btnUpdate.addEventListener("click", () =>
    runSafe(() => runUpdateAction(updateButton(state.updateState).action)));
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
  await listen("pulsescribe://confirm-close", () => runSafe(async () => {
    if (await confirmUnsavedChanges()) await invoke("close_main_window");
  }));

  await listen("pulsescribe://navigate", (ev) => {
    if (typeof ev.payload === "string") navigate(ev.payload);
  });

  await listen("pulsescribe://daemon-event", (ev) => runSafe(async () => {
    const payload = ev.payload;
    if (!payload) return;
    if (payload.type === "captured_fn_key") {
      onCapturedFnKey(payload.pressed);
      return;
    }
    // A dictation started elsewhere (menu bar, IPC) needs its hotkeys back to be stopped.
    if (payload.type === "state_changed" && payload.state === "listening") endHotkeyCapture();
    if (payload.type === "config_reloaded") {
      const appSeq = ++state.daemonEventSeq;
      const reloadSeq = ++state.configReloadSeq;
      const [nextApp, nextSettings] = await Promise.all([
        invoke("get_app_state"),
        invoke("get_settings"),
      ]);
      if (appSeq === state.daemonEventSeq) {
        state.app = nextApp;
        updateDaemonBadge();
      }
      // A save in progress redraws the page itself.
      if (reloadSeq !== state.configReloadSeq || state.savingSettings) return;
      const shown = () => JSON.stringify([state.settings, state.draft]);
      const shownBefore = shown();
      adoptSettings(nextSettings);
      // Redrawing takes the focus away, and every save reports a second reload about a second later.
      if (shown() === shownBefore) {
        renderDaemonControls();
        return;
      }
      const capturing = isHotkeyCaptureActive();
      const onboardingHotkeysProtected = state.dirtyOnboardingHotkeys || capturing;
      if (state.route === "onboarding" && !onboardingHotkeysProtected) {
        state.onboardingHotkeys = {
          toggle: nextSettings.toggle_hotkey || "",
          hold: nextSettings.hold_hotkey || "",
        };
        state.onboardingHotkeyValidation = { toggle: null, hold: null };
      }
      const canRenderOnboarding = state.route === "onboarding"
        && !capturing
        && !(state.onboardingStep === "hotkey" && state.dirtyOnboardingHotkeys);
      if (
        (state.route === "general" && !capturing)
        || state.route === "models"
        || canRenderOnboarding
      ) {
        render();
        if (state.route === "general") {
          requestServerModels(TRANSCRIPTION_SERVER);
          requestServerModels(REFINE_SERVER);
        }
      } else {
        renderTopbarActions();
      }
      return;
    }
    if (payload.type === "state_changed" || payload.type === "test_transcript" || payload.type === "transcript_delivered") {
      const seq = ++state.daemonEventSeq;
      const nextApp = await invoke("get_app_state");
      if (seq === state.daemonEventSeq) {
        state.app = nextApp;
        updateDaemonBadge();
      }
      if (state.route === "history" && payload.type === "transcript_delivered") {
        await refreshHistory();
      } else if (seq === state.daemonEventSeq) {
        renderDaemonControls();
      }
    }
  }));

  await listen("pulsescribe://history-changed", () => runSafe(refreshHistory));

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
    if (ev.payload) applyUpdateState(ev.payload);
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

export const bootstrapReady = (typeof document !== "undefined" && dom.shell)
  ? bootstrap()
  : Promise.resolve();
