//! Clipboard text access, paste-shortcut boundaries, and race-free restore orchestration,
//! bridging directly into [`pulsescribe_core::TranscriptClipboardBackend`].

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::Duration;

use pulsescribe_core::{lock_unpoisoned, FilePasteResult, TranscriptClipboardBackend};

use crate::{PlatformError, PlatformKind};

/// Opaque monotonic change counter / sequence number from the OS clipboard.
///
/// Used to detect when another application overwrites or clears the clipboard without
/// locking or reading user clipboard contents.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ClipboardChangeToken(pub u64);

/// Default grace period before restoring the previous clipboard on macOS (`1.0 s`).
const MACOS_CLIPBOARD_RESTORE_DELAY: Duration = Duration::from_secs(1);
/// Default grace period before restoring the previous clipboard on Windows (`0.5 s`).
const WINDOWS_CLIPBOARD_RESTORE_DELAY: Duration = Duration::from_millis(500);

/// OS clipboard text access boundary.
pub trait ClipboardBackend: Send + Sync {
    /// Writes UTF-8 text into the system clipboard.
    fn write_text(&self, text: &str) -> Result<(), PlatformError>;

    /// Reads UTF-8 text from the system clipboard (`Ok(None)` when empty or non-text).
    fn read_text(&self) -> Result<Option<String>, PlatformError>;

    /// Places a real filesystem file reference (not plain path text) onto the system clipboard
    /// so applications and browsers accept it as a file upload on `Cmd+V` / `Ctrl+V`.
    ///
    /// Returns the OS clipboard change token immediately after the write when supported.
    fn write_file(&self, _path: &Path) -> Result<Option<ClipboardChangeToken>, PlatformError> {
        Err(PlatformError::Unavailable(
            "file clipboard copy is not supported on this platform",
        ))
    }

    /// Queries the current OS clipboard change counter without reading clipboard data.
    fn clipboard_change_token(&self) -> Option<ClipboardChangeToken> {
        None
    }

    /// Reads the first file path currently placed on the OS clipboard (`Ok(None)` when absent).
    fn read_file(&self) -> Result<Option<PathBuf>, PlatformError> {
        Ok(None)
    }
}

/// Decode the first file path from a Win32 `CF_HDROP` (`DROPFILES`) byte source without
/// reading past the NUL terminator into any uninitialized `GlobalSize` trailing slack.
#[cfg(any(target_os = "windows", test))]
pub(crate) fn decode_windows_cf_hdrop_first_path(
    len: usize,
    read_byte: impl Fn(usize) -> u8,
) -> Option<String> {
    if len < 20 {
        return None;
    }
    let read_u32 = |off: usize| {
        u32::from_le_bytes([
            read_byte(off),
            read_byte(off + 1),
            read_byte(off + 2),
            read_byte(off + 3),
        ])
    };
    let p_files = read_u32(0) as usize;
    let f_wide = read_u32(16) != 0;
    if p_files < 20 || p_files >= len {
        return None;
    }
    if f_wide {
        let mut units = Vec::new();
        let mut off = p_files;
        while len - off >= 2 {
            let unit = u16::from_le_bytes([read_byte(off), read_byte(off + 1)]);
            if unit == 0 {
                break;
            }
            units.push(unit);
            off += 2;
        }
        if units.is_empty() {
            return None;
        }
        Some(String::from_utf16_lossy(&units))
    } else {
        let mut raw = Vec::new();
        for off in p_files..len {
            let byte = read_byte(off);
            if byte == 0 {
                break;
            }
            raw.push(byte);
        }
        if raw.is_empty() {
            return None;
        }
        Some(String::from_utf8_lossy(&raw).into_owned())
    }
}

/// Encode a single Windows file path (as UTF-16 code units, without NUL terminator) into a
/// Win32 `CF_HDROP` (`DROPFILES` + double-NUL-terminated wide path list) byte buffer.
///
/// Strips any verbatim `\\?\X:\` prefix so browsers and Electron apps accept the file path.
#[cfg(any(target_os = "windows", test))]
pub(crate) fn encode_windows_cf_hdrop(path_utf16: &[u16]) -> Result<Vec<u8>, PlatformError> {
    let stripped = if path_utf16.len() >= 6
        && path_utf16[0] == u16::from(b'\\')
        && path_utf16[1] == u16::from(b'\\')
        && path_utf16[2] == u16::from(b'?')
        && path_utf16[3] == u16::from(b'\\')
        && path_utf16[5] == u16::from(b':')
    {
        &path_utf16[4..]
    } else {
        path_utf16
    };

    if stripped.is_empty() || stripped.contains(&0) {
        return Err(PlatformError::Clipboard(
            "invalid file path for CF_HDROP clipboard payload".into(),
        ));
    }

    // Win32 DROPFILES header is 20 bytes:
    // DWORD pFiles (20), POINT pt (0, 0), BOOL fNC (0), BOOL fWide (1).
    const DROPFILES_HEADER_BYTES: u32 = 20;
    let wide_units = stripped
        .len()
        .checked_add(2) // NUL for this path + NUL ending the list
        .ok_or_else(|| PlatformError::Clipboard("CF_HDROP path length overflow".into()))?;
    let total_bytes = wide_units
        .checked_mul(std::mem::size_of::<u16>())
        .and_then(|n| n.checked_add(DROPFILES_HEADER_BYTES as usize))
        .ok_or_else(|| PlatformError::Clipboard("CF_HDROP payload size overflow".into()))?;

    let mut buf = Vec::with_capacity(total_bytes);
    buf.extend_from_slice(&DROPFILES_HEADER_BYTES.to_le_bytes());
    buf.extend_from_slice(&0i32.to_le_bytes()); // pt.x
    buf.extend_from_slice(&0i32.to_le_bytes()); // pt.y
    buf.extend_from_slice(&0i32.to_le_bytes()); // fNC = FALSE
    buf.extend_from_slice(&1i32.to_le_bytes()); // fWide = TRUE
    for &unit in stripped {
        buf.extend_from_slice(&unit.to_le_bytes());
    }
    buf.extend_from_slice(&0u16.to_le_bytes());
    buf.extend_from_slice(&0u16.to_le_bytes());
    Ok(buf)
}

/// OS shortcut injector boundary (`Cmd+V` on macOS, `Ctrl+V` on Windows).
pub trait PasteKeySender: Send + Sync {
    /// Emits the platform paste shortcut to the currently focused window.
    fn send_paste_shortcut(&self) -> Result<(), PlatformError>;
}

/// Cross-platform [`ClipboardBackend`] powered by `arboard`.
///
/// Creates a transient `arboard::Clipboard` per call so the adapter stays `Send + Sync`
/// on every target. macOS and Windows retain clipboard contents after the handle drops;
/// Linux X11/Wayland requires a dedicated persistent clipboard owner backend.
#[derive(Debug, Default, Clone, Copy)]
pub struct ArboardClipboard;

impl ClipboardBackend for ArboardClipboard {
    fn write_text(&self, text: &str) -> Result<(), PlatformError> {
        let mut clipboard =
            arboard::Clipboard::new().map_err(|err| PlatformError::Clipboard(err.to_string()))?;
        clipboard
            .set_text(text.to_owned())
            .map_err(|err| PlatformError::Clipboard(err.to_string()))
    }

    fn read_text(&self) -> Result<Option<String>, PlatformError> {
        let mut clipboard =
            arboard::Clipboard::new().map_err(|err| PlatformError::Clipboard(err.to_string()))?;
        match clipboard.get_text() {
            Ok(text) => Ok(Some(text)),
            Err(arboard::Error::ContentNotAvailable) => Ok(None),
            Err(err) => Err(PlatformError::Clipboard(err.to_string())),
        }
    }
}

/// Timing and restoration policy for [`TranscriptPasteAdapter`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClipboardPastePolicy {
    pub restore_clipboard: bool,
    pub restore_delay: Duration,
}

impl ClipboardPastePolicy {
    /// Platform-default clipboard restoration policy.
    pub const fn for_platform(platform: PlatformKind, restore_clipboard: bool) -> Self {
        let restore_delay = match platform {
            PlatformKind::MacOs => MACOS_CLIPBOARD_RESTORE_DELAY,
            PlatformKind::Windows | PlatformKind::Linux | PlatformKind::Other => {
                WINDOWS_CLIPBOARD_RESTORE_DELAY
            }
        };
        Self {
            restore_clipboard,
            restore_delay,
        }
    }
}

#[derive(Debug, Default)]
struct RestoreState {
    generation: u64,
    shutdown: bool,
    /// `(expected_transcript, original_clipboard)` while a delayed restore is still pending.
    pending_restore: Option<(String, String)>,
}

/// Orchestrates copy, paste, and generation-guarded clipboard restoration behind
/// [`pulsescribe_core::TranscriptClipboardBackend`].
pub struct TranscriptPasteAdapter<C: ClipboardBackend + 'static, P: PasteKeySender> {
    clipboard: Arc<C>,
    paste_keys: P,
    policy: ClipboardPastePolicy,
    restore_state: Arc<(Mutex<RestoreState>, Condvar)>,
}

impl<C: ClipboardBackend + 'static, P: PasteKeySender> TranscriptPasteAdapter<C, P> {
    pub fn new(clipboard: Arc<C>, paste_keys: P, policy: ClipboardPastePolicy) -> Self {
        Self {
            clipboard,
            paste_keys,
            policy,
            restore_state: Arc::new((Mutex::new(RestoreState::default()), Condvar::new())),
        }
    }

    fn restore_now(&self, generation: u64, expected_current: &str, previous: &str) {
        let mut guard = lock_unpoisoned(&self.restore_state.0);
        if !guard.shutdown && guard.generation == generation {
            guard.pending_restore = None;
            restore_if_unchanged(self.clipboard.as_ref(), expected_current, previous);
        }
    }
}

impl<C: ClipboardBackend + 'static, P: PasteKeySender> Drop for TranscriptPasteAdapter<C, P> {
    fn drop(&mut self) {
        let mut guard = lock_unpoisoned(&self.restore_state.0);
        guard.shutdown = true;
        guard.pending_restore = None;
        self.restore_state.1.notify_all();
    }
}

fn restore_if_unchanged<C: ClipboardBackend>(
    clipboard: &C,
    expected_current: &str,
    previous_text: &str,
) -> bool {
    match clipboard.read_text() {
        Ok(Some(current)) if current == expected_current => {
            if let Err(err) = clipboard.write_text(previous_text) {
                tracing::warn!(error = %err, "clipboard restore failed");
                return false;
            }
            true
        }
        Ok(_) => {
            tracing::debug!("clipboard restore skipped: contents changed");
            false
        }
        Err(err) => {
            tracing::warn!(error = %err, "clipboard read before restore failed");
            false
        }
    }
}

impl<C: ClipboardBackend + 'static, P: PasteKeySender> TranscriptClipboardBackend
    for TranscriptPasteAdapter<C, P>
{
    fn paste_transcript(&mut self, text: &str) -> bool {
        let (previous_text, restore_generation) = {
            let mut guard = lock_unpoisoned(&self.restore_state.0);
            let previous = if self.policy.restore_clipboard {
                let current = self.clipboard.read_text().ok().flatten();
                match (&current, &guard.pending_restore) {
                    (Some(cur), Some((expected_transcript, original_clipboard)))
                        if cur == expected_transcript =>
                    {
                        Some(original_clipboard.clone())
                    }
                    _ => current,
                }
            } else {
                None
            };
            if let Err(err) = self.clipboard.write_text(text) {
                tracing::warn!(error = %err, "clipboard write before paste failed");
                return false;
            }
            guard.generation = guard.generation.wrapping_add(1);
            guard.pending_restore = previous
                .as_ref()
                .filter(|prev| prev.as_str() != text)
                .map(|orig| (text.to_owned(), orig.clone()));
            self.restore_state.1.notify_all();
            (previous, guard.generation)
        };

        if let Err(err) = self.paste_keys.send_paste_shortcut() {
            tracing::error!(error = %err, "auto-paste shortcut failed");
            if let Some(previous) = previous_text.filter(|prev| prev != text) {
                self.restore_now(restore_generation, text, &previous);
            }
            return false;
        }

        if let Some(previous) = previous_text.filter(|prev| prev != text) {
            if self.policy.restore_delay.is_zero() {
                self.restore_now(restore_generation, text, &previous);
            } else {
                let clipboard = Arc::clone(&self.clipboard);
                let restore_state = Arc::clone(&self.restore_state);
                let expected = text.to_owned();
                let delay = self.policy.restore_delay;
                let spawn_result = thread::Builder::new()
                    .name("pulsescribe-clipboard-restore".to_owned())
                    .spawn(move || {
                        let (lock, cvar) = &*restore_state;
                        let guard = lock_unpoisoned(lock);
                        let (mut guard, _) = cvar
                            .wait_timeout_while(guard, delay, |state| {
                                !state.shutdown && state.generation == restore_generation
                            })
                            .unwrap_or_else(|err| err.into_inner());
                        if !guard.shutdown && guard.generation == restore_generation {
                            guard.pending_restore = None;
                            restore_if_unchanged(clipboard.as_ref(), &expected, &previous);
                        }
                    });
                if let Err(err) = spawn_result {
                    tracing::warn!(error = %err, "failed to spawn clipboard restore thread");
                    let mut guard = lock_unpoisoned(&self.restore_state.0);
                    if guard.generation == restore_generation {
                        guard.pending_restore = None;
                    }
                }
            }
        }

        true
    }

    fn copy_transcript(&mut self, text: &str) -> bool {
        let mut guard = lock_unpoisoned(&self.restore_state.0);
        match self.clipboard.write_text(text) {
            Ok(()) => {
                guard.generation = guard.generation.wrapping_add(1);
                guard.pending_restore = None;
                self.restore_state.1.notify_all();
                true
            }
            Err(err) => {
                tracing::warn!(error = %err, "clipboard copy failed");
                false
            }
        }
    }

    fn copy_file(&mut self, path: &Path) -> Result<Option<u64>, String> {
        let mut guard = lock_unpoisoned(&self.restore_state.0);
        match self.clipboard.write_file(path) {
            Ok(token) => {
                // Cancel any pending delayed text-clipboard restore so it never overwrites the file.
                guard.generation = guard.generation.wrapping_add(1);
                guard.pending_restore = None;
                self.restore_state.1.notify_all();
                Ok(token.map(|t| t.0))
            }
            Err(err) => {
                tracing::warn!(error = %err, path = %path.display(), "clipboard file copy failed");
                Err(err.to_string())
            }
        }
    }

    fn paste_file(
        &mut self,
        path: &Path,
        cancel_flag: Option<&AtomicBool>,
    ) -> Result<FilePasteResult, String> {
        let change_token = self.copy_file(path)?;
        if cancel_flag.is_some_and(|flag| flag.load(Ordering::Acquire)) {
            return Ok(FilePasteResult::Cancelled { change_token });
        }
        // Never restore previous clipboard contents after pasting a file: target apps read
        // pasted files asynchronously from disk, and the clipboard watcher cleans up the temp WAV
        // automatically once the user copies something else.
        match self.paste_keys.send_paste_shortcut() {
            Ok(()) => Ok(FilePasteResult::Pasted { change_token }),
            Err(err) => {
                tracing::error!(error = %err, "auto-paste shortcut failed for audio file");
                Ok(FilePasteResult::CopiedOnly {
                    change_token,
                    error: err.to_string(),
                })
            }
        }
    }

    fn clipboard_change_token(&self) -> Option<u64> {
        self.clipboard.clipboard_change_token().map(|t| t.0)
    }

    fn read_file(&self) -> Result<Option<PathBuf>, String> {
        self.clipboard.read_file().map_err(|err| err.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pulsescribe_core::TranscriptDelivery;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[derive(Default)]
    struct StubClipboard {
        text: Mutex<Option<String>>,
        file: Mutex<Option<std::path::PathBuf>>,
        change_count: AtomicUsize,
    }

    impl StubClipboard {
        fn with_text(initial: &str) -> Self {
            Self {
                text: Mutex::new(Some(initial.to_owned())),
                ..Self::default()
            }
        }
    }

    impl ClipboardBackend for StubClipboard {
        fn write_text(&self, text: &str) -> Result<(), PlatformError> {
            *lock_unpoisoned(&self.text) = Some(text.to_owned());
            *lock_unpoisoned(&self.file) = None;
            self.change_count.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }

        fn read_text(&self) -> Result<Option<String>, PlatformError> {
            Ok(lock_unpoisoned(&self.text).clone())
        }

        fn write_file(&self, path: &Path) -> Result<Option<ClipboardChangeToken>, PlatformError> {
            *lock_unpoisoned(&self.text) = None;
            *lock_unpoisoned(&self.file) = Some(path.to_path_buf());
            let next = self.change_count.fetch_add(1, Ordering::SeqCst) + 1;
            Ok(Some(ClipboardChangeToken(next as u64)))
        }

        fn clipboard_change_token(&self) -> Option<ClipboardChangeToken> {
            Some(ClipboardChangeToken(
                self.change_count.load(Ordering::SeqCst) as u64,
            ))
        }

        fn read_file(&self) -> Result<Option<PathBuf>, PlatformError> {
            Ok(lock_unpoisoned(&self.file).clone())
        }
    }

    struct StubPasteKeys(Result<(), &'static str>);

    impl PasteKeySender for StubPasteKeys {
        fn send_paste_shortcut(&self) -> Result<(), PlatformError> {
            self.0.map_err(|msg| PlatformError::Paste(msg.to_owned()))
        }
    }

    #[test]
    fn paste_restores_previous_clipboard_and_cancels_on_explicit_copy() {
        let clipboard = Arc::new(StubClipboard::with_text("original"));
        let mut adapter = TranscriptPasteAdapter::new(
            Arc::clone(&clipboard),
            StubPasteKeys(Ok(())),
            ClipboardPastePolicy {
                restore_clipboard: true,
                restore_delay: Duration::ZERO,
            },
        );
        assert!(adapter.paste_transcript("dictated"));
        assert_eq!(
            lock_unpoisoned(&clipboard.text).as_deref(),
            Some("original")
        );

        // Explicit copy of identical text must cancel a pending delayed restore.
        let mut delayed_adapter = TranscriptPasteAdapter::new(
            Arc::clone(&clipboard),
            StubPasteKeys(Ok(())),
            ClipboardPastePolicy {
                restore_clipboard: true,
                restore_delay: Duration::from_millis(50),
            },
        );
        assert!(delayed_adapter.paste_transcript("same"));
        assert!(delayed_adapter.copy_transcript("same"));
        thread::sleep(Duration::from_millis(80));
        assert_eq!(lock_unpoisoned(&clipboard.text).as_deref(), Some("same"));
    }

    fn wait_for_text(clipboard: &StubClipboard, expected: &str) {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while lock_unpoisoned(&clipboard.text).as_deref() != Some(expected) {
            assert!(
                std::time::Instant::now() < deadline,
                "clipboard never became {expected:?}"
            );
            thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn rapid_back_to_back_pastes_restore_original_pre_dictation_clipboard() {
        let clipboard = Arc::new(StubClipboard::with_text("pre-dictation"));
        let mut adapter = TranscriptPasteAdapter::new(
            Arc::clone(&clipboard),
            StubPasteKeys(Ok(())),
            ClipboardPastePolicy {
                restore_clipboard: true,
                // Long enough that a stalled CI runner still pastes twice before the first restore.
                restore_delay: Duration::from_millis(500),
            },
        );

        assert!(adapter.paste_transcript("first dictation"));
        assert_eq!(
            lock_unpoisoned(&clipboard.text).as_deref(),
            Some("first dictation")
        );

        // Second dictation arrives before the first restore delay finishes.
        assert!(adapter.paste_transcript("second dictation"));
        assert_eq!(
            lock_unpoisoned(&clipboard.text).as_deref(),
            Some("second dictation")
        );

        wait_for_text(&clipboard, "pre-dictation");

        // If the user copies something else between two rapid dictations, restore the user's copy.
        assert!(adapter.paste_transcript("third dictation"));
        clipboard.write_text("user-copied").unwrap();
        assert!(adapter.paste_transcript("fourth dictation"));
        wait_for_text(&clipboard, "user-copied");
    }

    #[test]
    fn failed_paste_falls_back_through_transcript_delivery() {
        let clipboard = Arc::new(StubClipboard::with_text("original"));
        let mut adapter = TranscriptPasteAdapter::new(
            Arc::clone(&clipboard),
            StubPasteKeys(Err("accessibility missing")),
            ClipboardPastePolicy {
                restore_clipboard: true,
                restore_delay: Duration::ZERO,
            },
        );
        let mut delivery = TranscriptDelivery::for_platform(true);
        let outcome = delivery.deliver("Hello world", true, &mut adapter);
        assert!(!outcome.ok);
        assert_eq!(
            lock_unpoisoned(&clipboard.text).as_deref(),
            Some("Hello world")
        );
    }

    #[test]
    fn copy_file_cancels_pending_text_restore_and_tracks_change_token() {
        let clipboard = Arc::new(StubClipboard::with_text("original"));
        let mut adapter = TranscriptPasteAdapter::new(
            Arc::clone(&clipboard),
            StubPasteKeys(Ok(())),
            ClipboardPastePolicy {
                restore_clipboard: true,
                restore_delay: Duration::from_millis(60),
            },
        );
        assert!(adapter.paste_transcript("dictated"));

        let audio_path = Path::new("/tmp/pulsescribe-sample.wav");
        let token = adapter.copy_file(audio_path).expect("copy_file succeeds");
        assert_eq!(token, adapter.clipboard_change_token());
        assert_eq!(
            lock_unpoisoned(&clipboard.file).as_deref(),
            Some(audio_path)
        );
        assert_eq!(lock_unpoisoned(&clipboard.text).as_deref(), None);

        // Delayed restore from the prior paste must not overwrite the copied audio file.
        thread::sleep(Duration::from_millis(90));
        assert_eq!(
            lock_unpoisoned(&clipboard.file).as_deref(),
            Some(audio_path)
        );
        assert_eq!(token, adapter.clipboard_change_token());
    }

    #[test]
    fn paste_file_emits_shortcut_without_restoring_text_and_falls_back_to_copied_only() {
        let clipboard = Arc::new(StubClipboard::with_text("original"));
        let mut ok_adapter = TranscriptPasteAdapter::new(
            Arc::clone(&clipboard),
            StubPasteKeys(Ok(())),
            ClipboardPastePolicy {
                restore_clipboard: true,
                restore_delay: Duration::ZERO,
            },
        );
        let audio_path = Path::new("/tmp/pulsescribe-auto-paste.wav");
        let res = ok_adapter
            .paste_file(audio_path, None)
            .expect("paste_file succeeds");
        assert_eq!(
            res,
            FilePasteResult::Pasted {
                change_token: ok_adapter.clipboard_change_token()
            }
        );
        // Must leave the audio file on the clipboard (no text restore).
        assert_eq!(
            lock_unpoisoned(&clipboard.file).as_deref(),
            Some(audio_path)
        );
        assert_eq!(lock_unpoisoned(&clipboard.text).as_deref(), None);

        let mut fail_adapter = TranscriptPasteAdapter::new(
            Arc::clone(&clipboard),
            StubPasteKeys(Err("accessibility missing")),
            ClipboardPastePolicy::for_platform(PlatformKind::current(), false),
        );
        let fallback = fail_adapter
            .paste_file(audio_path, None)
            .expect("clipboard write still succeeded");
        assert!(matches!(
            fallback,
            FilePasteResult::CopiedOnly {
                change_token: Some(_),
                ..
            }
        ));
        assert_eq!(
            lock_unpoisoned(&clipboard.file).as_deref(),
            Some(audio_path)
        );

        // When cancelled right before shortcut emission, skip emitting the paste shortcut
        // and still return the clipboard token so callers can track the file for cleanup.
        let cancelled = AtomicBool::new(true);
        let cancelled_res = fail_adapter
            .paste_file(audio_path, Some(&cancelled))
            .expect("clipboard write succeeded before cancel check");
        assert_eq!(
            cancelled_res,
            FilePasteResult::Cancelled {
                change_token: fail_adapter.clipboard_change_token()
            }
        );
    }

    #[test]
    fn encode_windows_cf_hdrop_formats_dropfiles_header_and_strips_verbatim_prefix() {
        let wide: Vec<u16> = r"\\?\C:\Users\Fabi\Temp\audio ü.wav"
            .encode_utf16()
            .collect();
        let bytes = encode_windows_cf_hdrop(&wide).expect("valid CF_HDROP");

        assert_eq!(u32::from_le_bytes(bytes[0..4].try_into().unwrap()), 20);
        assert_eq!(i32::from_le_bytes(bytes[4..8].try_into().unwrap()), 0);
        assert_eq!(i32::from_le_bytes(bytes[8..12].try_into().unwrap()), 0);
        assert_eq!(i32::from_le_bytes(bytes[12..16].try_into().unwrap()), 0);
        assert_eq!(i32::from_le_bytes(bytes[16..20].try_into().unwrap()), 1);

        let units: Vec<u16> = bytes[20..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&c| u16::from_le_bytes(c))
            .collect();
        assert_eq!(units.last_chunk::<2>(), Some(&[0, 0]));
        let decoded = String::from_utf16(&units[..units.len() - 2]).unwrap();
        assert_eq!(decoded, r"C:\Users\Fabi\Temp\audio ü.wav");
        // Verify decoding never reads past the first NUL terminator into trailing slack bytes.
        let slack_len = bytes.len() + 16;
        assert_eq!(
            decode_windows_cf_hdrop_first_path(slack_len, |idx| {
                assert!(idx < bytes.len(), "read into trailing slack at {idx}");
                bytes[idx]
            })
            .as_deref(),
            Some(r"C:\Users\Fabi\Temp\audio ü.wav")
        );

        assert!(encode_windows_cf_hdrop(&[]).is_err());
        assert!(encode_windows_cf_hdrop(&[u16::from(b'a'), 0, u16::from(b'b')]).is_err());
        assert_eq!(decode_windows_cf_hdrop_first_path(10, |_| 0), None);
    }
}
