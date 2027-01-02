import assert from "node:assert/strict";
import test from "node:test";

import { localizeFileError, setUiLanguagePref } from "../ui/i18n.js";
import { configureAppCallbacks, dom, state } from "../ui/ui-state.js";
import {
  adoptPrompts,
  adoptVocabulary,
  discardPrompts,
  discardVocabulary,
  savePromptsAction,
  saveVocabularyAction,
} from "../ui/view-content.js";

const problem = { kind: "syntax", line: 3 };
const prompts = (drafts, rest = {}) => ({ contexts: [], defaults: {}, drafts, problem: null, ...rest });
const vocabulary = (keywords, rest = {}) => ({ keywords, problem: null, ...rest });

// Runs `save` against a backend whose file is `onDisk` and returns what it was asked to store.
// The save fails, so the page has to show the repaired entries before.
async function submitted(save, onDisk) {
  const prevDom = { ...dom };
  const calls = [];
  Object.assign(dom, { errorBanner: {}, errorBannerText: {} });
  configureAppCallbacks({ render: () => calls.push(["render"]) });
  globalThis.window = { __TAURI__: { core: { invoke: async (cmd, args) => {
    calls.push([cmd, args]);
    if (cmd.startsWith("get_")) return onDisk;
    throw new Error("stop");
  } } } };
  try {
    await save();
    return calls;
  } finally {
    delete globalThis.window;
    configureAppCallbacks({ render: () => {} });
    Object.assign(dom, prevDom);
  }
}

test("saving after the damaged file was repaired keeps its entries", async () => {
  const prev = { ...state };
  try {
    Object.assign(state, {
      prompts: prompts({ email: "default", chat: "default" }, { problem }),
      promptDrafts: { email: "default", chat: "edited" },
      dirtyPrompts: true,
      vocabulary: vocabulary([], { problem }),
      vocabKeywords: ["New"],
      dirtyVocab: true,
    });
    assert.deepEqual(
      await submitted(savePromptsAction, prompts({ email: "mine", chat: "mine" })),
      [["get_prompts", undefined], ["render"], ["save_prompts", { drafts: { email: "mine", chat: "edited" } }]],
    );
    assert.deepEqual(
      await submitted(saveVocabularyAction, vocabulary(["Kliebhan", "Deepgram"])),
      [["get_vocabulary", undefined], ["render"], ["save_vocabulary", { rawText: "Kliebhan\nDeepgram\nNew" }]],
    );
  } finally {
    Object.assign(state, prev);
  }
});

test("reloading keeps unsaved edits and takes over everything else", () => {
  const prev = { ...state };
  try {
    Object.assign(state, {
      prompts: prompts({ email: "mine", chat: "mine" }),
      promptDrafts: { email: "mine", chat: "edited" },
      dirtyPrompts: true,
      vocabulary: vocabulary(["A", "B"]),
      vocabKeywords: ["B", "C"],
      dirtyVocab: true,
    });
    // The file broke while the page had edits: the drafts are the last readable state.
    adoptPrompts(prompts({ email: "default", chat: "default" }, { problem }));
    assert.deepEqual(state.promptDrafts, { email: "mine", chat: "edited" });
    adoptVocabulary(vocabulary([], { problem }));
    assert.deepEqual(state.vocabKeywords, ["B", "C"]);

    // Still damaged on the next reload, then repaired: only the user's own edits are applied.
    adoptPrompts(prompts({ email: "default", chat: "default" }, { problem }));
    adoptPrompts(prompts({ email: "repaired", chat: "repaired" }));
    assert.deepEqual(state.promptDrafts, { email: "repaired", chat: "edited" });
    adoptVocabulary(vocabulary([], { problem }));
    adoptVocabulary(vocabulary(["A", "B", "D"]));
    assert.deepEqual(state.vocabKeywords, ["B", "D", "C"]);

    state.dirtyPrompts = false;
    state.dirtyVocab = false;
    adoptPrompts(prompts({ email: "new", chat: "new" }));
    assert.deepEqual(state.promptDrafts, { email: "new", chat: "new" });
    adoptVocabulary(vocabulary(["E"]));
    assert.deepEqual(state.vocabKeywords, ["E"]);
  } finally {
    Object.assign(state, prev);
  }
});

test("edits made after discarding start from the damaged file's entries", () => {
  const prev = { ...state };
  try {
    Object.assign(state, {
      prompts: prompts({ email: "mine", chat: "mine" }),
      promptDrafts: { email: "mine", chat: "edited" },
      dirtyPrompts: true,
      vocabulary: vocabulary(["A"]),
      vocabKeywords: ["A", "B"],
      dirtyVocab: true,
    });
    adoptPrompts(prompts({ email: "default", chat: "default" }, { problem }));
    discardPrompts();
    assert.deepEqual(state.promptDrafts, { email: "default", chat: "default" });
    state.promptDrafts.chat = "edited again";
    state.dirtyPrompts = true;
    adoptPrompts(prompts({ email: "repaired", chat: "repaired" }));
    assert.deepEqual(state.promptDrafts, { email: "repaired", chat: "edited again" });

    adoptVocabulary(vocabulary([], { problem }));
    discardVocabulary();
    assert.deepEqual(state.vocabKeywords, []);
    state.vocabKeywords.push("C");
    state.dirtyVocab = true;
    adoptVocabulary(vocabulary(["A", "D"]));
    assert.deepEqual(state.vocabKeywords, ["A", "D", "C"]);
  } finally {
    Object.assign(state, prev);
  }
});

test("file errors from the backend are shown in German", () => {
  globalThis.document = { documentElement: {} };
  const messages = [
    "I/O error: Could not back up prompts.toml, so nothing was changed: No space left on device (os error 28)",
    "I/O error: Could not read vocabulary.json, so nothing was changed: Permission denied (os error 13)",
    'Unknown context "emial" for Mail. Use default, email, chat, or code.',
  ];
  try {
    setUiLanguagePref("de");
    assert.deepEqual(messages.map(localizeFileError), [
      "prompts.toml ließ sich nicht sichern und wurde deshalb nicht geändert: No space left on device (os error 28)",
      "vocabulary.json ist nicht lesbar und wurde deshalb nicht geändert: Permission denied (os error 13)",
      "Unbekannter Kontext „emial“ für Mail. Möglich sind default, email, chat und code.",
    ]);
    assert.equal(localizeFileError("Something else"), "Something else");
    setUiLanguagePref("en");
    assert.deepEqual(messages.map(localizeFileError), messages);
  } finally {
    delete globalThis.document;
  }
});
