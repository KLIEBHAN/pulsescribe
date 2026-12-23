// Turns key events into a hotkey such as "ctrl+shift+r". Uses neither the page nor the app, so that
// `apps/desktop/ui-tests` can run it in Node.

// Key names from `crates/core/src/hotkey.rs` by physical key.
const KEY_NAMES = {
  ArrowDown: "down", ArrowLeft: "left", ArrowRight: "right", ArrowUp: "up",
  Backspace: "backspace", CapsLock: "capslock", End: "end", Enter: "enter", Escape: "esc",
  Home: "home", PageDown: "pagedown", PageUp: "pageup", Space: "space", Tab: "tab",
};
const MAC_KEY_NAMES = {
  Backquote: "`", Backslash: "\\", BracketLeft: "[", BracketRight: "]", Comma: ",",
  Delete: "forwarddelete", Equal: "=", Minus: "-", Period: ".", Quote: "'", Semicolon: ";", Slash: "/",
};
const MODIFIER_KEYS = new Set(["Alt", "AltGraph", "Control", "Meta", "Shift"]);

// Name of the pressed key without modifiers, or null if it cannot be part of a hotkey.
function keyName(e, windows) {
  if (/^F\d+$/.test(e.code)) return e.code.toLowerCase();
  if (KEY_NAMES[e.code]) return KEY_NAMES[e.code];
  if (!windows) {
    // macOS hotkeys are key positions, named after the US layout.
    return MAC_KEY_NAMES[e.code] ?? e.code.match(/^(?:Key|Digit)(.)$/)?.[1].toLowerCase() ?? null;
  }
  // Windows hotkeys are the characters of the active layout. The number pad has its own key codes.
  if (e.code === "Delete") return "delete";
  if (e.code.startsWith("Numpad")) return null;
  const letterOrDigit = String.fromCharCode(e.keyCode);
  if (/^[A-Z0-9]$/.test(letterOrDigit)) return letterOrDigit.toLowerCase();
  return e.key.length === 1 && e.key !== "+" ? e.key.toLowerCase() : null;
}

function modifierNames(e, windows) {
  const altGr = windows && e.getModifierState("AltGraph");
  return [
    !windows && e.metaKey && "cmd",
    (e.ctrlKey || altGr) && "ctrl",
    (e.altKey || altGr) && "alt",
    e.shiftKey && "shift",
    windows && e.metaKey && "win",
  ].filter(Boolean);
}

// `onKey` and `onFn` return "done" once `value` is a complete hotkey, "cancelled" after Esc, and null
// while the recording goes on.
export class HotkeyRecorder {
  #windows;
  #hold;
  #modifiers = [];
  #key = null;

  constructor({ windows, hold }) {
    this.#windows = windows;
    this.#hold = hold;
  }

  get value() {
    return [...this.#modifiers, this.#key].filter(Boolean).join("+");
  }

  // Takes a keydown or keyup event.
  onKey(e) {
    if (e.repeat) return null;
    const modifiers = modifierNames(e, this.#windows);
    // macOS sends a single event per press of Caps Lock: keydown for on, keyup for off.
    const macCapsLock = e.code === "CapsLock" && !this.#windows;
    if (e.type === "keydown" || macCapsLock) {
      if (e.code === "Escape" && modifiers.length === 0) return "cancelled";
      this.#press(modifiers, keyName(e, this.#windows));
      return macCapsLock ? "done" : null;
    }
    if (MODIFIER_KEYS.has(e.key)) return this.#releaseModifier(modifiers);
    return this.#key ? "done" : null;
  }

  // Fn on macOS, which the WebView does not see.
  onFn(pressed) {
    if (pressed) this.#press(this.#modifiers, this.#key ?? "fn");
    return !pressed && this.#key === "fn" ? "done" : null;
  }

  #press(modifiers, key) {
    this.#modifiers = modifiers;
    // A key recorded earlier is still held, because its release would have completed the hotkey.
    this.#key = key ?? this.#key;
  }

  // Releasing the key completes the hotkey, releasing a modifier before it does not: a held key repeats
  // and could start a dictation as soon as the global hotkeys are back.
  #releaseModifier(remaining) {
    if (this.#key) return null;
    // Only hold hotkeys on Windows can consist of modifiers alone.
    if (this.#windows && this.#hold && this.#modifiers.length > 1) return "done";
    this.#modifiers = remaining;
    return null;
  }
}
