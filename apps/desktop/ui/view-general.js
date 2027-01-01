// General settings view: Dictation, Refine, Hotkeys, App, and API Keys tabs.

import { invoke } from "./api.js";
import {
  detectSystemLanguage,
  getUiLanguagePref,
  localizeHotkeyMessage,
  t,
} from "./i18n.js";
import {
  GENERAL_TABS,
  LANGUAGE_CODES,
  PROVIDER_IDS,
  REASONING_EFFORTS,
  REFINE_SERVER,
  STREAMING_PREVIEW_ENGINE,
  TRANSCRIPTION_SERVER,
  appCallbacks,
  isWindows,
  state,
} from "./ui-state.js";
import { clearError, el, makeSwitch, renderTabBar, showError, showToast } from "./ui-kit.js";
import {
  applyUiLanguageChange,
  draftUsesAudioClipboard,
  draftUsesRefine,
  draftUsesTranscription,
  draftUsesTranscriptionProvider,
  hotkeyControls,
  recordingModeDescription,
  renderApiKeyList,
  renderApiKeyRow,
  renderRefineModelRowContent,
  renderServerModelRowContent,
  requestServerModels,
  selectGeneralTab,
  setDraftField,
  setHotkeyDraft,
  syncRecordingModeVisibility,
  syncRefineVisibility,
  validateHotkeyField,
} from "./settings-controller.js";
import { updatePanelRows } from "./view-system.js";

const ACTIVE_PREVIEW_UNSUPPORTED_ENGINES = new Set([
  "sherpa_offline_canary",
  "sherpa_offline_cohere",
  "sherpa_offline_qwen3_asr",
]);

function markTranscribeOnly(node, usesTranscribe) {
  node.dataset.requiresTranscribe = "1";
  node.hidden = !usesTranscribe;
  return node;
}

function markUsesProvider(node, usesProvider) {
  node.dataset.requiresProvider = "1";
  node.hidden = !usesProvider;
  return node;
}

export function renderDictationTab(d) {
  const recordingMode = d.recording_mode === "audio_clipboard" ? "audio_clipboard" : "transcribe";
  const isAudioClipboard = recordingMode === "audio_clipboard";
  const usesAudioClipboard = draftUsesAudioClipboard(d);
  const usesTranscribe = draftUsesTranscription(d);
  const usesProvider = draftUsesTranscriptionProvider(d);
  const pasteShortcut = state.app?.paste_shortcut || "⌘V";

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
            appCallbacks.render();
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
              appCallbacks.render();
              requestServerModels(TRANSCRIPTION_SERVER);
            },
          }, PROVIDER_IDS.map((id) => el("option", { value: id, text: t(`provider.${id}`), selected: d.mode === id }))),
        ]),
      ]),
      usesProvider,
    ),
  ]);

  if (d.mode === "local") {
    const offlineModels = (state.models?.models || []).filter((m) => m.engine !== STREAMING_PREVIEW_ENGINE);
    const nemotronInstalled = Boolean(
      (state.models?.models || []).find((m) => m.engine === STREAMING_PREVIEW_ENGINE)?.installed,
    );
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
    const modelOptions = [...offlineModels];
    // `.env` also accepts the path of a model file.
    if (!offlineModels.some((m) => m.id === d.local_model)) {
      const id = d.local_model || "large-v3-turbo";
      modelOptions.push({ id, display_name: id });
    }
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
            el("button", { type: "button", className: "btn", text: t("common.manage"), onClick: () => appCallbacks.navigate("models") }),
          ]),
        ]),
        usesProvider,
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
        usesTranscribe,
      ),
    );
  } else if (d.mode === "openai_compatible") {
    const modelRow = markUsesProvider(
      el("div", { className: "panel-row", id: "openai-compatible-model-row" }),
      usesProvider,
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
        usesProvider,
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
        usesProvider,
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
        usesTranscribe,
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
        usesTranscribe,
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
          }, [
            ...LANGUAGE_CODES.map((code) => el("option", { value: code, text: t(`lang.${code}`), selected: d.language === code })),
            // `.env` accepts every language code.
            LANGUAGE_CODES.includes(d.language)
              ? null
              : el("option", { value: d.language, text: d.language, selected: true }),
          ]),
        ]),
      ]),
      usesProvider,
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

  return providerPanel;
}

export function renderRefineTab(d) {
  const usesTranscribe = draftUsesTranscription(d);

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

  return el("div", { className: "panel" }, [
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
      usesTranscribe,
    ),
    refineDetails,
  ]);
}

export function renderHotkeysTab(d) {
  const isAudioClipboard = d.recording_mode === "audio_clipboard";
  const alternateMode = isAudioClipboard ? "transcribe" : "audio_clipboard";
  const alternateModeShort = t(`recordingMode.short.${alternateMode}`);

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
  return el("div", { className: "panel" }, [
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
}

export function renderAppTab(d) {
  const usesProvider = draftUsesTranscriptionProvider(d);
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
      usesProvider,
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

  return [el("div", { className: "panel", id: "update-panel" }, updatePanelRows()), appPanel];
}

export function renderApiKeysTab() {
  const apiKeyPanel = el("div", { className: "panel", id: "api-key-list" });
  renderApiKeyList(apiKeyPanel);
  return apiKeyPanel;
}

export function renderGeneralView() {
  const d = state.draft;
  if (!d) return el("p", { className: "muted", text: t("general.loading") });

  const usesProvider = draftUsesTranscriptionProvider(d);
  const panels = {
    dictation: renderDictationTab(d),
    refine: renderRefineTab(d),
    hotkeys: renderHotkeysTab(d),
    app: renderAppTab(d),
    keys: renderApiKeysTab(),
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
      ...[panels[id]].flat(),
    ])),
  ]);
}
