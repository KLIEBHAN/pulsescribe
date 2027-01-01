//! Global hotkey registration trait and structured toggle/hold event contract.
//!
//! Designed to unify macOS Carbon (`RegisterEventHotKey`) + `CGEventTap` (`Fn` hold)
//! and Windows `WH_KEYBOARD_LL` (toggle + hold) behind one typed stream of [`HotkeyEvent`]s.

use std::sync::Arc;

use crate::PlatformError;

/// Identifies which OS listener emitted a hold event (plugs into `HoldHotkeyState`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HotkeySource {
    Carbon,
    EventTap,
    WindowsHook,
}

impl HotkeySource {
    /// Stable source identifier compatible with `pulsescribe_core::HoldHotkeyState`.
    pub const fn as_source_id(self) -> &'static str {
        match self {
            Self::Carbon => "carbon",
            Self::EventTap => "event_tap",
            Self::WindowsHook => "windows_hook",
        }
    }

    /// Separate hold source identifier for secondary-mode hold shortcuts so primary and
    /// secondary hold releases cannot cancel each other in `HoldHotkeyState`.
    pub const fn as_secondary_source_id(self) -> &'static str {
        match self {
            Self::Carbon => "carbon:secondary",
            Self::EventTap => "event_tap:secondary",
            Self::WindowsHook => "windows_hook:secondary",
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
    pub const fn toggle(is_secondary: bool) -> Self {
        if is_secondary {
            Self::SecondaryToggle
        } else {
            Self::Toggle
        }
    }

    pub const fn hold_down(source: HotkeySource, is_secondary: bool) -> Self {
        if is_secondary {
            Self::SecondaryHoldDown { source }
        } else {
            Self::HoldDown { source }
        }
    }

    pub const fn hold_up(source: HotkeySource, is_secondary: bool) -> Self {
        if is_secondary {
            Self::SecondaryHoldUp { source }
        } else {
            Self::HoldUp { source }
        }
    }
}

/// Configured global hotkey strings passed to a [`HotkeyBackend`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HotkeyBinding {
    pub toggle: Option<String>,
    pub hold: Option<String>,
    pub secondary_toggle: Option<String>,
    pub secondary_hold: Option<String>,
    /// macOS only: also start event tap hotkeys while other modifiers are held. Set while the
    /// settings record a hotkey, so that Fn is seen after Cmd.
    pub ignore_extra_modifiers: bool,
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
            ignore_extra_modifiers: false,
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

    /// Rejects any pair of configured hotkey slots that conflict under `conflicts`.
    pub(crate) fn ensure_no_conflicts(
        &self,
        mut conflicts: impl FnMut(Option<&str>, Option<&str>) -> bool,
    ) -> Result<(), PlatformError> {
        let slots: Vec<(&str, bool, bool)> = self.configured_slots().collect();
        for i in 0..slots.len() {
            for j in (i + 1)..slots.len() {
                if conflicts(Some(slots[i].0), Some(slots[j].0)) {
                    return Err(PlatformError::Hotkey(format!(
                        "hotkeys overlap ({} and {})",
                        slots[i].0, slots[j].0
                    )));
                }
            }
        }
        Ok(())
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

/// Invokes a hotkey callback while catching panics so they never unwind across OS callback threads.
pub(crate) fn invoke_hotkey_callback_guarded(cb: &HotkeyCallback, event: HotkeyEvent) {
    if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| cb(event))).is_err() {
        tracing::error!("hotkey callback panicked; suppressed across callback boundary");
    }
}

/// Handle representing an active global hotkey registration.
///
/// Implementations should also clean up OS registrations in `Drop`.
pub trait HotkeyRegistration: Send {
    fn unregister(&mut self) -> Result<(), PlatformError>;

    /// Returns `true` when every configured hotkey slot is actively registered.
    ///
    /// Backends that keep partial registrations active (for example macOS Carbon toggles while
    /// Input Monitoring permission is still missing for `CGEventTap` slots) return `false` so
    /// callers can retry once permissions are granted.
    fn is_complete(&self) -> bool {
        true
    }
}

/// Boundary for registering global toggle and hold hotkeys.
pub trait HotkeyBackend: Send + Sync {
    fn register(
        &self,
        binding: &HotkeyBinding,
        on_event: HotkeyCallback,
    ) -> Result<Box<dyn HotkeyRegistration>, PlatformError>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hotkey_event_constructors_select_primary_and_secondary_variants() {
        assert_eq!(HotkeyEvent::toggle(false), HotkeyEvent::Toggle);
        assert_eq!(HotkeyEvent::toggle(true), HotkeyEvent::SecondaryToggle);
        assert_eq!(
            HotkeyEvent::hold_down(HotkeySource::EventTap, false),
            HotkeyEvent::HoldDown {
                source: HotkeySource::EventTap,
            }
        );
        assert_eq!(
            HotkeyEvent::hold_down(HotkeySource::WindowsHook, true),
            HotkeyEvent::SecondaryHoldDown {
                source: HotkeySource::WindowsHook,
            }
        );
        assert_eq!(
            HotkeyEvent::hold_up(HotkeySource::Carbon, false),
            HotkeyEvent::HoldUp {
                source: HotkeySource::Carbon,
            }
        );
        assert_eq!(
            HotkeyEvent::hold_up(HotkeySource::Carbon, true),
            HotkeyEvent::SecondaryHoldUp {
                source: HotkeySource::Carbon,
            }
        );
    }

    #[test]
    fn ensure_no_conflicts_rejects_overlapping_slots_and_guarded_callback_catches_panics() {
        let binding = HotkeyBinding::with_secondary(
            Some("f19".into()),
            Some("fn".into()),
            Some("f19".into()),
            None,
        );
        assert!(binding.ensure_no_conflicts(|a, b| a == b).is_err());

        let clean = HotkeyBinding::new(Some("f19".into()), Some("fn".into()));
        assert!(clean.ensure_no_conflicts(|a, b| a == b).is_ok());

        let panicking: HotkeyCallback = Arc::new(|_| panic!("boom"));
        invoke_hotkey_callback_guarded(&panicking, HotkeyEvent::Toggle);
    }
}
