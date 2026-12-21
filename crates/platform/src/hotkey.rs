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

    /// Separate hold source identifier for secondary-mode hold shortcuts so primary and
    /// secondary hold releases cannot cancel each other in `HoldHotkeyState`.
    pub const fn as_secondary_source_id(self) -> &'static str {
        match self {
            Self::Carbon => "carbon:secondary",
            Self::EventTap => "event_tap:secondary",
            Self::WindowsHook => "windows_hook:secondary",
            Self::Mock => "mock:secondary",
        }
    }
}

/// Typed event delivered by a [`HotkeyBackend`] to the daemon state machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HotkeyEvent {
    /// Primary toggle hotkey pressed (start if idle, stop if recording).
    Toggle,
    /// Primary hold-to-record hotkey pressed by `source`.
    HoldDown { source: HotkeySource },
    /// Primary hold-to-record hotkey released by `source`.
    HoldUp { source: HotkeySource },
    /// Secondary toggle hotkey pressed (starts recording in the alternate recording mode).
    SecondaryToggle,
    /// Secondary hold-to-record hotkey pressed by `source` (alternate recording mode).
    SecondaryHoldDown { source: HotkeySource },
    /// Secondary hold-to-record hotkey released by `source`.
    SecondaryHoldUp { source: HotkeySource },
}

impl HotkeyEvent {
    pub const fn kind(self) -> HotkeyKind {
        match self {
            Self::Toggle | Self::SecondaryToggle => HotkeyKind::Toggle,
            Self::HoldDown { .. }
            | Self::HoldUp { .. }
            | Self::SecondaryHoldDown { .. }
            | Self::SecondaryHoldUp { .. } => HotkeyKind::Hold,
        }
    }

    pub const fn is_secondary(self) -> bool {
        matches!(
            self,
            Self::SecondaryToggle | Self::SecondaryHoldDown { .. } | Self::SecondaryHoldUp { .. }
        )
    }
}

/// Configured global hotkey strings passed to a [`HotkeyBackend`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HotkeyBinding {
    pub toggle: Option<String>,
    pub hold: Option<String>,
    pub secondary_toggle: Option<String>,
    pub secondary_hold: Option<String>,
}

impl HotkeyBinding {
    pub fn new(toggle: Option<String>, hold: Option<String>) -> Self {
        Self::with_secondary(toggle, hold, None, None)
    }

    pub fn with_secondary(
        toggle: Option<String>,
        hold: Option<String>,
        secondary_toggle: Option<String>,
        secondary_hold: Option<String>,
    ) -> Self {
        Self {
            toggle: normalize_opt(toggle),
            hold: normalize_opt(hold),
            secondary_toggle: normalize_opt(secondary_toggle),
            secondary_hold: normalize_opt(secondary_hold),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.toggle.is_none()
            && self.hold.is_none()
            && self.secondary_toggle.is_none()
            && self.secondary_hold.is_none()
    }

    pub fn has_secondary(&self) -> bool {
        self.secondary_toggle.is_some() || self.secondary_hold.is_some()
    }

    /// Iterate all configured `(hotkey, is_hold, is_secondary)` slots in canonical order.
    pub fn configured_slots(&self) -> impl Iterator<Item = (&str, bool, bool)> {
        [
            (self.toggle.as_deref(), false, false),
            (self.hold.as_deref(), true, false),
            (self.secondary_toggle.as_deref(), false, true),
            (self.secondary_hold.as_deref(), true, true),
        ]
        .into_iter()
        .filter_map(|(hk, is_hold, is_secondary)| hk.map(|s| (s, is_hold, is_secondary)))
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
