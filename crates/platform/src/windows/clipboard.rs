//! Native Windows clipboard (`OpenClipboard` with contention retries and genuine single-attempt
//! `read_text_once`) and `Ctrl+V` shortcut injector (`SendInput`).
//!
//! Mirrors `whisper_platform/clipboard.py::WindowsClipboard` and `utils/hotkey.py`.

use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::ptr;
use std::thread;
use std::time::Duration;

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
    GetKeyboardLayout, SendInput, VkKeyScanExW, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT,
    KEYBD_EVENT_FLAGS, KEYEVENTF_KEYUP, VIRTUAL_KEY, VK_CONTROL, VK_V,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, GetForegroundWindow, GetWindowThreadProcessId, HWND_MESSAGE,
    WINDOW_EX_STYLE, WINDOW_STYLE,
};

use super::OWN_INPUT_TAG;
use crate::clipboard::{decode_windows_cf_hdrop_first_path, encode_windows_cf_hdrop};
use crate::{ClipboardBackend, ClipboardChangeToken, PasteKeySender, PlatformError};

const CF_UNICODETEXT: u32 = 13;
const CF_HDROP: u32 = 15;
const CLIPBOARD_OPEN_RETRIES: usize = 5;
const CLIPBOARD_OPEN_RETRY_DELAY: Duration = Duration::from_millis(50);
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

/// Native Win32 [`ClipboardBackend`] with lock-contention retries and single-attempt `read_text_once`.
#[derive(Debug, Default, Clone, Copy)]
pub struct WindowsClipboard;

impl WindowsClipboard {
    fn read_text_with_attempts(attempts: usize) -> Result<Option<String>, PlatformError> {
        let _guard = open_clipboard(None, attempts)?;
        #[allow(unsafe_code)]
        // SAFETY: Clipboard is open via `_guard`; missing `CF_UNICODETEXT` means non-text/empty.
        if unsafe { IsClipboardFormatAvailable(CF_UNICODETEXT) }.is_err() {
            return Ok(None);
        }

        #[allow(unsafe_code)]
        // SAFETY: Clipboard is open via `_guard`; handle remains valid until `CloseClipboard`.
        let handle = match unsafe { GetClipboardData(CF_UNICODETEXT) } {
            Ok(h) if !h.is_invalid() => h,
            _ => return Ok(None),
        };
        let hglobal = HGLOBAL(handle.0);
        #[allow(unsafe_code)]
        // SAFETY: `hglobal` is a valid clipboard global memory handle while clipboard is open.
        let byte_size = unsafe { GlobalSize(hglobal) };
        if byte_size < 2 {
            return Ok(None);
        }

        #[allow(unsafe_code)]
        // SAFETY: `hglobal` is valid while `_guard` holds the clipboard open.
        let ptr = unsafe { GlobalLock(hglobal) };
        if ptr.is_null() {
            return Err(PlatformError::Clipboard("GlobalLock failed".into()));
        }
        let _lock = GlobalLockGuard(hglobal);

        let max_units = byte_size / 2;
        let words = ptr.cast::<u16>();
        let mut units = Vec::with_capacity(max_units.min(1024));
        for idx in 0..max_units {
            #[allow(unsafe_code)]
            // SAFETY: `idx < byte_size / 2`, bounded by `GlobalSize(hglobal)`.
            let unit = unsafe { ptr::read_unaligned(words.add(idx)) };
            if unit == 0 {
                break;
            }
            units.push(unit);
        }
        Ok(Some(String::from_utf16_lossy(&units)))
    }
}

impl ClipboardBackend for WindowsClipboard {
    fn write_text(&self, text: &str) -> Result<(), PlatformError> {
        let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
        let byte_len = wide
            .len()
            .checked_mul(std::mem::size_of::<u16>())
            .ok_or_else(|| PlatformError::Clipboard("clipboard text size overflow".into()))?;

        // Prepare memory before opening the clipboard so allocation errors never empty it.
        #[allow(unsafe_code)]
        // SAFETY: `GlobalAlloc` returns an owned `HGLOBAL` wrapped in `OwnedHGlobal`.
        let hmem = unsafe { GlobalAlloc(GMEM_MOVEABLE, byte_len) }
            .map_err(|err| PlatformError::Clipboard(format!("GlobalAlloc failed: {err}")))?;
        let mut owned = OwnedHGlobal(Some(hmem));

        {
            #[allow(unsafe_code)]
            // SAFETY: `hmem` is validly allocated for `byte_len` bytes.
            let dst = unsafe { GlobalLock(hmem) };
            if dst.is_null() {
                return Err(PlatformError::Clipboard("GlobalLock failed".into()));
            }
            let _lock = GlobalLockGuard(hmem);
            #[allow(unsafe_code)]
            // SAFETY: `dst` has `byte_len` writable bytes; `wide` has `byte_len` readable bytes
            // and does not overlap with the freshly allocated global buffer.
            unsafe {
                ptr::copy_nonoverlapping(wide.as_ptr().cast::<u8>(), dst.cast::<u8>(), byte_len);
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
        // SAFETY: `hmem` is unlocked, movable, NUL-terminated UTF-16, and owned by us until
        // `SetClipboardData` succeeds (after which Windows takes ownership).
        unsafe { SetClipboardData(CF_UNICODETEXT, Some(HANDLE(hmem.0))) }
            .map_err(|err| PlatformError::Clipboard(format!("SetClipboardData failed: {err}")))?;
        owned.disarm();
        Ok(())
    }

    fn read_text(&self) -> Result<Option<String>, PlatformError> {
        Self::read_text_with_attempts(CLIPBOARD_OPEN_RETRIES)
    }

    fn read_text_once(&self) -> Result<Option<String>, PlatformError> {
        Self::read_text_with_attempts(1)
    }

    fn write_file(&self, path: &Path) -> Result<Option<ClipboardChangeToken>, PlatformError> {
        let abs_path = std::path::absolute(path).map_err(|err| {
            PlatformError::Clipboard(format!("failed to resolve file path: {err}"))
        })?;
        let wide: Vec<u16> = abs_path.as_os_str().encode_wide().collect();
        let payload = encode_windows_cf_hdrop(&wide)?;

        // Prepare global memory before opening the clipboard so allocation errors never empty it.
        #[allow(unsafe_code)]
        // SAFETY: `GlobalAlloc` returns an owned `HGLOBAL` wrapped in `OwnedHGlobal`.
        let hmem = unsafe { GlobalAlloc(GMEM_MOVEABLE, payload.len()) }
            .map_err(|err| PlatformError::Clipboard(format!("GlobalAlloc failed: {err}")))?;
        let mut owned = OwnedHGlobal(Some(hmem));

        {
            #[allow(unsafe_code)]
            // SAFETY: `hmem` is validly allocated for `payload.len()` bytes.
            let dst = unsafe { GlobalLock(hmem) };
            if dst.is_null() {
                return Err(PlatformError::Clipboard("GlobalLock failed".into()));
            }
            let _lock = GlobalLockGuard(hmem);
            #[allow(unsafe_code)]
            // SAFETY: `dst` has `payload.len()` writable bytes and does not overlap `payload`.
            unsafe {
                ptr::copy_nonoverlapping(payload.as_ptr(), dst.cast::<u8>(), payload.len());
            }
        }

        let owner = ClipboardOwnerWindow::new()?;
        let _clipboard = open_clipboard(Some(owner.0), CLIPBOARD_OPEN_RETRIES)?;
        #[allow(unsafe_code)]
        // SAFETY: Clipboard is open via `_clipboard`.
        unsafe { EmptyClipboard() }
            .map_err(|err| PlatformError::Clipboard(format!("EmptyClipboard failed: {err}")))?;

        #[allow(unsafe_code)]
        // SAFETY: `hmem` is unlocked, movable, contains a valid `DROPFILES` + double-NUL UTF-16
        // path list, and ownership transfers to Windows once `SetClipboardData` succeeds.
        unsafe { SetClipboardData(CF_HDROP, Some(HANDLE(hmem.0))) }
            .map_err(|err| PlatformError::Clipboard(format!("SetClipboardData failed: {err}")))?;
        owned.disarm();

        // Capture the sequence number before releasing the clipboard so we observe our own write.
        #[allow(unsafe_code)]
        // SAFETY: `GetClipboardSequenceNumber` is a pure Win32 query taking no arguments.
        let seq = unsafe { GetClipboardSequenceNumber() };
        Ok((seq != 0).then_some(ClipboardChangeToken(u64::from(seq))))
    }

    fn clipboard_change_token(&self) -> Option<ClipboardChangeToken> {
        #[allow(unsafe_code)]
        // SAFETY: `GetClipboardSequenceNumber` is a pure Win32 query taking no arguments.
        let seq = unsafe { GetClipboardSequenceNumber() };
        (seq != 0).then_some(ClipboardChangeToken(u64::from(seq)))
    }

    fn read_file(&self) -> Result<Option<PathBuf>, PlatformError> {
        let _guard = open_clipboard(None, CLIPBOARD_OPEN_RETRIES)?;
        #[allow(unsafe_code)]
        // SAFETY: Clipboard is open via `_guard`; missing `CF_HDROP` means no file list.
        if unsafe { IsClipboardFormatAvailable(CF_HDROP) }.is_err() {
            return Ok(None);
        }
        #[allow(unsafe_code)]
        // SAFETY: Clipboard is open via `_guard`; handle stays valid until `CloseClipboard`.
        let handle = match unsafe { GetClipboardData(CF_HDROP) } {
            Ok(h) if !h.is_invalid() => h,
            _ => return Ok(None),
        };
        let hglobal = HGLOBAL(handle.0);
        #[allow(unsafe_code)]
        // SAFETY: `hglobal` is a valid clipboard global memory handle while clipboard is open.
        let byte_size = unsafe { GlobalSize(hglobal) };
        if byte_size < 20 {
            return Ok(None);
        }
        #[allow(unsafe_code)]
        // SAFETY: `hglobal` is valid while `_guard` holds the clipboard open.
        let ptr = unsafe { GlobalLock(hglobal) };
        if ptr.is_null() {
            return Err(PlatformError::Clipboard("GlobalLock failed".into()));
        }
        let _lock = GlobalLockGuard(hglobal);
        #[allow(unsafe_code)]
        // SAFETY: `ptr` points to `byte_size` readable bytes bounded by `GlobalSize(hglobal)`.
        let slice = unsafe { std::slice::from_raw_parts(ptr.cast::<u8>(), byte_size) };
        Ok(decode_windows_cf_hdrop_first_path(slice).map(PathBuf::from))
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

/// Returns the keys left logically down if `SendInput` only injected a prefix of
/// `[Ctrl down, V down, V up, Ctrl up]`.
fn pending_keyups_after_partial_send(sent: usize, vk_v: VIRTUAL_KEY) -> Vec<VIRTUAL_KEY> {
    match sent {
        1 => vec![VK_CONTROL],
        2 => vec![vk_v, VK_CONTROL],
        3 => vec![VK_CONTROL],
        _ => Vec::new(),
    }
}

/// Emits `Ctrl+V` atomically on Windows via `SendInput`.
#[derive(Debug, Default, Clone, Copy)]
pub struct WindowsPasteKeySender;

impl PasteKeySender for WindowsPasteKeySender {
    fn send_paste_shortcut(&self) -> Result<(), PlatformError> {
        let vk_v = resolve_paste_vk();
        let inputs = [
            keyboard_input(VK_CONTROL, KEYBD_EVENT_FLAGS(0)),
            keyboard_input(vk_v, KEYBD_EVENT_FLAGS(0)),
            keyboard_input(vk_v, KEYEVENTF_KEYUP),
            keyboard_input(VK_CONTROL, KEYEVENTF_KEYUP),
        ];
        #[allow(unsafe_code)]
        // SAFETY: `inputs` is a valid contiguous slice of `INPUT` structs sized by `size_of::<INPUT>()`.
        let sent = unsafe { SendInput(&inputs, std::mem::size_of::<INPUT>() as i32) };
        if sent as usize == inputs.len() {
            Ok(())
        } else {
            let pending_ups = pending_keyups_after_partial_send(sent as usize, vk_v);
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

    #[test]
    fn pending_keyups_tracks_only_pressed_keys_from_partial_send() {
        assert!(pending_keyups_after_partial_send(0, VK_V).is_empty());
        assert_eq!(pending_keyups_after_partial_send(1, VK_V), vec![VK_CONTROL]);
        assert_eq!(
            pending_keyups_after_partial_send(2, VK_V),
            vec![VK_V, VK_CONTROL]
        );
        assert_eq!(pending_keyups_after_partial_send(3, VK_V), vec![VK_CONTROL]);
        assert!(pending_keyups_after_partial_send(4, VK_V).is_empty());
    }

    #[test]
    fn windows_clipboard_read_write_and_vk_resolution_work_live() {
        let _guard = LIVE_CLIPBOARD_LOCK.lock().unwrap();
        let clipboard = WindowsClipboard;
        let previous = clipboard.read_text().ok().flatten();
        let _restore = RestoreClipboardGuard(previous);

        // Tolerate transient external clipboard contention on shared runners while verifying
        // neither `read_text` nor `read_text_once` returns `Unavailable`.
        assert!(matches!(
            clipboard.read_text(),
            Ok(_) | Err(PlatformError::Clipboard(_))
        ));
        assert!(matches!(
            clipboard.read_text_once(),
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
        let temp_file = std::env::temp_dir().join("pulsescribe-win-file-clipboard-test.wav");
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
