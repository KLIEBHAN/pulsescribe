//! Native Windows adapters for `pulsescribe-platform`.
//!
//! All `unsafe` Win32 FFI calls are confined to this module tree behind safe trait implementations.

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;

use windows::Win32::Foundation::{CloseHandle, HANDLE};

pub mod app_detection;
pub mod clipboard;
pub mod hotkey;
pub mod sound;

pub use app_detection::WindowsAppDetector;
pub use clipboard::{WindowsClipboard, WindowsPasteKeySender};
pub use hotkey::WindowsHotkeyBackend;
pub use sound::WindowsSoundPlayer;

/// `dwExtraInfo` of keystrokes PulseScribe sends itself (ASCII "PSCR"). The hotkey hook skips them,
/// so pasting never triggers a hotkey, while keys simulated by other programs still do.
const OWN_INPUT_TAG: usize = 0x5053_4352;

/// Owned Win32 kernel `HANDLE` closed via `CloseHandle` on drop.
pub(crate) struct OwnedHandle(pub(crate) HANDLE);

#[allow(unsafe_code)]
// SAFETY: Win32 kernel handles (`OpenProcess`, `CreateMutexW`, `CreateEventW`) are process-wide
// handles that may be signaled, waited on, and closed from any thread.
unsafe impl Send for OwnedHandle {}

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            #[allow(unsafe_code)]
            // SAFETY: `self.0` is an owned Win32 kernel handle closed exactly once.
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

/// Encodes a string or OS string as a NUL-terminated UTF-16 buffer for Win32 `*W` APIs.
pub(crate) fn encode_wide_nul(value: impl AsRef<OsStr>) -> Vec<u16> {
    value
        .as_ref()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

/// Windows has no macOS-style TCC permission prompts; reuse [`crate::DefaultPermissionsChecker`].
pub type WindowsPermissionsChecker = crate::DefaultPermissionsChecker;
