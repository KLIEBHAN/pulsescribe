//! Native macOS adapters for `pulsescribe-platform`.
//!
//! All `unsafe` FFI calls are confined to this module tree behind safe trait implementations.

use std::ffi::{c_int, c_void};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::mpsc;
use std::time::Duration;

pub mod app_detection;
pub mod clipboard;
pub mod hotkey;
pub mod permissions;
pub mod sound;

pub use app_detection::MacOsAppDetector;
pub use clipboard::{MacOsClipboard, MacOsPasteKeySender};
pub use hotkey::{probe_carbon_hotkey, MacOsHotkeyBackend};
pub use permissions::MacOsPermissionsChecker;
pub use sound::MacOsSoundPlayer;

#[allow(unsafe_code)]
extern "C" {
    fn pthread_main_np() -> c_int;
    static _dispatch_main_q: c_void;
    fn dispatch_async_f(
        queue: *const c_void,
        context: *mut c_void,
        work: unsafe extern "C" fn(*mut c_void),
    );
}

struct MainThreadWork<F, T> {
    f: F,
    tx: mpsc::SyncSender<T>,
}

#[allow(unsafe_code)]
unsafe extern "C" fn dispatch_main_thread_work<F, T>(context: *mut c_void)
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    if context.is_null() {
        return;
    }
    // SAFETY: `context` was created with `Box::into_raw` by `run_on_main_thread_with_timeout`
    // and is reclaimed exactly once on the main dispatch queue.
    let work = unsafe { Box::from_raw(context.cast::<MainThreadWork<F, T>>()) };
    if let Ok(value) = catch_unwind(AssertUnwindSafe(work.f)) {
        let _ = work.tx.send(value);
    }
}

/// Runs `f` strictly on the macOS main thread.
///
/// - On the main thread: executes synchronously and returns `Some(result)`.
/// - On a worker thread: dispatches `f` onto `_dispatch_main_q` and waits up to `timeout`,
///   returning `None` if no main run loop is pumping or `f` panics.
pub(super) fn run_on_main_thread_with_timeout<T, F>(timeout: Duration, f: F) -> Option<T>
where
    T: Send + 'static,
    F: FnOnce() -> T + Send + 'static,
{
    #[allow(unsafe_code)]
    // SAFETY: `pthread_main_np` is a thread-safe libSystem predicate taking no arguments.
    let is_main = unsafe { pthread_main_np() != 0 };
    if is_main {
        return Some(f());
    }

    let (tx, rx) = mpsc::sync_channel::<T>(1);
    let ctx = Box::into_raw(Box::new(MainThreadWork { f, tx })).cast::<c_void>();
    #[allow(unsafe_code)]
    // SAFETY: `_dispatch_main_q` is libdispatch's static main queue; `dispatch_main_thread_work`
    // always reclaims `ctx` via `Box::from_raw` even if the caller times out and drops `rx`.
    unsafe {
        dispatch_async_f(
            &raw const _dispatch_main_q,
            ctx,
            dispatch_main_thread_work::<F, T>,
        );
    }
    rx.recv_timeout(timeout).ok()
}
