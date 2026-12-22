//! Native Windows adapters for `pulsescribe-platform`.
//!
//! All `unsafe` Win32 FFI calls are confined to this module tree behind safe trait implementations.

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

/// Windows has no macOS-style TCC permission prompts; reuse [`crate::DefaultPermissionsChecker`].
pub type WindowsPermissionsChecker = crate::DefaultPermissionsChecker;
