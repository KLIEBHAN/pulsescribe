import assert from "node:assert/strict";
import test from "node:test";

import {
  REFINE_SERVER,
  TRANSCRIPTION_SERVER,
  adoptSettings,
  buildOnboardingGoalPatch,
  configureAppCallbacks,
  draftHasSecondaryHotkeys,
  draftSendsAudioToModel,
  draftUsesAudioClipboard,
  draftUsesRefine,
  draftUsesTranscription,
  draftUsesTranscriptionProvider,
  emptyHotkeyValidation,
  emptyServerModels,
  inferOnboardingChoice,
  resetServerModels,
  state,
} from "../ui/ui-state.js";
import { requiredApiKeys, wouldSendSavedKeyToNewUrl } from "../ui/settings-controller.js";
import { setOnboardingStepAction, testDictationResult } from "../ui/view-onboarding.js";
import { formatBytes, formatReleaseDate, formatTimeOnly, localDateKey } from "../ui/ui-kit.js";

test("draft visibility predicates handle transcribe, audio_clipboard, secondary hotkeys, and audio_refine", () => {
  const transcribe = { recording_mode: "transcribe", refine: true, audio_refine: false };
  assert.equal(draftHasSecondaryHotkeys(transcribe), false);
  assert.equal(draftUsesTranscription(transcribe), true);
  assert.equal(draftUsesAudioClipboard(transcribe), false);
  assert.equal(draftSendsAudioToModel(transcribe), false);
  assert.equal(draftUsesTranscriptionProvider(transcribe), true);
  assert.equal(draftUsesRefine(transcribe), true);

  const audioOnly = { recording_mode: "audio_clipboard", refine: true, audio_refine: false };
  assert.equal(draftUsesTranscription(audioOnly), false);
  assert.equal(draftUsesAudioClipboard(audioOnly), true);
  assert.equal(draftSendsAudioToModel(audioOnly), false);
  assert.equal(draftUsesTranscriptionProvider(audioOnly), false);
  assert.equal(draftUsesRefine(audioOnly), false);

  const audioRefined = { recording_mode: "audio_clipboard", refine: false, audio_refine: true };
  assert.equal(draftUsesTranscription(audioRefined), false);
  assert.equal(draftSendsAudioToModel(audioRefined), true);
  assert.equal(draftUsesTranscriptionProvider(audioRefined), true);
  assert.equal(draftUsesRefine(audioRefined), true);

  const withSecondary = {
    recording_mode: "audio_clipboard",
    secondary_toggle_hotkey: " f18 ",
    refine: false,
    audio_refine: false,
  };
  assert.equal(draftHasSecondaryHotkeys(withSecondary), true);
  assert.equal(draftUsesTranscription(withSecondary), true);
  assert.equal(draftUsesAudioClipboard(withSecondary), true);
});

test("requiredApiKeys reports only keys needed by the active transcription and refine providers", () => {
  assert.deepEqual(
    [...requiredApiKeys({ recording_mode: "transcribe", mode: "deepgram", refine: true, refine_provider: "groq" })],
    ["DEEPGRAM_API_KEY", "GROQ_API_KEY"],
  );
  assert.deepEqual(
    [...requiredApiKeys({ recording_mode: "transcribe", mode: "local", refine: false })],
    [],
  );
  assert.deepEqual(
    [...requiredApiKeys({
      recording_mode: "audio_clipboard",
      mode: "openai",
      refine: true,
      refine_provider: "openai_compatible",
      audio_refine: true,
    })],
    ["OPENAI_API_KEY"],
  );
});

test("wouldSendSavedKeyToNewUrl guards saved keys when the endpoint URL changes", () => {
  const prevSettings = state.settings;
  const prevDrafts = state.apiKeyDrafts;
  const prevClears = state.apiKeyClears;
  try {
    state.settings = {
      openai_compatible_base_url: "http://saved:8000/v1",
      refine_base_url: "http://refine:8317/v1",
      api_keys_configured: { OPENAI_COMPATIBLE_API_KEY: true, PULSESCRIBE_REFINE_API_KEY: true },
    };
    state.apiKeyDrafts = {};
    state.apiKeyClears = new Set();

    assert.equal(wouldSendSavedKeyToNewUrl(TRANSCRIPTION_SERVER, "http://saved:8000/v1"), false);
    assert.equal(wouldSendSavedKeyToNewUrl(TRANSCRIPTION_SERVER, "http://other:9000/v1"), true);

    state.apiKeyDrafts.OPENAI_COMPATIBLE_API_KEY = "new-key";
    assert.equal(wouldSendSavedKeyToNewUrl(TRANSCRIPTION_SERVER, "http://other:9000/v1"), false);

    state.apiKeyClears.add("PULSESCRIBE_REFINE_API_KEY");
    assert.equal(wouldSendSavedKeyToNewUrl(REFINE_SERVER, "http://other:8317/v1"), false);
  } finally {
    state.settings = prevSettings;
    state.apiKeyDrafts = prevDrafts;
    state.apiKeyClears = prevClears;
  }
});

test("server model and hotkey state helpers reset cleanly", () => {
  const sm = emptyServerModels();
  sm.loaded = true;
  sm.models = ["a"];
  sm.error = "err";
  resetServerModels(sm);
  assert.equal(sm.seq, 1);
  assert.equal(sm.loaded, false);
  assert.deepEqual(sm.models, []);
  assert.equal(sm.error, null);

  assert.deepEqual(emptyHotkeyValidation(), {
    toggle: null,
    hold: null,
    secondary_toggle: null,
    secondary_hold: null,
  });
});

test("ui-kit formatting helpers format bytes, dates, and times", () => {
  assert.equal(formatBytes(0), "0 MB");
  assert.equal(formatBytes(512 * 1024 * 1024), "512 MB");
  assert.equal(formatBytes(1.5 * 1024 * 1024 * 1024), "1.50 GB");
  assert.equal(localDateKey(new Date(2026, 0, 5)), "2026-01-05");
  assert.equal(formatTimeOnly("2026-01-05T09:42:11Z"), "09:42");
  assert.equal(formatTimeOnly(""), "--:--");
  assert.equal(formatReleaseDate("not-a-date"), "not-a-date");
  assert.match(formatReleaseDate("2026-12-20"), /2026/);
});

test("inferOnboardingChoice preserves custom and local setups instead of defaulting to fast", () => {
  assert.equal(inferOnboardingChoice("groq", "fast"), "advanced");
  assert.equal(inferOnboardingChoice("openai", null), "advanced");
  assert.equal(inferOnboardingChoice("openai_compatible", "private"), "advanced");
  assert.equal(inferOnboardingChoice("local", "fast"), "private");
  assert.equal(inferOnboardingChoice("deepgram", "advanced"), "advanced");
  assert.equal(inferOnboardingChoice("deepgram", null), "fast");
  assert.equal(inferOnboardingChoice(undefined, undefined), "fast");
});

test("buildOnboardingGoalPatch never clobbers advanced or already-configured providers", () => {
  assert.equal(buildOnboardingGoalPatch("advanced", { mode: "groq", refine: true }), null);
  assert.equal(buildOnboardingGoalPatch("advanced", { mode: "deepgram", refine: false }), null);

  assert.equal(buildOnboardingGoalPatch("private", { mode: "local", refine: true }), null);
  assert.deepEqual(buildOnboardingGoalPatch("private", { mode: "deepgram", refine: true }), {
    mode: "local",
    refine: false,
    api_keys: {},
  });

  assert.equal(buildOnboardingGoalPatch("fast", { mode: "deepgram", refine: true }), null);
  assert.deepEqual(buildOnboardingGoalPatch("fast", { mode: "local", refine: false }), {
    mode: "deepgram",
    api_keys: {},
  });
});

test("adoptSettings keeps edits and moves every other draft field to the saved settings", () => {
  const prev = { ...state };
  const before = { mode: "deepgram", hold_hotkey: "fn", sound_enabled: true, api_keys_masked: {} };
  try {
    Object.assign(state, {
      settings: before,
      // The sound was switched off in General and is not saved yet.
      draft: { ...before, sound_enabled: false },
      dirtySettings: true,
      savingSettings: false,
    });
    // The setup wizard saved another provider and hotkey meanwhile.
    const saved = { ...before, mode: "local", hold_hotkey: "f18", api_keys_masked: { A: "x" } };
    adoptSettings(saved);
    assert.equal(state.settings, saved);
    assert.deepEqual(state.draft, { ...saved, sound_enabled: false });
    assert.notEqual(state.draft.api_keys_masked, saved.api_keys_masked);

    // Undoing an edit while it is being saved stays an edit.
    const submitted = state.draft;
    state.draft = { ...submitted, sound_enabled: true };
    adoptSettings({ ...submitted }, submitted);
    assert.equal(state.settings.sound_enabled, false);
    assert.equal(state.draft.sound_enabled, true);

    // The answer to a running save is the newer one.
    state.savingSettings = true;
    adoptSettings({ ...submitted, mode: "groq" });
    assert.equal(state.settings.mode, "local");
    state.savingSettings = false;

    state.dirtySettings = false;
    adoptSettings(before);
    assert.deepEqual(state.draft, before);
  } finally {
    Object.assign(state, prev);
  }
});

test("a test dictation without speech says so", () => {
  const result = (transcript, error = null) =>
    testDictationResult({ last_test_transcript: transcript, last_test_error: error });
  assert.equal(result(null), null);
  assert.equal(result("Hallo").text, "Hallo");
  assert.match(result("").text, /No speech recognized/);
  assert.equal(result("", "Microphone unavailable").text, "Microphone unavailable");
});

test("a wizard step that finishes after the user left does not turn on the test hotkeys", async () => {
  const prev = { ...state };
  const routes = [];
  globalThis.window = { __TAURI__: { core: { invoke: async () => {} } } };
  configureAppCallbacks({ syncTestHotkeyMode: async (route) => { routes.push(route); } });
  try {
    state.route = "general";
    await setOnboardingStepAction("test_dictation");
    assert.deepEqual(routes, ["general"]);
  } finally {
    configureAppCallbacks({ syncTestHotkeyMode: async () => {} });
    delete globalThis.window;
    Object.assign(state, prev);
  }
});
