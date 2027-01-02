// Setup wizard (onboarding) view.

import { invoke } from "./api.js";
import { localizeHotkeyMessage, t } from "./i18n.js";
import {
  ONBOARDING_STEP_IDS,
  adoptSettings,
  appCallbacks,
  buildOnboardingGoalPatch,
  state,
} from "./ui-state.js";
import { clearError, el, icon, runSafe, showError, showToast } from "./ui-kit.js";
import { hotkeyControls, validateAllHotkeys } from "./settings-controller.js";

export async function setOnboardingStepAction(stepId) {
  state.onboardingStep = stepId;
  // The user may have left the wizard while its settings were being saved.
  await appCallbacks.syncTestHotkeyMode(state.route);
  try {
    await invoke("set_onboarding_state", { step: stepId, choice: state.onboardingChoice });
    if (state.app) {
      state.app.onboarding_step = stepId;
      state.app.onboarding_choice = state.onboardingChoice;
    }
  } catch { /* ignore */ }
  appCallbacks.render();
}

// What the last test dictation returned. An empty transcript means that no speech was recognized.
export function testDictationResult(app) {
  if (app?.last_test_error) return { className: "badge badge-error", text: app.last_test_error };
  const transcript = app?.last_test_transcript;
  if (transcript === "") return { className: "badge badge-warning", text: t("onboarding.testNoSpeech") };
  return transcript ? { className: "code-pre", text: transcript } : null;
}

export function renderOnboardingView() {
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
            onClick: () => { state.onboardingChoice = c.id; appCallbacks.render(); },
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
            appCallbacks.updateDaemonBadge();
            appCallbacks.render();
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
          state.dirtyOnboardingHotkeys = true;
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
    const st = state.app?.daemon_state || "idle";
    const isRecording = st === "listening" || st === "recording";
    const isProcessing = st === "transcribing" || st === "refining";
    const result = isRecording || isProcessing ? null : testDictationResult(state.app);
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
        result ? el(result.className === "code-pre" ? "pre" : "span", result) : null,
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
              const patch = buildOnboardingGoalPatch(state.onboardingChoice, state.settings);
              if (patch) {
                adoptSettings(await invoke("save_settings", { patch }));
              }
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
                showError(localizeHotkeyMessage(invalid.message) || t("onboarding.hotkeyInvalid"));
                appCallbacks.render();
                return;
              }
              adoptSettings(await invoke("save_settings", {
                patch: {
                  toggle_hotkey: toggleVal,
                  hold_hotkey: holdVal,
                  api_keys: {},
                },
              }));
              state.onboardingHotkeyValidation = { toggle: null, hold: null };
              state.dirtyOnboardingHotkeys = false;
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
            state.dirtyOnboardingHotkeys = false;
            state.app = await invoke("get_app_state");
            showToast(t("onboarding.completeToast"));
            await appCallbacks.navigate("general");
          }),
        }),
  ]);
  panel.append(navBar);

  stack.append(panel);
  return stack;
}
