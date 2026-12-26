//! Native Windows clipboard (`OpenClipboard` with contention retries) and `Ctrl+V` shortcut
//! injector (`SendInput`).

use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::ptr;
use std::thread;
use std::time::{Duration, Instant};

use windows::core::PCWSTR;
use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL, HWND};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, GetClipboardSequenceNumber,
    IsClipboardFormatAvailable, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::Memory::{
    GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetKeyboardLayout, SendInput, VkKeyScanExW, INPUT, INPUT_0, INPUT_KEYBOARD,
    KEYBDINPUT, KEYBD_EVENT_FLAGS, KEYEVENTF_KEYUP, VIRTUAL_KEY, VK_CONTROL, VK_LCONTROL, VK_LMENU,
    VK_LSHIFT, VK_LWIN, VK_RCONTROL, VK_RMENU, VK_RSHIFT, VK_RWIN, VK_V,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, GetForegroundWindow, GetWindowThreadProcessId, HWND_MESSAGE,
    WINDOW_EX_STYLE, WINDOW_STYLE,
};

use super::{encode_wide_nul, OWN_INPUT_TAG};
use crate::clipboard::{decode_windows_cf_hdrop_first_path, encode_windows_cf_hdrop};
use crate::{ClipboardBackend, ClipboardChangeToken, PasteKeySender, PlatformError};

const CF_UNICODETEXT: u32 = 13;
const CF_HDROP: u32 = 15;
const CLIPBOARD_OPEN_RETRIES: usize = 5;
const CLIPBOARD_OPEN_RETRY_DELAY: Duration = Duration::from_millis(50);
const PASTE_MODIFIER_VKS: [VIRTUAL_KEY; 8] = [
    VK_LCONTROL,
    VK_RCONTROL,
    VK_LMENU,
    VK_RMENU,
    VK_LSHIFT,
    VK_RSHIFT,
    VK_LWIN,
    VK_RWIN,
];
const MODIFIER_RELEASE_WAIT_TIMEOUT: Duration = Duration::from_millis(150);
const MODIFIER_RELEASE_POLL_INTERVAL: Duration = Duration::from_millis(10);
const STATIC_WINDOW_CLASS_UTF16: &[u16] = &[
    b'S' as u16,
    b'T' as u16,
    b'A' as u16,
    b'T' as u16,
    b'I' as u16,
    b'C' as u16,
    0,
];

/// Hidden message-only window used as the clipboard owner for `write_text`.
///
/// Win32 documents that calling `OpenClipboard(None)` followed by `EmptyClipboard` assigns a NULL
/// clipboard owner, causing `SetClipboardData` to fail; owning the clipboard with a valid HWND
/// avoids emptying existing clipboard data on failure, and non-delayed `CF_UNICODETEXT` handles
/// persist after `CloseClipboard` + `DestroyWindow`.
struct ClipboardOwnerWindow(HWND);

impl ClipboardOwnerWindow {
    fn new() -> Result<Self, PlatformError> {
        #[allow(unsafe_code)]
        // SAFETY: `STATIC` is a built-in Win32 window class and `HWND_MESSAGE` creates a
        // message-only window owned by this thread; destroyed by `Drop` after `CloseClipboard`.
        let hwnd = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                PCWSTR(STATIC_WINDOW_CLASS_UTF16.as_ptr()),
                PCWSTR::null(),
                WINDOW_STYLE(0),
                0,
                0,
                0,
                0,
                Some(HWND_MESSAGE),
                None,
                None,
                None,
            )
        }
        .map_err(|err| {
            PlatformError::Clipboard(format!("CreateWindowExW clipboard owner failed: {err}"))
        })?;
        Ok(Self(hwnd))
    }
}

impl Drop for ClipboardOwnerWindow {
    fn drop(&mut self) {
        #[allow(unsafe_code)]
        // SAFETY: `self.0` was created by `CreateWindowExW` on this thread and is destroyed once.
        unsafe {
            let _ = DestroyWindow(self.0);
        }
    }
}

struct ClipboardGuard;

impl Drop for ClipboardGuard {
    fn drop(&mut self) {
        #[allow(unsafe_code)]
        // SAFETY: `ClipboardGuard` is only constructed immediately after `OpenClipboard` succeeds.
        unsafe {
            let _ = CloseClipboard();
        }
    }
}

struct GlobalLockGuard(HGLOBAL);

impl Drop for GlobalLockGuard {
    fn drop(&mut self) {
        #[allow(unsafe_code)]
        // SAFETY: `GlobalLockGuard` is only constructed after a non-null `GlobalLock`.
        unsafe {
            let _ = GlobalUnlock(self.0);
        }
    }
}

/// Frees an `HGLOBAL` unless ownership has been transferred to Windows via `SetClipboardData`.
struct OwnedHGlobal(Option<HGLOBAL>);

impl OwnedHGlobal {
    fn disarm(&mut self) {
        self.0 = None;
    }
}

impl Drop for OwnedHGlobal {
    fn drop(&mut self) {
        if let Some(hmem) = self.0.take() {
            #[allow(unsafe_code)]
            // SAFETY: Ownership was never transferred to Windows, so we must free `hmem`.
            unsafe {
                let _ = GlobalFree(Some(hmem));
            }
        }
    }
}

fn open_clipboard(owner: Option<HWND>, attempts: usize) -> Result<ClipboardGuard, PlatformError> {
    let attempts = attempts.max(1);
    for attempt in 0..attempts {
        #[allow(unsafe_code)]
        // SAFETY: `owner` is either `None` (reads) or a live thread-owned window (writes).
        if unsafe { OpenClipboard(owner) }.is_ok() {
            return Ok(ClipboardGuard);
        }
        if attempt + 1 < attempts {
            thread::sleep(CLIPBOARD_OPEN_RETRY_DELAY);
        }
    }
    Err(PlatformError::Clipboard(
        "OpenClipboard failed after retries".into(),
    ))
}

fn write_clipboard_bytes(
    format: u32,
    bytes: &[u8],
) -> Result<Option<ClipboardChangeToken>, PlatformError> {
    // Prepare global memory before opening the clipboard so allocation errors never empty it.
    #[allow(unsafe_code)]
    // SAFETY: `GlobalAlloc` returns an owned `HGLOBAL` wrapped in `OwnedHGlobal`.
    let hmem = unsafe { GlobalAlloc(GMEM_MOVEABLE, bytes.len()) }
        .map_err(|err| PlatformError::Clipboard(format!("GlobalAlloc failed: {err}")))?;
    let mut owned = OwnedHGlobal(Some(hmem));

    {
        #[allow(unsafe_code)]
        // SAFETY: `hmem` is validly allocated for `bytes.len()` bytes.
        let dst = unsafe { GlobalLock(hmem) };
        if dst.is_null() {
            return Err(PlatformError::Clipboard("GlobalLock failed".into()));
        }
        let _lock = GlobalLockGuard(hmem);
        #[allow(unsafe_code)]
        // SAFETY: `dst` has `bytes.len()` writable bytes and does not overlap `bytes`.
        unsafe {
            ptr::copy_nonoverlapping(bytes.as_ptr(), dst.cast::<u8>(), bytes.len());
        }
    }

    // Create the owner window before opening the clipboard; Rust drops `_clipboard`
    // (`CloseClipboard`) before `owner` (`DestroyWindow`).
    let owner = ClipboardOwnerWindow::new()?;
    let _clipboard = open_clipboard(Some(owner.0), CLIPBOARD_OPEN_RETRIES)?;
    #[allow(unsafe_code)]
    // SAFETY: Clipboard is open via `_clipboard`.
    unsafe { EmptyClipboard() }
        .map_err(|err| PlatformError::Clipboard(format!("EmptyClipboard failed: {err}")))?;

    #[allow(unsafe_code)]
    // SAFETY: `hmem` is unlocked, movable, contains a valid payload for `format`, and ownership
    // transfers to Windows once `SetClipboardData` succeeds.
    unsafe { SetClipboardData(format, Some(HANDLE(hmem.0))) }
        .map_err(|err| PlatformError::Clipboard(format!("SetClipboardData failed: {err}")))?;
    owned.disarm();

    // Capture the sequence number before releasing the clipboard so we observe our own write.
    #[allow(unsafe_code)]
    // SAFETY: `GetClipboardSequenceNumber` is a pure Win32 query taking no arguments.
    let seq = unsafe { GetClipboardSequenceNumber() };
    Ok((seq != 0).then_some(ClipboardChangeToken(u64::from(seq))))
}

fn read_clipboard_bytes<T>(
    format: u32,
    min_bytes: usize,
    decode: impl FnOnce(*const u8, usize) -> Option<T>,
) -> Result<Option<T>, PlatformError> {
    let _guard = open_clipboard(None, CLIPBOARD_OPEN_RETRIES)?;
    #[allow(unsafe_code)]
    // SAFETY: Clipboard is open via `_guard`; error means `format` is absent.
    if unsafe { IsClipboardFormatAvailable(format) }.is_err() {
        return Ok(None);
    }

    #[allow(unsafe_code)]
    // SAFETY: Clipboard is open via `_guard`; returned handle remains valid until `CloseClipboard`.
    let handle = match unsafe { GetClipboardData(format) } {
        Ok(h) if !h.is_invalid() => h,
        _ => return Ok(None),
    };
    let hglobal = HGLOBAL(handle.0);
    #[allow(unsafe_code)]
    // SAFETY: `hglobal` is a valid clipboard global memory handle while clipboard is open.
    let byte_size = unsafe { GlobalSize(hglobal) };
    if byte_size < min_bytes {
        return Ok(None);
    }

    #[allow(unsafe_code)]
    // SAFETY: `hglobal` is valid while `_guard` holds the clipboard open.
    let ptr = unsafe { GlobalLock(hglobal) };
    if ptr.is_null() {
        return Err(PlatformError::Clipboard("GlobalLock failed".into()));
    }
    let _lock = GlobalLockGuard(hglobal);
    Ok(decode(ptr.cast::<u8>(), byte_size))
}

/// Native Win32 [`ClipboardBackend`] with lock-contention retries.
#[derive(Debug, Default, Clone, Copy)]
pub struct WindowsClipboard;

impl ClipboardBackend for WindowsClipboard {
    fn write_text(&self, text: &str) -> Result<(), PlatformError> {
        let wide = encode_wide_nul(text);
        let byte_len = wide
            .len()
            .checked_mul(std::mem::size_of::<u16>())
            .ok_or_else(|| PlatformError::Clipboard("clipboard text size overflow".into()))?;
        let mut bytes = Vec::with_capacity(byte_len);
        for unit in wide {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
        write_clipboard_bytes(CF_UNICODETEXT, &bytes)?;
        Ok(())
    }

    fn read_text(&self) -> Result<Option<String>, PlatformError> {
        read_clipboard_bytes(CF_UNICODETEXT, 2, |ptr, byte_size| {
            let max_units = byte_size / 2;
            let words = ptr.cast::<u16>();
            let mut units = Vec::with_capacity(max_units.min(1024));
            for idx in 0..max_units {
                #[allow(unsafe_code)]
                // SAFETY: `idx < byte_size / 2`, bounded by `GlobalSize(hglobal)`, and reading
                // stops at the NUL terminator before any trailing allocation slack.
                let unit = unsafe { ptr::read_unaligned(words.add(idx)) };
                if unit == 0 {
                    break;
                }
                units.push(unit);
            }
            Some(String::from_utf16_lossy(&units))
        })
    }

    fn write_file(&self, path: &Path) -> Result<Option<ClipboardChangeToken>, PlatformError> {
        let abs_path = std::path::absolute(path).map_err(|err| {
            PlatformError::Clipboard(format!("failed to resolve file path: {err}"))
        })?;
        let wide: Vec<u16> = abs_path.as_os_str().encode_wide().collect();
        let payload = encode_windows_cf_hdrop(&wide)?;
        write_clipboard_bytes(CF_HDROP, &payload)
    }

    fn clipboard_change_token(&self) -> Option<ClipboardChangeToken> {
        #[allow(unsafe_code)]
        // SAFETY: `GetClipboardSequenceNumber` is a pure Win32 query taking no arguments.
        let seq = unsafe { GetClipboardSequenceNumber() };
        (seq != 0).then_some(ClipboardChangeToken(u64::from(seq)))
    }

    fn read_file(&self) -> Result<Option<PathBuf>, PlatformError> {
        read_clipboard_bytes(CF_HDROP, 20, |ptr, byte_size| {
            decode_windows_cf_hdrop_first_path(byte_size, |offset| {
                debug_assert!(offset < byte_size);
                #[allow(unsafe_code)]
                // SAFETY: `decode_windows_cf_hdrop_first_path` only reads indices `< byte_size`
                // within the `DROPFILES` header and up to the NUL terminator, never touching
                // uninitialized `GlobalSize` trailing slack.
                unsafe {
                    ptr::read(ptr.add(offset))
                }
            })
            .map(PathBuf::from)
        })
    }
}

fn resolve_paste_vk() -> VIRTUAL_KEY {
    #[allow(unsafe_code)]
    // SAFETY: `GetForegroundWindow`, `GetWindowThreadProcessId`, `GetKeyboardLayout`, and
    // `VkKeyScanExW` are pure Win32 queries with no memory ownership requirements.
    unsafe {
        let fg_tid = {
            let hwnd = GetForegroundWindow();
            if hwnd.0.is_null() {
                0
            } else {
                GetWindowThreadProcessId(hwnd, None)
            }
        };
        let layout = GetKeyboardLayout(fg_tid);
        let scan = VkKeyScanExW(u16::from(b'v'), layout);
        if scan != -1 && ((scan >> 8) & 0xFF) == 0 {
            VIRTUAL_KEY((scan & 0xFF) as u16)
        } else {
            VK_V
        }
    }
}

/// Keyboard event for `SendInput`, marked as PulseScribe's own.
pub(super) fn keyboard_input(vk: VIRTUAL_KEY, flags: KEYBD_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: 0,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: OWN_INPUT_TAG,
            },
        },
    }
}

fn is_ctrl_vk(vk: VIRTUAL_KEY) -> bool {
    vk == VK_CONTROL || vk == VK_LCONTROL || vk == VK_RCONTROL
}

fn is_vk_physically_down(vk: VIRTUAL_KEY) -> bool {
    #[allow(unsafe_code)]
    // SAFETY: `GetAsyncKeyState` is a pure thread-safe Win32 query.
    let state = unsafe { GetAsyncKeyState(i32::from(vk.0)) };
    (state as u16 & 0x8000) != 0
}

fn currently_held_modifiers() -> Vec<VIRTUAL_KEY> {
    PASTE_MODIFIER_VKS
        .into_iter()
        .filter(|&vk| is_vk_physically_down(vk))
        .collect()
}

/// Waits briefly for physical hotkey modifiers to be released before injecting `Ctrl+V` so rapid
/// stop -> auto-paste transitions do not collide with still-held `Alt`/`Shift`/`Win` keys.
fn wait_for_modifiers_released() -> Vec<VIRTUAL_KEY> {
    let deadline = Instant::now() + MODIFIER_RELEASE_WAIT_TIMEOUT;
    loop {
        let held = currently_held_modifiers();
        if held.is_empty() {
            return held;
        }
        let now = Instant::now();
        if now >= deadline {
            return held;
        }
        let remaining = deadline.saturating_duration_since(now);
        thread::sleep(MODIFIER_RELEASE_POLL_INTERVAL.min(remaining));
    }
}

/// Builds the `SendInput` sequence for `Ctrl+V`, accounting for any modifier keys still physically
/// held after the release wait:
/// - Non-Ctrl modifiers (`Alt`/`Shift`/`Win`) are released before pressing `V` so the target app
///   receives `Ctrl+V` instead of `Ctrl+Alt+V` or `Ctrl+Win+V`.
/// - If `Ctrl` itself is already physically held, omit synthetic `Ctrl` down/up so releasing
///   `SendInput` never desynchronizes the user's held `Ctrl` key.
fn build_paste_inputs(vk_v: VIRTUAL_KEY, held_modifiers: &[VIRTUAL_KEY]) -> Vec<INPUT> {
    let ctrl_already_held = held_modifiers.iter().any(|&vk| is_ctrl_vk(vk));
    let mut inputs = Vec::with_capacity(held_modifiers.len() + 4);
    let mut released_non_ctrl = Vec::new();
    for &vk in held_modifiers {
        if !is_ctrl_vk(vk) && !released_non_ctrl.contains(&vk) {
            released_non_ctrl.push(vk);
            inputs.push(keyboard_input(vk, KEYEVENTF_KEYUP));
        }
    }
    if !ctrl_already_held {
        inputs.push(keyboard_input(VK_CONTROL, KEYBD_EVENT_FLAGS(0)));
    }
    inputs.push(keyboard_input(vk_v, KEYBD_EVENT_FLAGS(0)));
    inputs.push(keyboard_input(vk_v, KEYEVENTF_KEYUP));
    if !ctrl_already_held {
        inputs.push(keyboard_input(VK_CONTROL, KEYEVENTF_KEYUP));
    }
    inputs
}

/// Returns the keys left logically down (in reverse press order) if `SendInput` only injected
/// the first `sent` events of `inputs`.
fn pending_keyups_after_partial_send(inputs: &[INPUT], sent: usize) -> Vec<VIRTUAL_KEY> {
    let mut pressed = Vec::new();
    for input in inputs.iter().take(sent) {
        if input.r#type != INPUT_KEYBOARD {
            continue;
        }
        #[allow(unsafe_code)]
        // SAFETY: `input.r#type == INPUT_KEYBOARD` guarantees the `ki` union field is active.
        let ki = unsafe { input.Anonymous.ki };
        if ki.dwFlags.contains(KEYEVENTF_KEYUP) {
            if let Some(pos) = pressed.iter().rposition(|&vk| vk == ki.wVk) {
                pressed.remove(pos);
            }
        } else {
            pressed.push(ki.wVk);
        }
    }
    pressed.reverse();
    pressed
}

/// Emits `Ctrl+V` atomically on Windows via `SendInput`.
#[derive(Debug, Default, Clone, Copy)]
pub struct WindowsPasteKeySender;

impl PasteKeySender for WindowsPasteKeySender {
    fn send_paste_shortcut(&self) -> Result<(), PlatformError> {
        let held_modifiers = wait_for_modifiers_released();
        let vk_v = resolve_paste_vk();
        let inputs = build_paste_inputs(vk_v, &held_modifiers);
        #[allow(unsafe_code)]
        // SAFETY: `inputs` is a valid contiguous slice of `INPUT` structs sized by `size_of::<INPUT>()`.
        let sent = unsafe { SendInput(&inputs, std::mem::size_of::<INPUT>() as i32) };
        if sent as usize == inputs.len() {
            Ok(())
        } else {
            let pending_ups = pending_keyups_after_partial_send(&inputs, sent as usize);
            if !pending_ups.is_empty() {
                let cleanup: Vec<INPUT> = pending_ups
                    .into_iter()
                    .map(|vk| keyboard_input(vk, KEYEVENTF_KEYUP))
                    .collect();
                #[allow(unsafe_code)]
                // SAFETY: `cleanup` is a valid contiguous slice of `INPUT` structs sized by `size_of::<INPUT>()`.
                unsafe {
                    let _ = SendInput(&cleanup, std::mem::size_of::<INPUT>() as i32);
                }
            }
            Err(PlatformError::Paste(format!(
                "SendInput injected {sent}/{} events (blocked by UIPI or desktop lock)",
                inputs.len()
            )))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    static LIVE_CLIPBOARD_LOCK: Mutex<()> = Mutex::new(());

    struct RestoreClipboardGuard(Option<String>);

    impl Drop for RestoreClipboardGuard {
        fn drop(&mut self) {
            if let Some(prev) = self.0.as_deref() {
                let _ = WindowsClipboard.write_text(prev);
            }
        }
    }

    fn unpack_inputs(inputs: &[INPUT]) -> Vec<(VIRTUAL_KEY, bool)> {
        inputs
            .iter()
            .map(|input| {
                assert_eq!(input.r#type, INPUT_KEYBOARD);
                #[allow(unsafe_code)]
                // SAFETY: Asserted `INPUT_KEYBOARD` immediately above.
                let ki = unsafe { input.Anonymous.ki };
                assert_eq!(ki.dwExtraInfo, OWN_INPUT_TAG);
                (ki.wVk, ki.dwFlags.contains(KEYEVENTF_KEYUP))
            })
            .collect()
    }

    #[test]
    fn build_paste_inputs_handles_clean_ctrl_and_non_ctrl_held_modifiers() {
        // 1. All modifiers up: standard Ctrl down, V down, V up, Ctrl up.
        let clean = build_paste_inputs(VK_V, &[]);
        assert_eq!(
            unpack_inputs(&clean),
            vec![
                (VK_CONTROL, false),
                (VK_V, false),
                (VK_V, true),
                (VK_CONTROL, true),
            ]
        );
        assert!(pending_keyups_after_partial_send(&clean, 0).is_empty());
        assert_eq!(
            pending_keyups_after_partial_send(&clean, 1),
            vec![VK_CONTROL]
        );
        assert_eq!(
            pending_keyups_after_partial_send(&clean, 2),
            vec![VK_V, VK_CONTROL]
        );
        assert_eq!(
            pending_keyups_after_partial_send(&clean, 3),
            vec![VK_CONTROL]
        );
        assert!(pending_keyups_after_partial_send(&clean, 4).is_empty());

        // 2. Ctrl still physically held: send only V down/up so physical Ctrl stays synchronized.
        let ctrl_held = build_paste_inputs(VK_V, &[VK_LCONTROL]);
        assert_eq!(unpack_inputs(&ctrl_held), vec![(VK_V, false), (VK_V, true)]);
        assert!(pending_keyups_after_partial_send(&ctrl_held, 0).is_empty());
        assert_eq!(pending_keyups_after_partial_send(&ctrl_held, 1), vec![VK_V]);
        assert!(pending_keyups_after_partial_send(&ctrl_held, 2).is_empty());

        // 3. Alt/Win still held without Ctrl: release them before Ctrl+V.
        let alt_win_held = build_paste_inputs(VK_V, &[VK_LMENU, VK_LWIN]);
        assert_eq!(
            unpack_inputs(&alt_win_held),
            vec![
                (VK_LMENU, true),
                (VK_LWIN, true),
                (VK_CONTROL, false),
                (VK_V, false),
                (VK_V, true),
                (VK_CONTROL, true),
            ]
        );
        assert!(pending_keyups_after_partial_send(&alt_win_held, 2).is_empty());
        assert_eq!(
            pending_keyups_after_partial_send(&alt_win_held, 3),
            vec![VK_CONTROL]
        );
        assert_eq!(
            pending_keyups_after_partial_send(&alt_win_held, 4),
            vec![VK_V, VK_CONTROL]
        );
        assert_eq!(
            pending_keyups_after_partial_send(&alt_win_held, 5),
            vec![VK_CONTROL]
        );
        assert!(pending_keyups_after_partial_send(&alt_win_held, 6).is_empty());

        // 4. Ctrl + Win still held (e.g. rapid `ctrl+win` release): release Win only, then tap V.
        let ctrl_win_held = build_paste_inputs(VK_V, &[VK_RCONTROL, VK_LWIN]);
        assert_eq!(
            unpack_inputs(&ctrl_win_held),
            vec![(VK_LWIN, true), (VK_V, false), (VK_V, true)]
        );
        assert!(pending_keyups_after_partial_send(&ctrl_win_held, 1).is_empty());
        assert_eq!(
            pending_keyups_after_partial_send(&ctrl_win_held, 2),
            vec![VK_V]
        );
        assert!(pending_keyups_after_partial_send(&ctrl_win_held, 3).is_empty());
    }

    #[test]
    fn windows_clipboard_read_write_and_vk_resolution_work_live() {
        let _guard = LIVE_CLIPBOARD_LOCK.lock().unwrap();
        let clipboard = WindowsClipboard;
        let previous = clipboard.read_text().ok().flatten();
        let _restore = RestoreClipboardGuard(previous);

        // Tolerate transient external clipboard contention on shared runners while verifying
        // `read_text` never returns `Unavailable`.
        assert!(matches!(
            clipboard.read_text(),
            Ok(_) | Err(PlatformError::Clipboard(_))
        ));

        // Verify window-owned write succeeds and persists after the owner window is destroyed.
        let probe = "pulsescribe-win-clipboard-üöäß-✓";
        clipboard
            .write_text(probe)
            .expect("window-owned Windows clipboard write should succeed");
        assert_eq!(
            clipboard
                .read_text()
                .expect("Windows clipboard read after write should succeed")
                .as_deref(),
            Some(probe)
        );
        assert_ne!(resolve_paste_vk().0, 0);

        // Verify CF_HDROP file copy succeeds, does not expose CF_UNICODETEXT, and advances sequence.
        let temp_dir = tempfile::tempdir().unwrap();
        let temp_file = temp_dir
            .path()
            .join("pulsescribe-win-file-clipboard-test.wav");
        let file_token = clipboard
            .write_file(&temp_file)
            .expect("Windows CF_HDROP file write should succeed");
        assert!(file_token.is_some());
        assert_eq!(clipboard.clipboard_change_token(), file_token);
        assert_eq!(
            clipboard
                .read_file()
                .expect("Windows CF_HDROP read should succeed")
                .as_deref(),
            Some(temp_file.as_path())
        );
        assert_eq!(
            clipboard
                .read_text()
                .expect("reading non-text clipboard should return Ok(None)"),
            None
        );

        clipboard
            .write_text("after-file")
            .expect("text write after file write should succeed");
        assert_ne!(clipboard.clipboard_change_token(), file_token);
        assert_eq!(clipboard.read_file().unwrap(), None);
    }
}
