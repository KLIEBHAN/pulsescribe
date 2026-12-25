//! Native 60 FPS non-activating floating recording overlay for PulseScribe (ADR-003 Phase 5).
//!
//! Splits pure state/animation/layout logic (`model`) from platform-native GPU renderers:
//! - `macos`: AppKit `NSPanel` + Core Animation `CALayer` / `CAGradientLayer`
//! - `windows`: Win32 layered `WS_EX_NOACTIVATE` window + Direct2D / DirectWrite
//!
//! Keeps 0 FPS / 0 timer wakeups whenever the overlay is hidden, showing static status, or
//! settled on silence.

#[cfg(target_os = "macos")]
pub mod macos;
mod model;
#[cfg(target_os = "windows")]
pub mod windows;

use std::sync::Arc;

pub use model::OverlayCommand;

/// Internal transport trait letting [`OverlayHandle`] stay `Clone + Send + Sync` across backends.
pub(crate) trait OverlaySink: Send + Sync {
    fn send(&self, cmd: OverlayCommand);
}

struct NoopOverlaySink;

impl OverlaySink for NoopOverlaySink {
    fn send(&self, _cmd: OverlayCommand) {}
}

/// Thread-safe handle used by async daemon tasks to drive the native floating overlay.
#[derive(Clone)]
pub struct OverlayHandle {
    sink: Arc<dyn OverlaySink>,
}

impl OverlayHandle {
    /// Wrap a custom backend sink (used by the native macOS and Windows backends).
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    pub(crate) fn from_sink(sink: Arc<dyn OverlaySink>) -> Self {
        Self { sink }
    }

    /// No-op overlay handle for headless daemons, tests, or unsupported platforms.
    pub fn noop() -> Self {
        Self {
            sink: Arc::new(NoopOverlaySink),
        }
    }

    /// Queue a typed [`OverlayCommand`] onto the native UI thread.
    pub fn send(&self, cmd: OverlayCommand) {
        self.sink.send(cmd);
    }

    /// Request dismissing any visible error/status overlay back to hidden.
    pub fn dismiss(&self) {
        self.send(OverlayCommand::Dismiss);
    }

    /// Tear down timers and hide the overlay cleanly on application shutdown.
    pub fn shutdown(&self) {
        self.send(OverlayCommand::Shutdown);
    }
}
