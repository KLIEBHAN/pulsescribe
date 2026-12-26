//! Native Windows global hotkeys via low-level keyboard hook (`WH_KEYBOARD_LL`).
//!
//! Behavior:
//! - Supports toggle and hold hotkeys, including modifier-only combos like `ctrl+win`.
//! - Dispatches callbacks on a dedicated FIFO worker thread so the Win32 hook callback
//!   never blocks and never risks `LowLevelHooksTimeout` eviction.
//! - Verifies carried-over tracked keys against live `GetAsyncKeyState` before starting a new
//!   shortcut cycle, and schedules a Win32 timer only while a hold is active or a key is withheld,
//!   so a release lost on a UAC secure desktop still ends the hold and the shortcut cycle.
//! - Ignores only the keystrokes PulseScribe sends itself, so remapping tools can trigger hotkeys.
//! - Withholds a key that is a hotkey on its own from other programs, so it does not type.

use std::cell::RefCell;
use std::collections::HashSet;
use std::ffi::c_void;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::thread::{self, JoinHandle};

use pulsescribe_core::hotkey::{normalize_windows_hotkey, windows_hotkeys_conflict};
use windows::Win32::Foundation::{
    GetLastError, SetLastError, HANDLE, LPARAM, LRESULT, NO_ERROR, WPARAM,
};
use windows::Win32::System::StationsAndDesktops::{
    CloseDesktop, GetThreadDesktop, GetUserObjectInformationW, OpenInputDesktop,
    DESKTOP_ACCESS_FLAGS, DESKTOP_CONTROL_FLAGS, DESKTOP_HOOKCONTROL, DESKTOP_READOBJECTS, HDESK,
    UOI_NAME,
};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetKeyboardLayout, VkKeyScanExW, VK_CONTROL, VK_LCONTROL, VK_LMENU,
    VK_LSHIFT, VK_LWIN, VK_MENU, VK_RCONTROL, VK_RMENU, VK_RSHIFT, VK_RWIN, VK_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, GetMessageW, KillTimer, PeekMessageW, PostThreadMessageW, SetTimer,
    SetWindowsHookExW, UnhookWindowsHookEx, HC_ACTION, HHOOK, KBDLLHOOKSTRUCT, LLKHF_INJECTED, MSG,
    PM_NOREMOVE, WH_KEYBOARD_LL, WM_KEYDOWN, WM_KEYUP, WM_QUIT, WM_SYSKEYDOWN, WM_SYSKEYUP,
    WM_TIMER,
};

use super::OWN_INPUT_TAG;
use crate::hotkey::invoke_hotkey_callback_guarded;
use crate::{
    HotkeyBackend, HotkeyBinding, HotkeyCallback, HotkeyEvent, HotkeyRegistration, HotkeySource,
    PlatformError,
};

/// Reconciliation cadence while a hold shortcut is active or a key is withheld (0 wakeups while idle).
const RECONCILE_INTERVAL_MS: u32 = 250;

/// Canonical key token matching `pulsescribe_core::hotkey::normalize_windows_hotkey`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum WindowsKey {
    Ctrl,
    Alt,
    Shift,
    Win,
    Vk(u16),
}

impl WindowsKey {
    const fn is_modifier(self) -> bool {
        matches!(self, Self::Ctrl | Self::Alt | Self::Shift | Self::Win)
    }

    fn from_raw_vk(vk: u16) -> Self {
        match vk {
            v if v == VK_CONTROL.0 || v == VK_LCONTROL.0 || v == VK_RCONTROL.0 => Self::Ctrl,
            v if v == VK_MENU.0 || v == VK_LMENU.0 || v == VK_RMENU.0 => Self::Alt,
            v if v == VK_SHIFT.0 || v == VK_LSHIFT.0 || v == VK_RSHIFT.0 => Self::Shift,
            v if v == VK_LWIN.0 || v == VK_RWIN.0 => Self::Win,
            other => Self::Vk(other),
        }
    }

    fn from_normalized_token(token: &str) -> Result<Self, PlatformError> {
        let key = match token {
            "ctrl" => Self::Ctrl,
            "alt" => Self::Alt,
            "shift" => Self::Shift,
            "win" => Self::Win,
            "space" => Self::Vk(0x20),
            "tab" => Self::Vk(0x09),
            "enter" => Self::Vk(0x0D),
            "esc" => Self::Vk(0x1B),
            "backspace" => Self::Vk(0x08),
            "delete" => Self::Vk(0x2E),
            "home" => Self::Vk(0x24),
            "end" => Self::Vk(0x23),
            "pageup" => Self::Vk(0x21),
            "pagedown" => Self::Vk(0x22),
            "left" => Self::Vk(0x25),
            "up" => Self::Vk(0x26),
            "right" => Self::Vk(0x27),
            "down" => Self::Vk(0x28),
            "capslock" => Self::Vk(0x14),
            _ => {
                if let Some(digits) = token.strip_prefix('f') {
                    if let Ok(n) = digits.parse::<u16>() {
                        if (1..=24).contains(&n) {
                            return Ok(Self::Vk(0x6F + n));
                        }
                    }
                }
                let mut chars = token.chars();
                if let (Some(ch), None) = (chars.next(), chars.next()) {
                    if ch.is_ascii_alphabetic() {
                        return Ok(Self::Vk(u16::from(ch.to_ascii_uppercase() as u8)));
                    }
                    if ch.is_ascii_digit() {
                        return Ok(Self::Vk(u16::from(ch as u8)));
                    }
                    if let Some(vk) = vk_from_char(ch) {
                        return Ok(Self::Vk(vk));
                    }
                }
                return Err(PlatformError::Hotkey(format!(
                    "unsupported Windows hotkey token: {token}"
                )));
            }
        };
        Ok(key)
    }
}

fn vk_from_char(ch: char) -> Option<u16> {
    let mut utf16 = [0u16; 2];
    let encoded = ch.encode_utf16(&mut utf16);
    if encoded.len() != 1 {
        return None;
    }
    #[allow(unsafe_code)]
    // SAFETY: `GetKeyboardLayout(0)` queries the current thread layout; `VkKeyScanExW` is pure.
    let scan = unsafe { VkKeyScanExW(encoded[0], GetKeyboardLayout(0)) };
    if scan == -1 || (scan & 0xFF) == 0xFF {
        None
    } else {
        Some((scan & 0xFF) as u16)
    }
}

struct OwnedDesktop(HDESK);

impl Drop for OwnedDesktop {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            #[allow(unsafe_code)]
            // SAFETY: `self.0` is an owned desktop handle returned by `OpenInputDesktop` /
            // `CreateDesktopW` and is closed exactly once.
            unsafe {
                let _ = CloseDesktop(self.0);
            }
        }
    }
}

fn desktop_name(hdesk: HDESK) -> Option<Vec<u16>> {
    let mut needed_bytes = 0u32;
    #[allow(unsafe_code)]
    // SAFETY: Passing `None`/`0` queries the required buffer size into `needed_bytes`.
    let _ = unsafe {
        GetUserObjectInformationW(HANDLE(hdesk.0), UOI_NAME, None, 0, Some(&mut needed_bytes))
    };
    if !(2..=4096).contains(&needed_bytes) {
        return None;
    }

    let mut buf = vec![0u16; (needed_bytes as usize).div_ceil(2)];
    let mut written_bytes = 0u32;
    #[allow(unsafe_code)]
    // SAFETY: `buf` is writable for `buf.len() * 2` bytes matching `nlength`.
    unsafe {
        GetUserObjectInformationW(
            HANDLE(hdesk.0),
            UOI_NAME,
            Some(buf.as_mut_ptr().cast::<c_void>()),
            (buf.len() * 2) as u32,
            Some(&mut written_bytes),
        )
    }
    .ok()?;

    let units = ((written_bytes as usize) / 2).min(buf.len());
    buf.truncate(units);
    while buf.last() == Some(&0) {
        buf.pop();
    }
    (!buf.is_empty()).then_some(buf)
}

/// Returns `true` only when the calling thread's desktop matches the active input desktop and
/// grants `DESKTOP_READOBJECTS | DESKTOP_HOOKCONTROL`.
///
/// On the UAC secure desktop, lock screen, or an accessible alternate desktop, `GetAsyncKeyState`
/// returns `0` for all keys; callers must treat that state as unavailable rather than a confirmed
/// key release.
fn is_hook_thread_on_input_desktop() -> bool {
    #[allow(unsafe_code)]
    // SAFETY: `OpenInputDesktop` returns an owned `HDESK` released by `OwnedDesktop::drop`.
    let Ok(input_desk) = (unsafe {
        OpenInputDesktop(
            DESKTOP_CONTROL_FLAGS(0),
            false,
            DESKTOP_ACCESS_FLAGS(DESKTOP_READOBJECTS.0 | DESKTOP_HOOKCONTROL.0),
        )
    })
    .map(OwnedDesktop) else {
        return false;
    };

    #[allow(unsafe_code)]
    // SAFETY: `GetThreadDesktop` returns a system-owned handle for the current thread (must not be
    // closed by caller).
    let Ok(thread_desk) = (unsafe { GetThreadDesktop(GetCurrentThreadId()) }) else {
        return false;
    };

    match (desktop_name(input_desk.0), desktop_name(thread_desk)) {
        (Some(input_name), Some(thread_name)) => input_name == thread_name,
        _ => false,
    }
}

fn query_vk_state_with_desktop_check(
    desktop_accessible: &mut Option<bool>,
    vk: u16,
) -> Option<bool> {
    #[allow(unsafe_code)]
    // SAFETY: `SetLastError`, `GetAsyncKeyState`, and `GetLastError` are thread-safe Win32 calls.
    let (state, last_err) = unsafe {
        SetLastError(NO_ERROR);
        let state = GetAsyncKeyState(i32::from(vk));
        let err = GetLastError();
        (state, err)
    };
    if (state as u16 & 0x8000) != 0 {
        return Some(true);
    }
    // Treat `0` with a Win32 error (e.g. UIPI / desktop access failure) as unavailable rather than
    // a confirmed key release.
    if state == 0 && last_err != NO_ERROR {
        return None;
    }
    // Only compare input vs. thread desktop when `GetAsyncKeyState` reports not-down, avoiding
    // desktop handle syscalls on the hot path while rejecting secure and alternate desktops.
    let on_input_desktop = *desktop_accessible.get_or_insert_with(is_hook_thread_on_input_desktop);
    if on_input_desktop {
        Some(false)
    } else {
        None
    }
}

#[derive(Debug, Clone)]
struct HotkeyRule {
    keys: HashSet<WindowsKey>,
    is_hold: bool,
    is_secondary: bool,
    triggered_in_cycle: bool,
    hold_active: bool,
}

impl HotkeyRule {
    fn parse(raw: &str, is_hold: bool, is_secondary: bool) -> Result<Self, PlatformError> {
        let normalized = normalize_windows_hotkey(Some(raw)).map_err(PlatformError::Hotkey)?;
        if normalized.is_empty() {
            return Err(PlatformError::Hotkey("empty Windows hotkey".into()));
        }
        let mut keys = HashSet::new();
        for token in normalized.split('+') {
            keys.insert(WindowsKey::from_normalized_token(token)?);
        }
        Ok(Self {
            keys,
            is_hold,
            is_secondary,
            triggered_in_cycle: false,
            hold_active: false,
        })
    }

    fn matches_active(&self, active: &HashSet<WindowsKey>) -> bool {
        if !self.keys.is_subset(active) {
            return false;
        }
        // Require exact modifier match so extra held modifiers (e.g. Shift in Ctrl+Alt+Shift+R)
        // never trigger a narrower shortcut (e.g. `ctrl+alt+r` or `f19`).
        active
            .iter()
            .all(|key| !key.is_modifier() || self.keys.contains(key))
    }
}

/// Pure, testable state machine for Windows toggle and hold hotkeys.
struct WindowsHotkeyMatcher {
    rules: Vec<HotkeyRule>,
    pressed_vks: HashSet<u16>,
    /// Pressed keys withheld from other programs, always a subset of `pressed_vks`.
    swallowed_vks: HashSet<u16>,
}

impl WindowsHotkeyMatcher {
    fn from_binding(binding: &HotkeyBinding) -> Result<Self, PlatformError> {
        binding.ensure_no_conflicts(windows_hotkeys_conflict)?;
        let mut rules = Vec::new();
        for (raw, is_hold, is_secondary) in binding.configured_slots() {
            rules.push(HotkeyRule::parse(raw, is_hold, is_secondary)?);
        }
        // Catch pairs whose normalized strings differ (e.g. `ctrl+;` vs `ctrl+:`) but resolve
        // to identical or subset virtual-key sets on the active keyboard layout.
        for i in 0..rules.len() {
            for j in (i + 1)..rules.len() {
                if rules[i].keys.is_subset(&rules[j].keys)
                    || rules[j].keys.is_subset(&rules[i].keys)
                {
                    return Err(PlatformError::Hotkey(
                        "hotkeys resolve to overlapping keys".into(),
                    ));
                }
            }
        }
        Ok(Self {
            rules,
            pressed_vks: HashSet::new(),
            swallowed_vks: HashSet::new(),
        })
    }

    fn has_active_hold(&self) -> bool {
        self.rules.iter().any(|r| r.is_hold && r.hold_active)
    }

    /// A swallowed toggle key needs the timer too: only the timer notices a desktop switch.
    fn needs_reconcile_timer(&self) -> bool {
        self.has_active_hold() || !self.swallowed_vks.is_empty()
    }

    /// Handles a keyboard hook message. Returns the hotkey events and whether to withhold the message
    /// from other programs, or `None` for messages that are not about a key press or release.
    fn on_key_message<F: FnMut(u16) -> Option<bool>>(
        &mut self,
        msg: u32,
        vk: u16,
        query_state: F,
    ) -> Option<(Vec<HotkeyEvent>, bool)> {
        match msg {
            WM_KEYDOWN | WM_SYSKEYDOWN => {
                let events = self.on_key_down(vk, query_state);
                Some((events, self.swallowed_vks.contains(&vk)))
            }
            WM_KEYUP | WM_SYSKEYUP => {
                let swallow = self.swallowed_vks.contains(&vk);
                Some((self.on_key_up(vk), swallow))
            }
            _ => None,
        }
    }

    /// A key that is a hotkey on its own would otherwise type its character or act in the focused
    /// program. Combinations pass: without their key, Win and Alt would open menus on release.
    fn is_single_key_hotkey(&self, vk: u16) -> bool {
        let key = WindowsKey::from_raw_vk(vk);
        matches!(key, WindowsKey::Vk(_))
            && self
                .rules
                .iter()
                .any(|rule| rule.keys.len() == 1 && rule.keys.contains(&key))
    }

    fn active_keys(&self) -> HashSet<WindowsKey> {
        self.pressed_vks
            .iter()
            .map(|&vk| WindowsKey::from_raw_vk(vk))
            .collect()
    }

    /// Reconciles tracked keys against live OS state (`Some(true)` = down, `Some(false)` = up,
    /// `None` = desktop state unavailable). Optionally excludes `transitioning_vk`, because Win32
    /// has not yet updated `GetAsyncKeyState` for the key currently transitioning in a hook event.
    ///
    /// Windows always reports a swallowed key as up. It counts as held until its release arrives, or
    /// until the desktop becomes unavailable, where the hook would miss that release.
    fn reconcile_tracked_keys<F: FnMut(u16) -> Option<bool>>(
        &mut self,
        transitioning_vk: Option<u16>,
        mut query_state: F,
    ) -> Vec<HotkeyEvent> {
        let mut removed_any = false;
        self.pressed_vks.retain(|&vk| {
            if Some(vk) == transitioning_vk {
                return true;
            }
            let state = query_state(vk);
            let released = if self.swallowed_vks.contains(&vk) {
                state.is_none()
            } else {
                state == Some(false)
            };
            if released {
                self.swallowed_vks.remove(&vk);
                removed_any = true;
                false
            } else {
                true
            }
        });

        let mut events = Vec::new();
        if removed_any {
            let active = self.active_keys();
            for rule in &mut self.rules {
                if !rule.keys.is_subset(&active) {
                    rule.triggered_in_cycle = false;
                    if rule.is_hold && rule.hold_active {
                        rule.hold_active = false;
                        events.push(HotkeyEvent::hold_up(
                            HotkeySource::WindowsHook,
                            rule.is_secondary,
                        ));
                    }
                }
            }
        }
        events
    }

    fn on_key_down<F: FnMut(u16) -> Option<bool>>(
        &mut self,
        vk: u16,
        mut query_state: F,
    ) -> Vec<HotkeyEvent> {
        // Validate all carried-over keys before checking for a new match so missed modifier
        // releases cannot trigger shortcuts on a subsequent unrelated keydown.
        let mut events = self.reconcile_tracked_keys(Some(vk), &mut query_state);
        let first_press = self.pressed_vks.insert(vk);
        let normalized = WindowsKey::from_raw_vk(vk);
        let active = self.active_keys();
        // Windows already knows a key that was pressed before the hook was installed. Its release
        // has to get through, or the key would stay down for other programs. Never swallow a
        // single-key hotkey when any modifier is held (e.g. `Ctrl+F19` or `Shift+CapsLock`).
        if first_press
            && self.is_single_key_hotkey(vk)
            && !active.iter().any(|key| key.is_modifier())
            && query_state(vk) != Some(true)
        {
            self.swallowed_vks.insert(vk);
        }

        for rule in &mut self.rules {
            if !rule.keys.contains(&normalized) || !rule.matches_active(&active) {
                continue;
            }
            if rule.triggered_in_cycle {
                continue;
            }
            rule.triggered_in_cycle = true;
            if rule.is_hold {
                rule.hold_active = true;
                events.push(HotkeyEvent::hold_down(
                    HotkeySource::WindowsHook,
                    rule.is_secondary,
                ));
            } else {
                events.push(HotkeyEvent::toggle(rule.is_secondary));
            }
        }
        events
    }

    fn on_key_up(&mut self, vk: u16) -> Vec<HotkeyEvent> {
        self.pressed_vks.remove(&vk);
        self.swallowed_vks.remove(&vk);
        let active = self.active_keys();
        let mut events = Vec::new();

        for rule in &mut self.rules {
            if !rule.keys.is_subset(&active) {
                rule.triggered_in_cycle = false;
                if rule.is_hold && rule.hold_active {
                    rule.hold_active = false;
                    events.push(HotkeyEvent::hold_up(
                        HotkeySource::WindowsHook,
                        rule.is_secondary,
                    ));
                }
            }
        }
        events
    }

    /// Periodic reconciliation recovering releases lost on the UAC secure desktop without requiring
    /// another keydown.
    fn reconcile_on_timer<F: FnMut(u16) -> Option<bool>>(
        &mut self,
        query_state: F,
    ) -> Vec<HotkeyEvent> {
        if !self.needs_reconcile_timer() {
            return Vec::new();
        }
        self.reconcile_tracked_keys(None, query_state)
    }
}

struct HookThreadState {
    matcher: WindowsHotkeyMatcher,
    event_tx: mpsc::Sender<HotkeyEvent>,
    reconcile_timer_id: usize,
}

impl HookThreadState {
    fn sync_reconcile_timer(&mut self) {
        let should_run = self.matcher.needs_reconcile_timer();
        if should_run && self.reconcile_timer_id == 0 {
            #[allow(unsafe_code)]
            // SAFETY: Called on the hook thread's message-pump thread to schedule `WM_TIMER`.
            let id = unsafe { SetTimer(None, 0, RECONCILE_INTERVAL_MS, None) };
            self.reconcile_timer_id = id;
        } else if !should_run && self.reconcile_timer_id != 0 {
            self.stop_reconcile_timer();
        }
    }

    fn stop_reconcile_timer(&mut self) {
        if self.reconcile_timer_id != 0 {
            let id = std::mem::replace(&mut self.reconcile_timer_id, 0);
            #[allow(unsafe_code)]
            // SAFETY: `id` was returned by `SetTimer(None, ...)` on this same thread.
            unsafe {
                let _ = KillTimer(None, id);
            }
        }
    }
}

thread_local! {
    static HOOK_STATE: RefCell<Option<HookThreadState>> = const { RefCell::new(None) };
}

/// Keystrokes PulseScribe sent itself. Keys simulated by other programs (AutoHotkey, Stream Deck,
/// remote control) are injected too, but count like physical ones.
fn is_own_input(kb: &KBDLLHOOKSTRUCT) -> bool {
    kb.flags.contains(LLKHF_INJECTED) && kb.dwExtraInfo == OWN_INPUT_TAG
}

#[allow(unsafe_code)]
unsafe extern "system" fn low_level_keyboard_proc(
    code: i32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if code == HC_ACTION as i32 && lparam.0 != 0 {
        // SAFETY: For `WH_KEYBOARD_LL` with `code == HC_ACTION`, `lparam` points to a valid
        // `KBDLLHOOKSTRUCT` for the duration of this hook callback.
        let kb = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
        if !is_own_input(kb) {
            let msg = wparam.0 as u32;
            let vk = kb.vkCode as u16;
            let swallow = catch_unwind(AssertUnwindSafe(|| {
                HOOK_STATE.with(|cell| {
                    let Ok(mut slot) = cell.try_borrow_mut() else {
                        return false;
                    };
                    let Some(state) = slot.as_mut() else {
                        return false;
                    };
                    let mut desktop_accessible = None;
                    let Some((events, swallow)) = state.matcher.on_key_message(msg, vk, |other| {
                        query_vk_state_with_desktop_check(&mut desktop_accessible, other)
                    }) else {
                        return false;
                    };
                    for event in events {
                        let _ = state.event_tx.send(event);
                    }
                    state.sync_reconcile_timer();
                    swallow
                })
            }));
            if swallow.unwrap_or(false) {
                // A nonzero result keeps the key from later hooks and the focused window.
                return LRESULT(1);
            }
        }
    }
    // SAFETY: Passing `None` as `hhk` is standard on Windows NT+ and chains to the next hook.
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

fn handle_reconcile_timer(timer_wparam: usize) {
    HOOK_STATE.with(|cell| {
        let Ok(mut slot) = cell.try_borrow_mut() else {
            return;
        };
        let Some(state) = slot.as_mut() else {
            return;
        };
        if state.reconcile_timer_id == 0 || timer_wparam != state.reconcile_timer_id {
            return;
        }
        let mut desktop_accessible = None;
        let events = state.matcher.reconcile_on_timer(|vk| {
            query_vk_state_with_desktop_check(&mut desktop_accessible, vk)
        });
        for event in events {
            let _ = state.event_tx.send(event);
        }
        state.sync_reconcile_timer();
    });
}

struct UnhookGuard(HHOOK);

impl Drop for UnhookGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            #[allow(unsafe_code)]
            // SAFETY: `self.0` was installed on this thread via `SetWindowsHookExW`.
            unsafe {
                let _ = UnhookWindowsHookEx(self.0);
            }
        }
    }
}

struct ClearHookStateGuard;

impl Drop for ClearHookStateGuard {
    fn drop(&mut self) {
        HOOK_STATE.with(|cell| {
            if let Some(mut state) = cell.borrow_mut().take() {
                state.stop_reconcile_timer();
            }
        });
    }
}

struct WindowsHotkeyHandle {
    stopped: Arc<AtomicBool>,
    hook_thread_id: Option<u32>,
    hook_thread: Option<JoinHandle<()>>,
    dispatch_thread: Option<JoinHandle<()>>,
}

impl WindowsHotkeyHandle {
    fn stop(&mut self) {
        // Prevent queued events from invoking `on_event` after `unregister()` returns,
        // including when `unregister()` is called from inside the callback itself.
        self.stopped.store(true, Ordering::Release);
        if let Some(tid) = self.hook_thread_id.take() {
            #[allow(unsafe_code)]
            // SAFETY: `tid` is the Win32 thread ID whose message queue was created before startup
            // completed; `WM_QUIT` terminates `GetMessageW` cleanly.
            unsafe {
                let _ = PostThreadMessageW(tid, WM_QUIT, WPARAM(0), LPARAM(0));
            }
        }
        if let Some(handle) = self.hook_thread.take() {
            if handle.thread().id() != thread::current().id() {
                let _ = handle.join();
            }
        }
        if let Some(handle) = self.dispatch_thread.take() {
            if handle.thread().id() != thread::current().id() {
                let _ = handle.join();
            }
        }
    }
}

impl HotkeyRegistration for WindowsHotkeyHandle {
    fn unregister(&mut self) -> Result<(), PlatformError> {
        self.stop();
        Ok(())
    }
}

impl Drop for WindowsHotkeyHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Native Windows [`HotkeyBackend`] powered by `WH_KEYBOARD_LL` + FIFO callback dispatcher.
#[derive(Debug, Default, Clone, Copy)]
pub struct WindowsHotkeyBackend;

impl HotkeyBackend for WindowsHotkeyBackend {
    fn register(
        &self,
        binding: &HotkeyBinding,
        on_event: HotkeyCallback,
    ) -> Result<Box<dyn HotkeyRegistration>, PlatformError> {
        let stopped = Arc::new(AtomicBool::new(false));
        if binding.is_empty() {
            return Ok(Box::new(WindowsHotkeyHandle {
                stopped,
                hook_thread_id: None,
                hook_thread: None,
                dispatch_thread: None,
            }));
        }

        let matcher = WindowsHotkeyMatcher::from_binding(binding)?;
        let (event_tx, event_rx) = mpsc::channel::<HotkeyEvent>();
        let dispatch_stopped = Arc::clone(&stopped);
        let dispatch_thread = thread::Builder::new()
            .name("pulsescribe-win-hotkey-dispatch".to_owned())
            .spawn(move || {
                while let Ok(event) = event_rx.recv() {
                    if dispatch_stopped.load(Ordering::Acquire) {
                        break;
                    }
                    invoke_hotkey_callback_guarded(&on_event, event);
                }
            })
            .map_err(|err| {
                PlatformError::Hotkey(format!("failed to spawn hotkey dispatcher: {err}"))
            })?;

        let (ready_tx, ready_rx) = mpsc::sync_channel::<Result<u32, PlatformError>>(1);
        let hook_thread = thread::Builder::new()
            .name("pulsescribe-win-hotkey-hook".to_owned())
            .spawn(move || {
                let _clear_guard = ClearHookStateGuard;
                HOOK_STATE.with(|cell| {
                    *cell.borrow_mut() = Some(HookThreadState {
                        matcher,
                        event_tx,
                        reconcile_timer_id: 0,
                    });
                });

                // Force-create the thread's Win32 message queue before sharing our thread ID so
                // `PostThreadMessageW(WM_QUIT)` can never race against queue creation.
                let mut msg = MSG::default();
                #[allow(unsafe_code)]
                // SAFETY: `msg` is a valid out-pointer; `PM_NOREMOVE` ensures queue creation.
                unsafe {
                    let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE);
                }

                #[allow(unsafe_code)]
                // SAFETY: `low_level_keyboard_proc` is a valid `HOOKPROC`; `UnhookGuard` unhooks
                // it on this thread before `_clear_guard` clears thread-local `HOOK_STATE`.
                let hook = match unsafe {
                    SetWindowsHookExW(WH_KEYBOARD_LL, Some(low_level_keyboard_proc), None, 0)
                } {
                    Ok(h) => UnhookGuard(h),
                    Err(err) => {
                        let _ = ready_tx.send(Err(PlatformError::Hotkey(format!(
                            "SetWindowsHookExW failed: {err}"
                        ))));
                        return;
                    }
                };

                #[allow(unsafe_code)]
                // SAFETY: `GetCurrentThreadId` takes no parameters and returns this thread's ID.
                let tid = unsafe { GetCurrentThreadId() };
                if ready_tx.send(Ok(tid)).is_err() {
                    drop(hook);
                    return;
                }

                loop {
                    #[allow(unsafe_code)]
                    // SAFETY: `msg` is a valid stack `MSG`; `GetMessageW` returns > 0 for normal
                    // messages, 0 on `WM_QUIT`, and -1 on error.
                    let ret = unsafe { GetMessageW(&mut msg, None, 0, 0) };
                    if ret.0 <= 0 {
                        break;
                    }
                    if msg.message == WM_TIMER {
                        handle_reconcile_timer(msg.wParam.0);
                    }
                }
                drop(hook);
            })
            .map_err(|err| PlatformError::Hotkey(format!("failed to spawn hook thread: {err}")))?;

        match ready_rx.recv() {
            Ok(Ok(tid)) => Ok(Box::new(WindowsHotkeyHandle {
                stopped,
                hook_thread_id: Some(tid),
                hook_thread: Some(hook_thread),
                dispatch_thread: Some(dispatch_thread),
            })),
            Ok(Err(err)) => {
                stopped.store(true, Ordering::Release);
                let _ = hook_thread.join();
                let _ = dispatch_thread.join();
                Err(err)
            }
            Err(_) => {
                stopped.store(true, Ordering::Release);
                let _ = hook_thread.join();
                let _ = dispatch_thread.join();
                Err(PlatformError::Hotkey(
                    "Windows hotkey hook startup channel closed".into(),
                ))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::clipboard::keyboard_input;
    use super::*;
    use std::time::Duration;
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        SendInput, INPUT, KEYBD_EVENT_FLAGS, KEYEVENTF_KEYUP, VIRTUAL_KEY, VK_F22, VK_F23,
    };

    #[test]
    fn matcher_handles_modifier_only_hold_and_long_holds() {
        let binding = HotkeyBinding::new(Some("ctrl+alt+r".into()), Some("ctrl+win".into()));
        let mut matcher = WindowsHotkeyMatcher::from_binding(&binding).unwrap();

        assert!(matcher
            .on_key_down(VK_LCONTROL.0, |_| Some(true))
            .is_empty());
        assert_eq!(
            matcher.on_key_down(VK_LWIN.0, |_| Some(true)),
            vec![HotkeyEvent::HoldDown {
                source: HotkeySource::WindowsHook
            }]
        );
        assert!(matcher.has_active_hold());
        // Auto-repeat while held does not re-trigger.
        assert!(matcher.on_key_down(VK_LWIN.0, |_| Some(true)).is_empty());

        // Releasing Left Ctrl while Right Ctrl is held keeps the hold active.
        assert!(matcher
            .on_key_down(VK_RCONTROL.0, |_| Some(true))
            .is_empty());
        assert!(matcher.on_key_up(VK_LCONTROL.0).is_empty());
        assert!(matcher.has_active_hold());

        // Releasing Right Ctrl ends the hold.
        assert_eq!(
            matcher.on_key_up(VK_RCONTROL.0),
            vec![HotkeyEvent::HoldUp {
                source: HotkeySource::WindowsHook
            }]
        );
        assert!(!matcher.has_active_hold());
    }

    #[test]
    fn matcher_drops_carried_over_modifiers_immediately_when_physically_up() {
        let binding = HotkeyBinding::new(Some("ctrl+alt+r".into()), None);
        let mut matcher = WindowsHotkeyMatcher::from_binding(&binding).unwrap();

        // Simulate Ctrl+Alt pressed earlier, then releases missed by the hook.
        assert!(matcher
            .on_key_down(VK_LCONTROL.0, |_| Some(true))
            .is_empty());
        assert!(matcher.on_key_down(VK_LMENU.0, |_| Some(true)).is_empty());

        // Pressing R while Ctrl & Alt are confirmed up must NOT fire ctrl+alt+r.
        assert!(matcher.on_key_down(b'R' as u16, |_| Some(false)).is_empty());
        assert!(matcher.on_key_up(b'R' as u16).is_empty());

        // Pressing Ctrl+Alt+R while Ctrl & Alt are confirmed down fires Toggle and suppresses repeat.
        assert!(matcher
            .on_key_down(VK_LCONTROL.0, |_| Some(true))
            .is_empty());
        assert!(matcher.on_key_down(VK_LMENU.0, |_| Some(true)).is_empty());
        assert_eq!(
            matcher.on_key_down(b'R' as u16, |_| Some(true)),
            vec![HotkeyEvent::Toggle]
        );
        assert!(matcher.on_key_down(b'R' as u16, |_| Some(true)).is_empty());
        assert!(matcher.on_key_up(b'R' as u16).is_empty());
        assert_eq!(
            matcher.on_key_down(b'R' as u16, |_| Some(true)),
            vec![HotkeyEvent::Toggle]
        );
    }

    #[test]
    fn matcher_reconciles_lost_hold_release_only_when_desktop_state_is_available() {
        let binding = HotkeyBinding::new(None, Some("ctrl+win".into()));
        let mut matcher = WindowsHotkeyMatcher::from_binding(&binding).unwrap();

        assert!(matcher
            .on_key_down(VK_LCONTROL.0, |_| Some(true))
            .is_empty());
        assert_eq!(
            matcher.on_key_down(VK_LWIN.0, |_| Some(true)),
            vec![HotkeyEvent::HoldDown {
                source: HotkeySource::WindowsHook
            }]
        );

        // Keys still down -> hold stays active.
        assert!(matcher.reconcile_on_timer(|_| Some(true)).is_empty());
        assert!(matcher.has_active_hold());

        // Secure desktop active (`None`) -> do NOT treat unavailable state as confirmed release.
        assert!(matcher.reconcile_on_timer(|_| None).is_empty());
        assert!(matcher.has_active_hold());

        // Back on interactive desktop with keys released -> emits exactly one HoldUp.
        assert_eq!(
            matcher.reconcile_on_timer(|_| Some(false)),
            vec![HotkeyEvent::HoldUp {
                source: HotkeySource::WindowsHook
            }]
        );
        assert!(!matcher.has_active_hold());
        // Subsequent reconciliations do not emit duplicates.
        assert!(matcher.reconcile_on_timer(|_| Some(false)).is_empty());
    }

    #[test]
    fn matcher_swallows_only_keys_that_are_a_hotkey_on_their_own() {
        let f19 = 0x82;
        let source = HotkeySource::WindowsHook;
        let down = vec![HotkeyEvent::HoldDown { source }];
        let up = vec![HotkeyEvent::HoldUp { source }];
        // Windows reports a swallowed key as up while it is held.
        let reported_up = |_| Some(false);

        let binding = HotkeyBinding::with_secondary(
            Some("ctrl+alt+r".into()),
            Some("f19".into()),
            None,
            Some("ctrl+win".into()),
        );
        let mut matcher = WindowsHotkeyMatcher::from_binding(&binding).unwrap();
        for vk in [VK_LCONTROL.0, VK_LMENU.0, b'R' as u16, VK_LWIN.0] {
            for msg in [WM_KEYDOWN, WM_KEYUP] {
                let (_, swallow) = matcher.on_key_message(msg, vk, reported_up).unwrap();
                assert!(!swallow, "{vk:#x} must reach other programs");
            }
        }

        // Press, state check, another key, repeat, and release.
        let mut send = |msg, vk| matcher.on_key_message(msg, vk, reported_up).unwrap();
        assert_eq!(send(WM_KEYDOWN, f19), (down.clone(), true));
        assert_eq!(send(WM_KEYDOWN, b'A' as u16), (vec![], false));
        assert_eq!(send(WM_KEYDOWN, f19), (vec![], true));
        assert!(matcher.reconcile_on_timer(reported_up).is_empty());
        assert_eq!(
            matcher.on_key_message(WM_KEYUP, f19, reported_up),
            Some((up.clone(), true))
        );

        // The hook misses the release on the secure desktop, so the hold ends there.
        assert_eq!(matcher.on_key_down(f19, reported_up), down);
        assert_eq!(matcher.reconcile_on_timer(|_| None), up);
        assert!(!matcher.needs_reconcile_timer());

        // The same goes for a toggle key. Its next press must trigger again.
        let toggle = HotkeyBinding::new(Some("f19".into()), None);
        let mut toggle_matcher = WindowsHotkeyMatcher::from_binding(&toggle).unwrap();
        for _ in 0..2 {
            assert_eq!(
                toggle_matcher.on_key_down(f19, reported_up),
                vec![HotkeyEvent::Toggle]
            );
            assert!(toggle_matcher.needs_reconcile_timer());
            assert!(toggle_matcher.reconcile_on_timer(|_| None).is_empty());
            assert!(!toggle_matcher.needs_reconcile_timer());
        }

        // Other programs saw the press of a key held since before the hook, so they get its release.
        let already_down = |_| Some(true);
        for (msg, events) in [(WM_KEYDOWN, down), (WM_KEYUP, up)] {
            assert_eq!(
                matcher.on_key_message(msg, f19, already_down),
                Some((events, false))
            );
        }
    }

    #[test]
    fn matcher_requires_exact_modifiers_and_does_not_swallow_modified_single_keys() {
        let f19 = 0x82;
        let capslock = 0x14;
        let all_down = |_| Some(true);

        // `ctrl+alt+r` must not trigger on `Ctrl+Alt+Shift+R`, and `ctrl+win` must not trigger on
        // `Ctrl+Shift+Win`.
        let binding = HotkeyBinding::new(Some("ctrl+alt+r".into()), Some("ctrl+win".into()));
        let mut matcher = WindowsHotkeyMatcher::from_binding(&binding).unwrap();

        assert!(matcher.on_key_down(VK_LCONTROL.0, all_down).is_empty());
        assert!(matcher.on_key_down(VK_LMENU.0, all_down).is_empty());
        assert!(matcher.on_key_down(VK_LSHIFT.0, all_down).is_empty());
        assert!(matcher.on_key_down(b'R' as u16, all_down).is_empty());
        assert!(matcher.on_key_up(b'R' as u16).is_empty());
        assert!(matcher.on_key_up(VK_LMENU.0).is_empty());

        // Ctrl+Shift+Win must not trigger `ctrl+win`.
        assert!(matcher.on_key_down(VK_LWIN.0, all_down).is_empty());
        assert!(!matcher.has_active_hold());
        assert!(matcher.on_key_up(VK_LWIN.0).is_empty());
        assert!(matcher.on_key_up(VK_LSHIFT.0).is_empty());

        // Exact Ctrl+Win triggers hold.
        assert_eq!(
            matcher.on_key_down(VK_LWIN.0, all_down),
            vec![HotkeyEvent::HoldDown {
                source: HotkeySource::WindowsHook
            }]
        );
        assert_eq!(
            matcher.on_key_up(VK_LWIN.0),
            vec![HotkeyEvent::HoldUp {
                source: HotkeySource::WindowsHook
            }]
        );
        assert!(matcher.on_key_up(VK_LCONTROL.0).is_empty());

        // `ctrl+r` must not trigger on `Ctrl+Shift+R`.
        let ctrl_r = HotkeyBinding::new(Some("ctrl+r".into()), None);
        let mut ctrl_r_matcher = WindowsHotkeyMatcher::from_binding(&ctrl_r).unwrap();
        assert!(ctrl_r_matcher
            .on_key_down(VK_LCONTROL.0, all_down)
            .is_empty());
        assert!(ctrl_r_matcher.on_key_down(VK_LSHIFT.0, all_down).is_empty());
        assert!(ctrl_r_matcher.on_key_down(b'R' as u16, all_down).is_empty());
        assert!(ctrl_r_matcher.on_key_up(b'R' as u16).is_empty());
        assert!(ctrl_r_matcher.on_key_up(VK_LSHIFT.0).is_empty());
        assert_eq!(
            ctrl_r_matcher.on_key_down(b'R' as u16, all_down),
            vec![HotkeyEvent::Toggle]
        );

        // Modified single-key hotkeys (`Ctrl+F19`, `Shift+CapsLock`) must neither trigger nor be
        // swallowed from other apps.
        let single_keys = HotkeyBinding::new(Some("capslock".into()), Some("f19".into()));
        let mut single_matcher = WindowsHotkeyMatcher::from_binding(&single_keys).unwrap();
        let ctrl_down = |vk: u16| Some(vk == VK_LCONTROL.0);
        assert_eq!(
            single_matcher.on_key_message(WM_KEYDOWN, VK_LCONTROL.0, ctrl_down),
            Some((vec![], false))
        );
        assert_eq!(
            single_matcher.on_key_message(WM_KEYDOWN, f19, ctrl_down),
            Some((vec![], false))
        );
        assert_eq!(
            single_matcher.on_key_message(WM_KEYUP, f19, ctrl_down),
            Some((vec![], false))
        );
        assert_eq!(
            single_matcher.on_key_message(WM_KEYUP, VK_LCONTROL.0, ctrl_down),
            Some((vec![], false))
        );

        let shift_down = |vk: u16| Some(vk == VK_LSHIFT.0);
        assert_eq!(
            single_matcher.on_key_message(WM_KEYDOWN, VK_LSHIFT.0, shift_down),
            Some((vec![], false))
        );
        assert_eq!(
            single_matcher.on_key_message(WM_KEYDOWN, capslock, shift_down),
            Some((vec![], false))
        );
        assert_eq!(
            single_matcher.on_key_message(WM_KEYUP, capslock, shift_down),
            Some((vec![], false))
        );
        assert_eq!(
            single_matcher.on_key_message(WM_KEYUP, VK_LSHIFT.0, shift_down),
            Some((vec![], false))
        );

        // Plain `CapsLock` and `F19` still trigger and swallow.
        let none_down = |_| Some(false);
        assert_eq!(
            single_matcher.on_key_message(WM_KEYDOWN, capslock, none_down),
            Some((vec![HotkeyEvent::Toggle], true))
        );
        assert_eq!(
            single_matcher.on_key_message(WM_KEYUP, capslock, none_down),
            Some((vec![], true))
        );
        assert_eq!(
            single_matcher.on_key_message(WM_KEYDOWN, f19, none_down),
            Some((
                vec![HotkeyEvent::HoldDown {
                    source: HotkeySource::WindowsHook
                }],
                true
            ))
        );
        assert_eq!(
            single_matcher.on_key_message(WM_KEYUP, f19, none_down),
            Some((
                vec![HotkeyEvent::HoldUp {
                    source: HotkeySource::WindowsHook
                }],
                true
            ))
        );
    }

    #[test]
    fn matcher_rejects_overlapping_toggle_and_hold() {
        let binding = HotkeyBinding::new(Some("ctrl+win+r".into()), Some("ctrl+win".into()));
        assert!(WindowsHotkeyMatcher::from_binding(&binding).is_err());

        let sec_conflict = HotkeyBinding::with_secondary(
            Some("ctrl+alt+r".into()),
            Some("ctrl+win".into()),
            Some("ctrl+alt+r".into()),
            None,
        );
        assert!(WindowsHotkeyMatcher::from_binding(&sec_conflict).is_err());

        // Different punctuation tokens that map to the same VK (e.g. `;` and `:` -> VK_OEM_1)
        // must also be rejected after parsing.
        let same_vk =
            HotkeyBinding::with_secondary(Some("ctrl+;".into()), None, Some("ctrl+:".into()), None);
        if let (Ok(a), Ok(b)) = (
            HotkeyRule::parse("ctrl+;", false, false),
            HotkeyRule::parse("ctrl+:", false, true),
        ) {
            if a.keys == b.keys {
                assert!(WindowsHotkeyMatcher::from_binding(&same_vk).is_err());
            }
        }
    }

    #[test]
    fn matcher_emits_secondary_toggle_and_hold_events() {
        let binding = HotkeyBinding::with_secondary(
            Some("ctrl+alt+r".into()),
            Some("ctrl+win".into()),
            Some("ctrl+alt+a".into()),
            Some("alt+win".into()),
        );
        let mut matcher = WindowsHotkeyMatcher::from_binding(&binding).unwrap();

        assert!(matcher
            .on_key_down(VK_LCONTROL.0, |_| Some(true))
            .is_empty());
        assert!(matcher.on_key_down(VK_LMENU.0, |_| Some(true)).is_empty());
        assert_eq!(
            matcher.on_key_down(b'A' as u16, |_| Some(true)),
            vec![HotkeyEvent::SecondaryToggle]
        );
        assert!(matcher.on_key_up(b'A' as u16).is_empty());
        assert!(matcher.on_key_up(VK_LCONTROL.0).is_empty());

        // Alt is still down; pressing Win fires SecondaryHoldDown, releasing ends it.
        assert_eq!(
            matcher.on_key_down(VK_LWIN.0, |_| Some(true)),
            vec![HotkeyEvent::SecondaryHoldDown {
                source: HotkeySource::WindowsHook
            }]
        );
        assert_eq!(
            matcher.on_key_up(VK_LWIN.0),
            vec![HotkeyEvent::SecondaryHoldUp {
                source: HotkeySource::WindowsHook
            }]
        );
    }

    /// Sends real key events through the installed hooks. `extra_info` replaces PulseScribe's tag.
    fn send_keys(keys: &[(VIRTUAL_KEY, KEYBD_EVENT_FLAGS)], extra_info: Option<usize>) {
        let inputs: Vec<INPUT> = keys
            .iter()
            .map(|&(vk, flags)| {
                let mut input = keyboard_input(vk, flags);
                if let Some(extra_info) = extra_info {
                    input.Anonymous.ki.dwExtraInfo = extra_info;
                }
                input
            })
            .collect();
        #[allow(unsafe_code)]
        // SAFETY: `inputs` is a valid slice of `INPUT` structs sized by `size_of::<INPUT>()`.
        let sent = unsafe { SendInput(&inputs, std::mem::size_of::<INPUT>() as i32) };
        assert_eq!(
            sent as usize,
            inputs.len(),
            "SendInput must reach the desktop"
        );
    }

    fn register_hold(hotkey: &str) -> (Box<dyn HotkeyRegistration>, mpsc::Receiver<HotkeyEvent>) {
        let (tx, rx) = mpsc::channel();
        let registration = WindowsHotkeyBackend
            .register(
                &HotkeyBinding::new(None, Some(hotkey.into())),
                Arc::new(move |event| {
                    let _ = tx.send(event);
                }),
            )
            .expect("hook must install");
        (registration, rx)
    }

    #[test]
    fn simulated_keys_trigger_hotkeys_unless_pulsescribe_sent_them() {
        let press_and_release = |extra_info: Option<usize>| {
            // One call, so no key stays down if an assertion fails.
            let keys = [VK_LCONTROL, VK_LSHIFT, VK_F23];
            let downs = keys.iter().map(|&vk| (vk, KEYBD_EVENT_FLAGS(0)));
            let ups = keys.iter().rev().map(|&vk| (vk, KEYEVENTF_KEYUP));
            send_keys(&downs.chain(ups).collect::<Vec<_>>(), extra_info);
        };

        let (mut registration, rx) = register_hold("ctrl+shift+f23");

        let silence = Duration::from_millis(300);
        press_and_release(None);
        assert!(
            rx.recv_timeout(silence).is_err(),
            "own keystrokes must not trigger"
        );

        press_and_release(Some(0));
        let source = HotkeySource::WindowsHook;
        for expected in [
            HotkeyEvent::HoldDown { source },
            HotkeyEvent::HoldUp { source },
        ] {
            assert_eq!(rx.recv_timeout(Duration::from_secs(5)), Ok(expected));
        }
        assert!(rx.recv_timeout(silence).is_err());
        registration.unregister().unwrap();
    }

    #[test]
    fn single_key_hold_is_swallowed_and_lasts_until_release() {
        let source = HotkeySource::WindowsHook;
        // Windows calls the newest hook first, so the older one only sees what is passed on.
        let (mut other_program, seen_by_other) = register_hold("f22");
        let (mut registration, rx) = register_hold("f22");

        let down = (VK_F22, KEYBD_EVENT_FLAGS(0));
        send_keys(&[down], Some(0));
        let started = rx.recv_timeout(Duration::from_secs(5));
        // Longer than several reconciliations, with one key repeat in between.
        let early_end = rx.recv_timeout(Duration::from_millis(700));
        send_keys(&[down], Some(0));
        let repeated = rx.recv_timeout(Duration::from_millis(700));
        send_keys(&[(VK_F22, KEYEVENTF_KEYUP)], Some(0));
        let ended = rx.recv_timeout(Duration::from_secs(5));

        assert_eq!(started, Ok(HotkeyEvent::HoldDown { source }));
        assert!(early_end.is_err(), "hold ended while the key was down");
        assert!(repeated.is_err(), "key repeat must not trigger again");
        assert_eq!(ended, Ok(HotkeyEvent::HoldUp { source }));
        assert!(
            seen_by_other
                .recv_timeout(Duration::from_millis(300))
                .is_err(),
            "other programs must not see the key"
        );
        registration.unregister().unwrap();
        other_program.unregister().unwrap();
    }

    #[test]
    fn alternate_desktop_thread_treats_key_state_as_unavailable() {
        use windows::core::PCWSTR;
        use windows::Win32::System::StationsAndDesktops::{
            CreateDesktopW, SetThreadDesktop, DESKTOP_CREATEWINDOW, DESKTOP_WRITEOBJECTS,
        };

        // On the active interactive desktop, desktop verification succeeds and an unpressed key
        // (`VK_F24`) resolves to `Some(false)` rather than `None`.
        assert!(is_hook_thread_on_input_desktop());
        let mut on_active = None;
        assert_eq!(
            query_vk_state_with_desktop_check(&mut on_active, 0x87),
            Some(false)
        );
        assert_eq!(on_active, Some(true));

        struct RestoreThreadDesktopGuard(HDESK);
        impl Drop for RestoreThreadDesktopGuard {
            fn drop(&mut self) {
                #[allow(unsafe_code)]
                // SAFETY: `self.0` is the calling thread's original desktop handle.
                unsafe {
                    let _ = SetThreadDesktop(self.0);
                }
            }
        }

        // Attach a fresh thread (no windows/hooks) to an accessible alternate desktop without
        // calling `SwitchDesktop`: `OpenInputDesktop` still succeeds, yet the thread's desktop
        // differs from the active input desktop so key-state queries must return `None`.
        thread::spawn(|| {
            #[allow(unsafe_code)]
            // SAFETY: `GetThreadDesktop` returns a system-owned handle for this thread.
            let orig_desk = unsafe { GetThreadDesktop(GetCurrentThreadId()) }
                .expect("original thread desktop should resolve");

            let name =
                super::super::encode_wide_nul(format!("pulsescribe_alt_{}", std::process::id()));
            let access = DESKTOP_READOBJECTS.0
                | DESKTOP_WRITEOBJECTS.0
                | DESKTOP_CREATEWINDOW.0
                | DESKTOP_HOOKCONTROL.0;
            #[allow(unsafe_code)]
            // SAFETY: `name` is NUL-terminated UTF-16; returned handle is owned and closed by
            // `OwnedDesktop::drop` after `_restore` returns this thread to `orig_desk`.
            let alt_desk = OwnedDesktop(
                unsafe {
                    CreateDesktopW(
                        PCWSTR(name.as_ptr()),
                        PCWSTR::null(),
                        None,
                        DESKTOP_CONTROL_FLAGS(0),
                        access,
                        None,
                    )
                }
                .expect("CreateDesktopW should create an accessible alternate desktop"),
            );

            // Declared after `alt_desk` so `_restore` runs `SetThreadDesktop(orig_desk)` BEFORE
            // `OwnedDesktop::drop` calls `CloseDesktop(alt_desk)`.
            let _restore = RestoreThreadDesktopGuard(orig_desk);
            #[allow(unsafe_code)]
            // SAFETY: Fresh thread has no windows or hooks; `alt_desk.0` is valid.
            unsafe { SetThreadDesktop(alt_desk.0) }
                .expect("SetThreadDesktop should attach thread to alternate desktop");

            // Confirm `OpenInputDesktop` itself still succeeds from the alternate desktop...
            #[allow(unsafe_code)]
            // SAFETY: Opened handle is immediately closed via `OwnedDesktop`.
            let input_desk = OwnedDesktop(
                unsafe { OpenInputDesktop(DESKTOP_CONTROL_FLAGS(0), false, DESKTOP_READOBJECTS) }
                    .expect("input desktop should remain accessible"),
            );
            drop(input_desk);

            // ...yet desktop identity verification rejects it and key-state queries return `None`
            // (either via Win32 error code or via the desktop mismatch check).
            assert!(!is_hook_thread_on_input_desktop());
            let mut on_alt = None;
            assert_eq!(query_vk_state_with_desktop_check(&mut on_alt, 0x87), None);
            assert_ne!(on_alt, Some(true));
        })
        .join()
        .expect("alternate desktop test thread panicked");
    }
}
