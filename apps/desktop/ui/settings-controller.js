// Settings draft updates, visibility sync, hotkey capture/validation, server model discovery,
// API keys management, settings persistence, and UI language switching.

import { invoke } from "./api.js";
import { HotkeyRecorder } from "./hotkey-recorder.js";
import {
  applyStaticTranslations,
  localizeHotkeyMessage,
  setUiLanguagePref,
  t,
} from "./i18n.js";
import {
  API_KEY_ENV_KEYS,
  CUSTOM_SERVER_MODEL_SENTINEL,
  EMPTY_HOTKEY_OK,
  GENERAL_TABS,
  HOTKEY_SLOTS,
  PROVIDER_API_KEYS,
  REFINE_SERVER,
  TRANSCRIPTION_SERVER,
  appCallbacks,
  dom,
  draftHasSecondaryHotkeys,
  draftSendsAudioToModel,
  draftUsesAudioClipboard,
  draftUsesRefine,
  draftUsesTranscription,
  draftUsesTranscriptionProvider,
  emptyHotkeyValidation,
  isWindows,
  resetServerModels,
  state,
} from "./ui-state.js";
import { clearError, el, icon, runSafe, showError, showToast } from "./ui-kit.js";

export {
  draftHasSecondaryHotkeys,
  draftSendsAudioToModel,
  draftUsesAudioClipboard,
  draftUsesRefine,
  draftUsesTranscription,
  draftUsesTranscriptionProvider,
};

export function setDraftField(key, value) {
  if (!state.draft) return;
  state.draft[key] = value;
  state.settingsRev += 1;
  state.dirtySettings = true;
  appCallbacks.updateDirtyBar();
}

// Refinement details apply to transcripts, to recordings sent straight to the model, or to both.
export function syncRefineVisibility() {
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

export function recordingModeDescription(draft) {
  if (draft.recording_mode !== "audio_clipboard") return t("general.recordingModeDescTranscribe");
  return draft.audio_refine
    ? t("general.recordingModeDescAudioRefine")
    : t("general.recordingModeDescAudio", { shortcut: state.app?.paste_shortcut || "⌘V" });
}

export function syncRecordingModeVisibility() {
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

export async function validateSingleHotkey(slot, value, otherProposedList) {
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

export async function validateAllHotkeys(draft) {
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

export function discardSettings() {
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

export async function saveSettingsAction() {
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
    openai_compatible_base_url: submittedDraft.openai_compatible_base_url,
    openai_compatible_model: submittedDraft.openai_compatible_model,
    api_keys: apiKeysPatch,
  };
  await runSafe(async () => {
    const saved = await invoke("save_settings", { patch });
    state.settings = saved;
    state.app = await invoke("get_app_state");
    appCallbacks.updateDaemonBadge();
    if (state.settingsRev === saveRev) {
      state.draft = structuredClone(saved);
      state.apiKeyDrafts = {};
      state.apiKeyClears.clear();
      state.hotkeyValidation = emptyHotkeyValidation();
      state.dirtySettings = false;
      appCallbacks.updateDirtyBar();
      showToast(t("settings.saved"));
      appCallbacks.render();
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
      appCallbacks.updateDirtyBar();
      showToast(t("settings.savedPartial"));
    }
  });
}

export function updateHotkeyNoteNode(slot) {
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

export async function validateHotkeyField(slot, value) {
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

// The hotkey field that is recording keys, or null.
let hotkeyCapture = null;
// Runs start and stop one after the other, so a slow start cannot leave the hotkeys turned off.
let hotkeyCaptureCalls = Promise.resolve();

export function isHotkeyCaptureActive() {
  return hotkeyCapture !== null;
}

function callHotkeyCapture(cmd) {
  const call = hotkeyCaptureCalls.then(() => invoke(cmd));
  hotkeyCaptureCalls = call.catch(() => {});
  return call;
}

export async function startHotkeyCapture({ slot, input, button, noteId, onChange }) {
  clearError();
  endHotkeyCapture();
  const capture = {
    input, button, onChange,
    value: input.value, placeholder: input.placeholder, ready: false,
    recorder: new HotkeyRecorder({ windows: isWindows(), hold: slot.endsWith("hold") }),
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
export function endHotkeyCapture({ save = false } = {}) {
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

export function onHotkeyCaptureKey(e) {
  if (hotkeyCapture?.input !== e.target) return;
  e.preventDefault();
  if (hotkeyCapture.ready) updateHotkeyCapture(hotkeyCapture.recorder.onKey(e));
}

// macOS reports Fn through the daemon because the WebView does not see it.
export function onCapturedFnKey(pressed) {
  if (hotkeyCapture?.ready) updateHotkeyCapture(hotkeyCapture.recorder.onFn(pressed));
}

function updateHotkeyCapture(result) {
  hotkeyCapture.input.value = hotkeyCapture.recorder.value;
  if (result) endHotkeyCapture({ save: result === "done" });
}

export function setHotkeyDraft(slot, value) {
  setDraftField(`${slot}_hotkey`, value);
  if (slot.startsWith("secondary_")) syncRecordingModeVisibility();
}

// Field for a hotkey and the button that records the pressed keys into it. `attrs` go to the field,
// hints about the recording to the element `noteId`.
export function hotkeyControls(slot, { labelId, noteId, onChange, onBlur, ...attrs }) {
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

export function applyUiLanguageToDom(nextPref) {
  const { pref, resolved } = setUiLanguagePref(nextPref);
  if (state.app) {
    state.app.ui_language = pref;
    state.app.resolved_ui_language = resolved;
  }
  applyStaticTranslations();
  dom.pageTitle.textContent = t(`route.${state.route}`);
  appCallbacks.updateDaemonBadge();
  appCallbacks.updateDirtyBar();
  appCallbacks.render();
  return { pref, resolved };
}

export function enqueueUiLanguageSave({ pref, resolved, silent = false }) {
  const seq = ++state.uiLanguageSaveSeq;
  const run = async () => {
    if (seq !== state.uiLanguageSaveSeq) return;
    try {
      await invoke("save_ui_language", { language: pref, resolved });
      state.committedUiLanguagePref = pref;
      const appSeq = ++state.daemonEventSeq;
      const refreshedApp = await invoke("get_app_state");
      if (seq === state.uiLanguageSaveSeq) {
        if (appSeq === state.daemonEventSeq) {
          state.app = refreshedApp;
          appCallbacks.updateDaemonBadge();
          if (state.route === "diagnostics") appCallbacks.render();
        }
        if (!silent) {
          showToast(t("general.uiLangSaved"));
        }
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

export function applyUiLanguageChange(nextPref) {
  clearError();
  const { pref, resolved } = applyUiLanguageToDom(nextPref);
  return enqueueUiLanguageSave({ pref, resolved, silent: false });
}

export function renderServerModelRowContent(rowNode, server) {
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
export function renderRefineModelRowContent(rowNode) {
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

export function updateServerModelRow(server) {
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
export function wouldSendSavedKeyToNewUrl(server, url) {
  const env = server.apiKeyEnv;
  return Boolean(state.settings?.api_keys_configured?.[env])
    && !(state.apiKeyDrafts[env] || "").trim()
    && !state.apiKeyClears.has(env)
    && url !== (state.settings[server.urlField] || "").trim();
}

// `force` ignores the cached result, `explicit` marks a click on the refresh/test button.
export function requestServerModels(server, { force = false, explicit = false, debounceMs = 0 } = {}) {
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

// Toggles the panels in place, so unsaved input and focus in other tabs survive.
export function selectGeneralTab(id) {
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

// Keys the current draft cannot work without. Own servers may run without one.
export function requiredApiKeys(draft) {
  const keys = new Set();
  if (draftUsesTranscriptionProvider(draft)) keys.add(PROVIDER_API_KEYS[draft.mode]);
  if (draftUsesRefine(draft)) keys.add(PROVIDER_API_KEYS[draft.refine_provider || "groq"]);
  keys.delete(undefined);
  return keys;
}

export function updateApiKeysTabBadge() {
  const badge = document.getElementById("general-keys-missing");
  if (!badge || !state.draft) return;
  badge.hidden = ![...requiredApiKeys(state.draft)].some((envKey) =>
    !state.apiKeyDrafts[envKey] &&
    (state.apiKeyClears.has(envKey) || !state.draft.api_keys_configured?.[envKey]));
}

// Keys in use come first. Unused providers without a key stay behind a button.
export function renderApiKeyList(panel) {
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
export function renderApiKeyRow(envKey, { id, hidden = false, required = false, onCommit } = {}) {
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
      appCallbacks.updateDirtyBar();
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
          appCallbacks.updateDirtyBar();
          showToast(t("apiKey.markedForRemoval", { label }));
          onCommit?.();
        },
      }) : null,
    ]),
  ]);
}
