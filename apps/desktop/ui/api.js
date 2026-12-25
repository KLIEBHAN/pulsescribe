// Thin Tauri v2 IPC client for the PulseScribe desktop WebViews.

export const FALLBACK_APP_VERSION = "2.16.2";

export async function invoke(cmd, args) {
  if (typeof window.__TAURI__?.core?.invoke !== "function") {
    throw new Error(`Tauri IPC unavailable for command "${cmd}"`);
  }
  return window.__TAURI__.core.invoke(cmd, args);
}

export async function listen(event, handler) {
  if (typeof window.__TAURI__?.event?.listen !== "function") {
    throw new Error(`Tauri event bridge unavailable for "${event}"`);
  }
  return window.__TAURI__.event.listen(event, handler);
}
