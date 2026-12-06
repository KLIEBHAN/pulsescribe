//! Global hotkey registration trait and structured toggle/hold event contract.
//!
//! Designed to unify macOS Carbon (`RegisterEventHotKey`) + `CGEventTap` (`Fn` hold)
//! and Windows `WH_KEYBOARD_LL` (toggle + hold) behind one typed stream of [`HotkeyEvent`]s.

use std::sync::Arc;

use pulsescribe_core::HotkeyKind;

use crate::PlatformError;

/// Identifies which OS listener emitted a hold event (plugs into `HoldHotkeyState`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HotkeySource {
    Carbon,
    EventTap,
    WindowsHook,
    Mock,
}

impl HotkeySource {
    /// Stable source identifier compatible with `pulsescribe_core::HoldHotkeyState`.
    pub const fn as_source_id(self) -> &'static str {
        match self {
            Self::Carbon => "carbon",
            Self::EventTap => "event_tap",
            Self::WindowsHook => "windows_hook",
            Self::Mock => "mock",
        }
    }
}

/// Typed event delivered by a [`HotkeyBackend`] to the daemon state machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HotkeyEvent {
    /// Toggle hotkey pressed (start if idle, stop if recording).
    Toggle,
    /// Hold-to-record hotkey pressed by `source`.
    HoldDown { source: HotkeySource },
    /// Hold-to-record hotkey released by `source`.
    HoldUp { source: HotkeySource },
}

impl HotkeyEvent {
    pub const fn kind(self) -> HotkeyKind {
        match self {
            Self::Toggle => HotkeyKind::Toggle,
            Self::HoldDown { .. } | Self::HoldUp { .. } => HotkeyKind::Hold,
        }
    }
}

/// Configured global hotkey strings passed to a [`HotkeyBackend`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HotkeyBinding {
    pub toggle: Option<String>,
    pub hold: Option<String>,
}

impl HotkeyBinding {
    pub fn new(toggle: Option<String>, hold: Option<String>) -> Self {
        Self {
            toggle: normalize_opt(toggle),
            hold: normalize_opt(hold),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.toggle.is_none() && self.hold.is_none()
    }
}

fn normalize_opt(value: Option<String>) -> Option<String> {
    value.and_then(|raw| {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_owned())
        }
    })
}

/// Thread-safe callback invoked by OS hotkey hooks whenever a configured shortcut fires.
pub type HotkeyCallback = Arc<dyn Fn(HotkeyEvent) + Send + Sync>;

/// Handle representing an active global hotkey registration.
///
/// Implementations should also clean up OS registrations in `Drop`.
pub trait HotkeyRegistration: Send {
    fn unregister(&mut self) -> Result<(), PlatformError>;
}

/// Boundary for registering global toggle and hold hotkeys.
pub trait HotkeyBackend: Send + Sync {
    fn register(
        &self,
        binding: &HotkeyBinding,
        on_event: HotkeyCallback,
    ) -> Result<Box<dyn HotkeyRegistration>, PlatformError>;
}
