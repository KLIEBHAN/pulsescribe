//! State management for multi-source hold-to-record hotkeys.
//!
//! Tracks active hold sources so recording only stops once the last active source
//! has been released and only if recording was actually started by a hold event.

use std::collections::HashSet;

/// Manages active hold-to-record sources across keyboard handlers.
#[derive(Debug, Default)]
pub struct HoldHotkeyState {
    active_sources: HashSet<&'static str>,
    started_by_hold: bool,
}

impl HoldHotkeyState {
    pub fn new() -> Self {
        Self::default()
    }

    /// Register a pressed hold source.
    ///
    /// Returns `true` when `source_id` was not already active (first press).
    pub fn should_start(&mut self, source_id: &'static str) -> bool {
        self.active_sources.insert(source_id)
    }

    /// Release a hold source and report whether recording should stop.
    ///
    /// Returns `true` only when no active sources remain AND `mark_started()` was called.
    pub fn should_stop(&mut self, source_id: &'static str) -> bool {
        self.active_sources.remove(source_id);
        self.active_sources.is_empty() && self.started_by_hold
    }

    /// Mark that recording was actually started by hold.
    pub fn mark_started(&mut self) {
        self.started_by_hold = true;
    }

    /// Return the number of currently active hold sources.
    pub fn active_source_count(&self) -> usize {
        self.active_sources.len()
    }

    /// Clear all active sources and reset `started_by_hold`.
    pub fn reset(&mut self) {
        self.active_sources.clear();
        self.started_by_hold = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requires_mark_started_and_waits_for_last_source_release() {
        let mut state = HoldHotkeyState::new();

        assert!(state.should_start("carbon"));
        assert!(!state.should_start("carbon"));
        assert_eq!(state.active_source_count(), 1);
        // Released before mark_started -> does not trigger stop.
        assert!(!state.should_stop("carbon"));
        assert_eq!(state.active_source_count(), 0);

        assert!(state.should_start("carbon"));
        state.mark_started();
        assert!(state.should_start("event_tap"));
        assert_eq!(state.active_source_count(), 2);

        assert!(!state.should_stop("carbon"));
        assert!(state.should_stop("event_tap"));
        state.reset();
        assert_eq!(state.active_source_count(), 0);
        assert!(!state.should_stop("event_tap"));
    }
}
