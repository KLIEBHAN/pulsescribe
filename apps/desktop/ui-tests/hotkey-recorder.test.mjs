import assert from "node:assert/strict";
import test from "node:test";

import { HotkeyRecorder } from "../ui/hotkey-recorder.js";

const MODIFIERS = {
  AltLeft: "Alt",
  AltRight: "AltGraph",
  ControlLeft: "Control",
  MetaLeft: "Meta",
  ShiftLeft: "Shift",
};

// Plays keys and returns the recorded value with the result of the last one. "+KeyR" presses a key,
// "-KeyR" releases it, "*KeyR" repeats it. Fn goes through `onFn`. `chars` names the characters of a
// keyboard layout that differs from the US one.
function record({ windows = false, hold = false, chars = {} }, keys) {
  const recorder = new HotkeyRecorder({ windows, hold });
  const held = new Set();
  let result = null;
  for (const step of keys.split(" ")) {
    assert.equal(result, null, `the recording ended before ${step}`);
    const [action, code] = [step[0], step.slice(1)];
    if (action === "-") held.delete(MODIFIERS[code]);
    else if (MODIFIERS[code]) held.add(MODIFIERS[code]);
    if (code === "Fn") {
      result = recorder.onFn(action === "+");
      continue;
    }
    const key = MODIFIERS[code] ?? chars[code] ?? code.match(/^(?:Key|Digit|Numpad)(.)$/)?.[1].toLowerCase() ?? code;
    result = recorder.onKey({
      type: action === "-" ? "keyup" : "keydown",
      code,
      key,
      // Browsers derive it from the character for letters and digits. 0 stands for any other key.
      keyCode: /^[a-z0-9]$/.test(key) && !code.startsWith("Numpad") ? key.toUpperCase().charCodeAt(0) : 0,
      repeat: action === "*",
      ctrlKey: held.has("Control"),
      altKey: held.has("Alt"),
      shiftKey: held.has("Shift"),
      metaKey: held.has("Meta"),
      getModifierState: (name) => held.has(name),
    });
  }
  return [recorder.value, result];
}

const MAC = {};
const WINDOWS = { windows: true };
const WINDOWS_HOLD = { windows: true, hold: true };
const GERMAN = { KeyY: "z", KeyZ: "y", Semicolon: "ö" };

const CASES = [
  // Both platforms
  ["function key", MAC, "+F18 -F18", "f18", "done"],
  ["the hotkey is complete when its key is released", MAC, "+ShiftLeft +F19", "shift+f19", null],
  ["releasing a modifier first does not complete it", WINDOWS, "+ShiftLeft +F19 -ShiftLeft *F19", "shift+f19", null],
  ["releasing the key afterwards does", WINDOWS, "+ShiftLeft +F19 -ShiftLeft -F19", "shift+f19", "done"],
  ["a modifier pressed after the key is added", WINDOWS_HOLD, "+ControlLeft +KeyR +ShiftLeft -KeyR", "ctrl+shift+r", "done"],
  ["Esc cancels", MAC, "+Escape", "", "cancelled"],
  ["Esc with a modifier is a hotkey", MAC, "+MetaLeft +Escape -Escape", "cmd+esc", "done"],
  ["the release of the key that started the recording is ignored", MAC, "-Enter", "", null],

  // macOS: key positions, named after the US layout
  ["macOS modifier order", MAC, "+ShiftLeft +MetaLeft +KeyR -KeyR", "cmd+shift+r", "done"],
  ["macOS names Z on a German keyboard y", { chars: GERMAN }, "+ControlLeft +KeyY -KeyY", "ctrl+y", "done"],
  ["macOS names Ö on a German keyboard ;", { chars: GERMAN }, "+MetaLeft +Semicolon -Semicolon", "cmd+;", "done"],
  ["macOS forward delete", MAC, "+Delete -Delete", "forwarddelete", "done"],
  ["macOS Caps Lock switched on", MAC, "+CapsLock", "capslock", "done"],
  ["macOS Caps Lock switched off", MAC, "-CapsLock", "capslock", "done"],
  ["macOS needs a key besides modifiers", { hold: true }, "+ControlLeft +MetaLeft -MetaLeft", "ctrl", null],
  ["Fn", MAC, "+Fn -Fn", "fn", "done"],
  ["Fn with a modifier before it", MAC, "+MetaLeft +Fn -Fn", "cmd+fn", "done"],
  ["Fn with a modifier after it", MAC, "+Fn +MetaLeft -MetaLeft -Fn", "cmd+fn", "done"],
  ["Fn that only reaches a function key", MAC, "+Fn +F5 -Fn", "f5", null],
  ["Fn+Left arrives as Home and may be released as Left", MAC, "+Fn +Home -Fn -ArrowLeft", "home", "done"],

  // Windows: characters of the active layout
  ["Windows modifier order", WINDOWS, "+MetaLeft +ShiftLeft +ControlLeft +KeyR -KeyR", "ctrl+shift+win+r", "done"],
  ["Windows names Z on a German keyboard z", { ...WINDOWS, chars: GERMAN }, "+ControlLeft +KeyY -KeyY", "ctrl+z", "done"],
  ["Windows letters outside a to z", { ...WINDOWS, chars: GERMAN }, "+ControlLeft +Semicolon -Semicolon", "ctrl+ö", "done"],
  ["² on a French keyboard", { ...WINDOWS_HOLD, chars: { Backquote: "²" } }, "+Backquote -Backquote", "²", "done"],
  ["AltGr counts as Ctrl+Alt", { ...WINDOWS, chars: { KeyQ: "q" } }, "+AltRight +KeyQ -KeyQ", "ctrl+alt+q", "done"],
  ["Windows Delete", WINDOWS, "+Delete -Delete", "delete", "done"],
  ["Windows Caps Lock completes on release", WINDOWS, "+CapsLock", "capslock", null],
  ["hold hotkey of modifiers only", WINDOWS_HOLD, "+ControlLeft +MetaLeft -MetaLeft", "ctrl+win", "done"],
  ["not as a toggle hotkey", WINDOWS, "+ControlLeft +MetaLeft -MetaLeft", "ctrl", null],
  ["not with a single modifier", WINDOWS_HOLD, "+ControlLeft -ControlLeft", "", null],
  ["number pad keys are not supported", WINDOWS, "+ControlLeft +Numpad1 -Numpad1", "ctrl", null],
  ["+ separates keys and cannot be one", { ...WINDOWS, chars: { BracketRight: "+" } }, "+ControlLeft +BracketRight -BracketRight", "ctrl", null],
];

for (const [name, options, keys, value, result] of CASES) {
  test(name, () => assert.deepEqual(record(options, keys), [value, result]));
}
