//! Pure, deterministic state machine for the unified PulseScribe dictation daemon.
//!
//! Coordinates [`AppState`], multi-source [`HoldHotkeyState`], toggle/hold hotkeys,
//! onboarding test dictations, stale-run/generation guards,
//! watchdog timeouts, and deferred config reloads without performing OS or network I/O.

use std::path::PathBuf;
use std::time::Duration;

use pulsescribe_core::daemon_status_feedback::build_daemon_status_label;
use pulsescribe_core::overlay_feedback::SAVING_AUDIO;
use pulsescribe_core::transcript_delivery::{
    done_status, RefineFailure, AUDIO_INTERRUPTED, TEST_COMPLETE,
};
use pulsescribe_core::{
    AppState, DaemonErrorCode, DaemonStatusError, DeliveryOutcome, HoldHotkeyState,
};
use pulsescribe_platform::{HotkeyEvent, SoundName};

use crate::config::{DaemonTimings, RecordingMode};
use crate::events::DaemonEvent;

/// Whether a dictation run is a normal user dictation or an isolated onboarding test run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunKind {
    Normal,
    Test,
}

/// Metadata for the currently active recording/transcription run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveRun {
    pub run_id: u64,
    pub kind: RunKind,
    pub recording_mode: RecordingMode,
    pub target_app: Option<String>,
    pub capture_ready: bool,
    pub delivering: bool,
    pub started_by_hold: bool,
    pub started_by_secondary: bool,
    pub watchdog_token: u64,
    /// Set when the configured provider transcribes a recording the refine model could not process.
    pub refine_failure: Option<RefineFailure>,
    /// Set when text refinement failed and the original transcript is delivered instead.
    pub text_refinement_failed: bool,
    /// Microphone error that ended the recording early; the speech before it is transcribed.
    pub interruption: Option<DaemonStatusError>,
}

impl ActiveRun {
    pub const fn is_test(&self) -> bool {
        matches!(self.kind, RunKind::Test)
    }
}

/// Why a recording is copied as a file although something went wrong.
///
/// Such files are never pasted automatically and are reported as an error with `feedback()`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioFallback {
    /// Capture ended without a user stop (device lost, length cap).
    Interrupted,
    /// Neither the refine model nor the transcription provider returned text.
    RefineFailed(RefineFailure),
}

impl AudioFallback {
    pub fn feedback(self) -> String {
        match self {
            Self::Interrupted => AUDIO_INTERRUPTED.to_owned(),
            Self::RefineFailed(failure) => failure.audio_copied_status(),
        }
    }
}

/// Side-effect commands returned by [`DaemonStateMachine`] transitions for the runtime to execute.
#[derive(Debug, Clone, PartialEq)]
pub enum DaemonAction {
    PublishEvent(DaemonEvent),
    PlaySound(SoundName),
    StartCapture {
        run_id: u64,
        is_test: bool,
        recording_mode: RecordingMode,
    },
    StopCapture {
        run_id: u64,
    },
    CancelCapture {
        run_id: u64,
    },
    DeliverTranscript {
        run_id: u64,
        text: String,
        target_app: Option<String>,
        duration_secs: Option<f64>,
        /// The microphone failed during the recording: copy the text, never paste it.
        interrupted: bool,
    },
    DeliverAudioFile {
        run_id: u64,
        path: PathBuf,
        target_app: Option<String>,
        duration_secs: Option<f64>,
        fallback: Option<AudioFallback>,
    },
    SaveHistory {
        text: String,
        target_app: Option<String>,
    },
    ScheduleWatchdog {
        run_id: u64,
        token: u64,
        timeout: Duration,
    },
    CancelWatchdog,
    ScheduleIdleReset {
        generation: u64,
        delay: Duration,
    },
    ApplyPendingConfigReload,
}

/// Pure dictation daemon state machine shared across macOS and Windows.
#[derive(Debug)]
pub struct DaemonStateMachine {
    state: AppState,
    state_generation: u64,
    next_run_id: u64,
    next_watchdog_token: u64,
    active_run: Option<ActiveRun>,
    hold_state: HoldHotkeyState,
    test_hotkey_mode: bool,
    primary_recording_mode: RecordingMode,
    pending_config_reload: bool,
    timings: DaemonTimings,
}

impl Default for DaemonStateMachine {
    fn default() -> Self {
        Self::new(DaemonTimings::default())
    }
}

impl DaemonStateMachine {
    pub fn new(timings: DaemonTimings) -> Self {
        Self {
            state: AppState::Idle,
            state_generation: 0,
            next_run_id: 1,
            next_watchdog_token: 1,
            active_run: None,
            hold_state: HoldHotkeyState::new(),
            test_hotkey_mode: false,
            primary_recording_mode: RecordingMode::Transcribe,
            pending_config_reload: false,
            timings,
        }
    }

    pub const fn state(&self) -> AppState {
        self.state
    }

    pub fn active_run(&self) -> Option<&ActiveRun> {
        self.active_run.as_ref()
    }

    pub const fn is_idle_like(&self) -> bool {
        matches!(
            self.state,
            AppState::Idle | AppState::Done | AppState::NoSpeech | AppState::Error
        )
    }

    /// Audio-clipboard capture does not depend on ASR models, so it stays usable even while a
    /// local transcription model is downloading or warming up in `AppState::Loading`.
    const fn can_start_run(&self, recording_mode: RecordingMode, is_test: bool) -> bool {
        self.is_idle_like()
            || (matches!(self.state, AppState::Loading)
                && self.active_run.is_none()
                && recording_mode.is_audio_clipboard()
                && !is_test)
    }

    const fn resolved_recording_mode(&self, is_test: bool, secondary: bool) -> RecordingMode {
        if is_test {
            RecordingMode::Transcribe
        } else if secondary {
            self.primary_recording_mode.alternate()
        } else {
            self.primary_recording_mode
        }
    }

    /// Whether a config reload can be applied immediately (no active dictation run; allowed during
    /// `AppState::Loading` so switching models/modes interrupts an in-flight model download).
    pub const fn can_reload_config(&self) -> bool {
        self.active_run.is_none()
            && (self.is_idle_like() || matches!(self.state, AppState::Loading))
    }

    pub const fn is_capturing(&self) -> bool {
        matches!(self.state, AppState::Listening | AppState::Recording)
    }

    pub const fn is_processing(&self) -> bool {
        matches!(self.state, AppState::Transcribing | AppState::Refining)
    }

    pub fn update_timings(&mut self, timings: DaemonTimings) {
        self.timings = timings;
    }

    pub fn set_recording_mode(&mut self, mode: RecordingMode) {
        self.primary_recording_mode = mode;
    }

    /// Enter (or update progress within) `Loading` during startup prewarm or local model download/load.
    pub fn on_loading_started(&mut self, detail: Option<String>) -> Vec<DaemonAction> {
        if self.active_run.is_some() || (!self.is_idle_like() && self.state != AppState::Loading) {
            return Vec::new();
        }
        let mut actions = Vec::new();
        self.transition_to(AppState::Loading, detail, None, &mut actions);
        actions
    }

    /// Leave `Loading` back to `Idle` once startup prewarm or model load completes.
    pub fn on_loading_finished(&mut self) -> Vec<DaemonAction> {
        if self.state != AppState::Loading {
            return Vec::new();
        }
        let mut actions = Vec::new();
        self.transition_to(AppState::Idle, None, None, &mut actions);
        self.flush_pending_reload_if_idle(&mut actions);
        actions
    }

    /// Route global hotkey presses to isolated test dictations while onboarding is active.
    pub fn set_test_hotkey_mode(&mut self, enabled: bool) {
        self.test_hotkey_mode = enabled;
    }

    /// Handle a global hotkey event from `pulsescribe-platform`.
    pub fn on_hotkey(
        &mut self,
        event: HotkeyEvent,
        target_app: Option<String>,
    ) -> Vec<DaemonAction> {
        match event {
            HotkeyEvent::Toggle => self.on_toggle(target_app, false),
            HotkeyEvent::SecondaryToggle => self.on_toggle(target_app, true),
            HotkeyEvent::HoldDown { source } => self.on_hold_down(source, target_app, false),
            HotkeyEvent::SecondaryHoldDown { source } => {
                self.on_hold_down(source, target_app, true)
            }
            HotkeyEvent::HoldUp { source } => self.on_hold_up(source, false),
            HotkeyEvent::SecondaryHoldUp { source } => self.on_hold_up(source, true),
        }
    }

    fn on_hold_down(
        &mut self,
        source: pulsescribe_platform::HotkeySource,
        target_app: Option<String>,
        secondary: bool,
    ) -> Vec<DaemonAction> {
        let source_id = if secondary {
            source.as_secondary_source_id()
        } else {
            source.as_source_id()
        };
        if self.is_capturing() {
            if self
                .active_run
                .as_ref()
                .is_some_and(|r| r.started_by_hold && r.started_by_secondary == secondary)
            {
                // Additional hold source reporting the same in-flight hold: keep it tracked
                // so capture only stops once the last active hold source releases.
                let _ = self.hold_state.should_start(source_id);
            }
            return Vec::new();
        }
        if !self.hold_state.should_start(source_id) {
            return Vec::new();
        }
        let is_test = self.test_hotkey_mode;
        let recording_mode = self.resolved_recording_mode(is_test, secondary);
        if !self.can_start_run(recording_mode, is_test) {
            // Release tracking for this press since we cannot start right now.
            let _ = self.hold_state.should_stop(source_id);
            return self.busy_actions();
        }
        let kind = if is_test {
            RunKind::Test
        } else {
            RunKind::Normal
        };
        self.start_run(kind, target_app, true, secondary)
    }

    fn on_hold_up(
        &mut self,
        source: pulsescribe_platform::HotkeySource,
        secondary: bool,
    ) -> Vec<DaemonAction> {
        let source_id = if secondary {
            source.as_secondary_source_id()
        } else {
            source.as_source_id()
        };
        if !self.hold_state.should_stop(source_id) {
            return Vec::new();
        }
        if self.is_capturing() {
            self.stop_active_capture()
        } else {
            Vec::new()
        }
    }

    /// Explicitly start a normal dictation run (e.g., from tray menu).
    pub fn on_start_recording(&mut self, target_app: Option<String>) -> Vec<DaemonAction> {
        if !self.can_start_run(self.primary_recording_mode, false) {
            return self.busy_actions();
        }
        self.start_run(RunKind::Normal, target_app, false, false)
    }

    /// Explicitly stop an active recording run (normal or test).
    pub fn on_stop_recording(&mut self) -> Vec<DaemonAction> {
        if !self.is_capturing() {
            return Vec::new();
        }
        self.stop_active_capture()
    }

    /// Start an isolated test dictation run (no auto-paste, no history entry).
    pub fn on_start_test(&mut self) -> Vec<DaemonAction> {
        if !self.is_idle_like() {
            return Vec::new();
        }
        self.start_run(RunKind::Test, None, false, false)
    }

    /// Cancel an active recording or test run, discarding any pending transcript.
    pub fn on_cancel(&mut self) -> Vec<DaemonAction> {
        let Some(run) = self.active_run.take() else {
            return Vec::new();
        };
        self.hold_state.reset();

        let mut actions = vec![
            DaemonAction::CancelCapture { run_id: run.run_id },
            DaemonAction::CancelWatchdog,
        ];
        self.transition_to(AppState::Idle, None, None, &mut actions);
        self.flush_pending_reload_if_idle(&mut actions);
        actions
    }

    /// Notify the state machine that microphone capture is live for `run_id`.
    ///
    /// If the run was already cancelled/stopped before capture finished opening, instructs the
    /// runtime to tear down the just-opened capture stream immediately.
    pub fn on_capture_started(&mut self, run_id: u64) -> Vec<DaemonAction> {
        if !self.is_capturing() {
            return vec![DaemonAction::CancelCapture { run_id }];
        }
        let Some(run) = self.active_run.as_mut() else {
            return vec![DaemonAction::CancelCapture { run_id }];
        };
        if run.run_id != run_id {
            return vec![DaemonAction::CancelCapture { run_id }];
        }

        run.capture_ready = true;
        let started_by_hold = run.started_by_hold;

        let mut actions = Vec::new();

        // Guard against any hold release that raced ahead of `on_capture_started`.
        if started_by_hold && self.hold_state.active_source_count() == 0 {
            actions.extend(self.stop_active_capture());
            return actions;
        }

        actions.push(DaemonAction::PlaySound(SoundName::Ready));
        actions
    }

    /// Transition `Listening` -> `Recording` once live audio/speech is active.
    pub fn on_speech_detected(&mut self, run_id: u64) -> Vec<DaemonAction> {
        let Some(run) = self.active_run.as_ref() else {
            return Vec::new();
        };
        if run.run_id != run_id || self.state != AppState::Listening {
            return Vec::new();
        }
        let mut actions = Vec::new();
        self.transition_to(AppState::Recording, None, None, &mut actions);
        actions
    }

    /// Transition `Listening`/`Recording` -> `Transcribing` when batch capture stops automatically
    /// at the maximum recording duration so the captured audio is transcribed instead of wedged.
    pub fn on_capture_limit_reached(&mut self, run_id: u64) -> Vec<DaemonAction> {
        let Some(run) = self.active_run.as_ref() else {
            return Vec::new();
        };
        if run.run_id != run_id || run.delivering {
            return Vec::new();
        }
        self.transcribe_ended_capture(Some("Recording limit reached (10 min)".to_owned()))
    }

    /// Transcribe the speech recorded before the microphone failed with `err`.
    ///
    /// The text is copied but never pasted. If there is none in the end, the run still fails with
    /// `err`. Test dictations fail right away.
    pub fn on_capture_interrupted(
        &mut self,
        run_id: u64,
        err: DaemonStatusError,
    ) -> Vec<DaemonAction> {
        let Some(run) = self.active_run.as_mut() else {
            return Vec::new();
        };
        if run.run_id != run_id || run.delivering {
            return Vec::new();
        }
        if run.is_test() {
            return self.on_run_failed(run_id, err);
        }
        run.interruption = Some(err);
        self.transcribe_ended_capture(None)
    }

    /// Transition to `Transcribing` after capture ended without a user stop. Does nothing if the
    /// user stopped at the same moment.
    fn transcribe_ended_capture(&mut self, detail: Option<String>) -> Vec<DaemonAction> {
        if !self.is_capturing() {
            return Vec::new();
        }
        self.hold_state.reset();

        let mut actions = Vec::new();
        actions.push(DaemonAction::PlaySound(SoundName::Stop));
        self.transition_to(AppState::Transcribing, detail, None, &mut actions);
        self.replace_watchdog(self.timings.transcribing_timeout, &mut actions);
        actions
    }

    /// Publish live streaming interim text if it belongs to the active run.
    pub fn on_interim_text(&mut self, run_id: u64, text: String) -> Vec<DaemonAction> {
        let Some(run) = self.active_run.as_ref() else {
            return Vec::new();
        };
        if run.run_id != run_id
            || run.delivering
            || (!self.is_capturing() && self.state != AppState::Transcribing)
        {
            return Vec::new();
        }
        let mut actions = Vec::new();
        if self.state == AppState::Listening && !text.trim().is_empty() {
            self.transition_to(AppState::Recording, None, None, &mut actions);
        }
        actions.push(DaemonAction::PublishEvent(DaemonEvent::InterimText {
            run_id,
            text,
        }));
        actions
    }

    /// Refresh the stall watchdog (with a fresh schedule token) and optionally update overlay
    /// progress text while an on-demand local model download runs during `AppState::Transcribing`.
    pub fn on_model_download_progress(
        &mut self,
        run_id: u64,
        detail: Option<String>,
        update_detail: bool,
    ) -> Vec<DaemonAction> {
        let Some(run) = self.active_run.as_ref() else {
            return Vec::new();
        };
        if run.run_id != run_id || self.state != AppState::Transcribing || run.delivering {
            return Vec::new();
        }
        let mut actions = Vec::new();
        self.replace_watchdog(self.timings.transcribing_timeout, &mut actions);
        if update_detail {
            self.transition_to(AppState::Transcribing, detail, None, &mut actions);
        }
        actions
    }

    /// Restart the stall watchdog when batch transcription of a recording of length `audio` begins.
    ///
    /// Grants the recording's own length on top of the configured timeout: the watchdog discards
    /// the recording, so it must not fire while a long one is still being transcribed.
    pub fn on_transcription_started(&mut self, run_id: u64, audio: Duration) -> Vec<DaemonAction> {
        let Some(run) = self.active_run.as_ref() else {
            return Vec::new();
        };
        if run.run_id != run_id || self.state != AppState::Transcribing || run.delivering {
            return Vec::new();
        }
        let mut actions = Vec::new();
        self.replace_watchdog(
            self.timings.transcribing_timeout.saturating_add(audio),
            &mut actions,
        );
        actions
    }

    /// Remember that `run_id` delivers its original transcript because text refinement failed.
    pub fn on_text_refinement_failed(&mut self, run_id: u64) {
        if let Some(run) = self.active_run.as_mut().filter(|run| run.run_id == run_id) {
            run.text_refinement_failed = true;
        }
    }

    /// Transition `Transcribing` -> `Refining` before calling the LLM refinement provider.
    ///
    /// Always refreshes the stall watchdog so slow transcription followed by normal refinement
    /// cannot exhaust the post-stop transcription budget. `watchdog_timeout` extends the window
    /// further when a request may legitimately take longer (long audio recordings).
    pub fn on_refining_started(
        &mut self,
        run_id: u64,
        watchdog_timeout: Option<Duration>,
    ) -> Vec<DaemonAction> {
        let Some(run) = self.active_run.as_ref() else {
            return Vec::new();
        };
        if run.run_id != run_id || self.state != AppState::Transcribing || run.delivering {
            return Vec::new();
        }
        let mut actions = Vec::new();
        let timeout = watchdog_timeout.unwrap_or(self.timings.transcribing_timeout);
        self.replace_watchdog(timeout, &mut actions);
        self.transition_to(AppState::Refining, None, None, &mut actions);
        actions
    }

    /// Transition `Refining` -> `Transcribing` when the configured provider transcribes a
    /// recording because the refine model failed with `failure`.
    pub fn on_refine_fallback_started(
        &mut self,
        run_id: u64,
        failure: RefineFailure,
        watchdog_timeout: Duration,
    ) -> Vec<DaemonAction> {
        let Some(run) = self.active_run.as_mut() else {
            return Vec::new();
        };
        if run.run_id != run_id || self.state != AppState::Refining || run.delivering {
            return Vec::new();
        }
        run.refine_failure = Some(failure);
        let mut actions = Vec::new();
        self.replace_watchdog(watchdog_timeout, &mut actions);
        self.transition_to(AppState::Transcribing, None, None, &mut actions);
        actions
    }

    /// Restart the active run's stall watchdog with at least the configured timeout.
    fn replace_watchdog(&mut self, timeout: Duration, actions: &mut Vec<DaemonAction>) {
        let Some(run) = self.active_run.as_mut() else {
            return;
        };
        let token = self.next_watchdog_token;
        self.next_watchdog_token = self.next_watchdog_token.wrapping_add(1).max(1);
        run.watchdog_token = token;
        actions.push(DaemonAction::ScheduleWatchdog {
            run_id: run.run_id,
            token,
            timeout: timeout.max(self.timings.transcribing_timeout),
        });
    }

    /// Handle a finished transcription (and optional refinement) result for `run_id`.
    pub fn on_transcript_ready(
        &mut self,
        run_id: u64,
        text: String,
        duration_secs: Option<f64>,
    ) -> Vec<DaemonAction> {
        if !self.is_processing() {
            return Vec::new();
        }
        let Some(run) = self.active_run.as_ref() else {
            return Vec::new();
        };
        if run.run_id != run_id || run.delivering {
            return Vec::new();
        }

        let trimmed = text.trim();
        if trimmed.is_empty() {
            if let Some(err) = run.interruption.clone() {
                return self.on_run_failed(run_id, err);
            }
        }

        let mut actions = vec![DaemonAction::CancelWatchdog];
        if trimmed.is_empty() {
            let run = self.active_run.take().expect("checked above");
            self.hold_state.reset();
            if run.is_test() {
                actions.push(DaemonAction::PublishEvent(DaemonEvent::TestTranscript {
                    run_id,
                    text: String::new(),
                    error: None,
                }));
                self.transition_to(AppState::Idle, None, None, &mut actions);
                self.flush_pending_reload_if_idle(&mut actions);
            } else {
                let gen = self.transition_to(AppState::NoSpeech, None, None, &mut actions);
                actions.push(DaemonAction::ScheduleIdleReset {
                    generation: gen,
                    delay: self.timings.no_speech_reset_delay,
                });
                self.flush_pending_reload_if_idle(&mut actions);
            }
            return actions;
        }

        if run.is_test() {
            self.active_run = None;
            self.hold_state.reset();
            let transcript = trimmed.to_owned();
            actions.push(DaemonAction::PublishEvent(DaemonEvent::TestTranscript {
                run_id,
                text: transcript,
                error: None,
            }));
            actions.push(DaemonAction::PlaySound(SoundName::Done));
            let gen = self.transition_to(
                AppState::Done,
                Some(TEST_COMPLETE.to_owned()),
                None,
                &mut actions,
            );
            actions.push(DaemonAction::ScheduleIdleReset {
                generation: gen,
                delay: self.timings.done_display_hold,
            });
            self.flush_pending_reload_if_idle(&mut actions);
            return actions;
        }

        let run = self.active_run.as_mut().expect("checked above");
        run.delivering = true;
        let target_app = run.target_app.clone();
        let interrupted = run.interruption.is_some();
        let transcript = trimmed.to_owned();
        actions.push(DaemonAction::SaveHistory {
            text: transcript.clone(),
            target_app: target_app.clone(),
        });
        actions.push(DaemonAction::DeliverTranscript {
            run_id,
            text: transcript,
            target_app,
            duration_secs,
            interrupted,
        });
        actions
    }

    /// Handle a finished audio-clipboard capture for `run_id` (`path == None` means no speech).
    ///
    /// `AudioFallback::Interrupted` captures end without a user stop, so they are also accepted
    /// while the run is still listening/recording.
    pub fn on_audio_file_ready(
        &mut self,
        run_id: u64,
        path: Option<PathBuf>,
        duration_secs: Option<f64>,
        fallback: Option<AudioFallback>,
    ) -> Vec<DaemonAction> {
        let ended_while_capturing =
            fallback == Some(AudioFallback::Interrupted) && self.is_capturing();
        if !self.is_processing() && !ended_while_capturing {
            return Vec::new();
        }
        let Some(run) = self.active_run.as_ref() else {
            return Vec::new();
        };
        if run.run_id != run_id || run.delivering {
            return Vec::new();
        }

        let mut actions = vec![DaemonAction::CancelWatchdog];
        let Some(audio_path) = path else {
            self.active_run = None;
            self.hold_state.reset();
            let gen = self.transition_to(AppState::NoSpeech, None, None, &mut actions);
            actions.push(DaemonAction::ScheduleIdleReset {
                generation: gen,
                delay: self.timings.no_speech_reset_delay,
            });
            self.flush_pending_reload_if_idle(&mut actions);
            return actions;
        };

        let run = self.active_run.as_mut().expect("checked above");
        run.delivering = true;
        let target_app = run.target_app.clone();
        if ended_while_capturing {
            self.hold_state.reset();
            let detail = Some(SAVING_AUDIO.to_owned());
            self.transition_to(AppState::Transcribing, detail, None, &mut actions);
        }
        actions.push(DaemonAction::DeliverAudioFile {
            run_id,
            path: audio_path,
            target_app,
            duration_secs,
            fallback,
        });
        actions
    }

    /// Complete an audio-clipboard run after copying or auto-pasting the recorded file.
    pub fn on_audio_delivery_finished(
        &mut self,
        run_id: u64,
        outcome: DeliveryOutcome,
        target_app: Option<String>,
        duration_secs: Option<f64>,
        show_rtf: bool,
    ) -> Vec<DaemonAction> {
        let Some(run) = self.active_run.as_ref() else {
            return Vec::new();
        };
        if run.run_id != run_id || !run.delivering {
            return Vec::new();
        }
        self.active_run = None;
        self.hold_state.reset();

        let mut actions = Vec::new();
        if outcome.ok {
            let display_secs = show_rtf.then_some(duration_secs).flatten();
            let status_text = done_status(&outcome.feedback, target_app.as_deref(), display_secs);
            actions.push(DaemonAction::PlaySound(SoundName::Done));
            let gen = self.transition_to(AppState::Done, Some(status_text), None, &mut actions);
            actions.push(DaemonAction::ScheduleIdleReset {
                generation: gen,
                delay: self.timings.done_display_hold,
            });
        } else {
            actions.push(DaemonAction::PlaySound(SoundName::Error));
            let gen =
                self.transition_to(AppState::Error, Some(outcome.feedback), None, &mut actions);
            actions.push(DaemonAction::ScheduleIdleReset {
                generation: gen,
                delay: self.timings.error_reset_delay,
            });
        }
        self.flush_pending_reload_if_idle(&mut actions);
        actions
    }

    /// Complete a normal dictation run after `TranscriptDelivery::deliver` finishes.
    pub fn on_delivery_finished(
        &mut self,
        run_id: u64,
        text: String,
        outcome: DeliveryOutcome,
        target_app: Option<String>,
        duration_secs: Option<f64>,
        show_rtf: bool,
    ) -> Vec<DaemonAction> {
        let Some(run) = self.active_run.as_ref() else {
            return Vec::new();
        };
        if run.run_id != run_id || !run.delivering {
            return Vec::new();
        }
        let refine_failure = run.refine_failure;
        self.active_run = None;
        self.hold_state.reset();

        let mut actions = Vec::new();
        actions.push(DaemonAction::PublishEvent(
            DaemonEvent::TranscriptDelivered {
                run_id,
                text,
                outcome: outcome.clone(),
                target_app: target_app.clone(),
                duration_secs,
            },
        ));

        if outcome.ok {
            let (status_text, delay) = match refine_failure {
                // Stays as long as an error so the reason can be read.
                Some(failure) => (failure.transcribed_status(), self.timings.error_reset_delay),
                None => {
                    let secs = show_rtf.then_some(duration_secs).flatten();
                    (
                        done_status(&outcome.feedback, target_app.as_deref(), secs),
                        self.timings.done_display_hold,
                    )
                }
            };
            actions.push(DaemonAction::PlaySound(SoundName::Done));
            let gen = self.transition_to(AppState::Done, Some(status_text), None, &mut actions);
            actions.push(DaemonAction::ScheduleIdleReset {
                generation: gen,
                delay,
            });
        } else {
            // Preserve the exact failure feedback string (without RTF duration suffix) so
            // `overlay_feedback::describe_overlay_content` and `delivery_hint` match it verbatim.
            actions.push(DaemonAction::PlaySound(SoundName::Error));
            let gen =
                self.transition_to(AppState::Error, Some(outcome.feedback), None, &mut actions);
            actions.push(DaemonAction::ScheduleIdleReset {
                generation: gen,
                delay: self.timings.error_reset_delay,
            });
        }
        self.flush_pending_reload_if_idle(&mut actions);
        actions
    }

    /// Handle any runtime/provider/capture error for `run_id`.
    ///
    /// After an interrupted recording, the microphone error is reported instead of `err`.
    pub fn on_run_failed(&mut self, run_id: u64, err: DaemonStatusError) -> Vec<DaemonAction> {
        let Some(run) = self.active_run.as_ref() else {
            return Vec::new();
        };
        if run.run_id != run_id {
            return Vec::new();
        }
        let mut run = self.active_run.take().expect("checked above");
        self.hold_state.reset();
        let err = match run.interruption.take() {
            Some(microphone_err) => {
                tracing::warn!(error = %err, "interrupted recording could not be transcribed");
                microphone_err
            }
            None => err,
        };

        let mut actions = vec![
            DaemonAction::CancelCapture { run_id },
            DaemonAction::CancelWatchdog,
        ];
        if run.is_test() {
            actions.push(DaemonAction::PublishEvent(DaemonEvent::TestTranscript {
                run_id,
                text: String::new(),
                error: Some(err.to_string()),
            }));
        }

        let label = build_daemon_status_label(AppState::Error, &err, true, 80);
        actions.push(DaemonAction::PlaySound(SoundName::Error));
        let gen = self.transition_to(AppState::Error, Some(label), Some(err), &mut actions);
        actions.push(DaemonAction::ScheduleIdleReset {
            generation: gen,
            delay: self.timings.error_reset_delay,
        });
        self.flush_pending_reload_if_idle(&mut actions);
        actions
    }

    /// Handle a transcribing/refining watchdog timeout if `run_id` and schedule `token` still match.
    pub fn on_watchdog_timeout(&mut self, run_id: u64, token: u64) -> Vec<DaemonAction> {
        let Some(run) = self.active_run.as_ref() else {
            return Vec::new();
        };
        if run.run_id != run_id
            || run.watchdog_token != token
            || !self.is_processing()
            || run.delivering
        {
            return Vec::new();
        }
        let err = DaemonStatusError::new(
            DaemonErrorCode::Timeout,
            Some("Transcription timed out".to_owned()),
        );
        self.on_run_failed(run_id, err)
    }

    /// Return to `Idle` when a scheduled feedback timer fires and no newer state change occurred.
    pub fn on_reset_timer(&mut self, generation: u64) -> Vec<DaemonAction> {
        if self.state_generation != generation
            || !self.is_idle_like()
            || self.state == AppState::Idle
        {
            return Vec::new();
        }
        let mut actions = Vec::new();
        self.transition_to(AppState::Idle, None, None, &mut actions);
        self.flush_pending_reload_if_idle(&mut actions);
        actions
    }

    /// Request a configuration reload; applied immediately when idle/loading or deferred until idle.
    pub fn on_config_reload_requested(&mut self) -> Vec<DaemonAction> {
        if self.can_reload_config() {
            self.pending_config_reload = false;
            vec![DaemonAction::ApplyPendingConfigReload]
        } else {
            self.pending_config_reload = true;
            Vec::new()
        }
    }

    fn on_toggle(&mut self, target_app: Option<String>, secondary: bool) -> Vec<DaemonAction> {
        if self.is_capturing() {
            return self.stop_active_capture();
        }
        let is_test = self.test_hotkey_mode;
        let recording_mode = self.resolved_recording_mode(is_test, secondary);
        if !self.can_start_run(recording_mode, is_test) {
            return self.busy_actions();
        }
        let kind = if is_test {
            RunKind::Test
        } else {
            RunKind::Normal
        };
        self.start_run(kind, target_app, false, secondary)
    }

    fn start_run(
        &mut self,
        kind: RunKind,
        target_app: Option<String>,
        started_by_hold: bool,
        started_by_secondary: bool,
    ) -> Vec<DaemonAction> {
        let run_id = self.next_run_id;
        self.next_run_id = self.next_run_id.saturating_add(1);
        let is_test = matches!(kind, RunKind::Test);
        let recording_mode = self.resolved_recording_mode(is_test, started_by_secondary);

        if started_by_hold {
            self.hold_state.mark_started();
        } else {
            self.hold_state.reset();
        }

        self.active_run = Some(ActiveRun {
            run_id,
            kind,
            recording_mode,
            target_app,
            capture_ready: false,
            delivering: false,
            started_by_hold,
            started_by_secondary,
            watchdog_token: 0,
            refine_failure: None,
            text_refinement_failed: false,
            interruption: None,
        });

        let mut actions = Vec::new();
        self.transition_to(AppState::Listening, None, None, &mut actions);
        actions.push(DaemonAction::StartCapture {
            run_id,
            is_test,
            recording_mode,
        });
        actions
    }

    fn stop_active_capture(&mut self) -> Vec<DaemonAction> {
        let Some(run) = self.active_run.as_ref() else {
            return Vec::new();
        };
        if !run.capture_ready {
            // Stop arrived before the microphone stream opened (0 ms captured). Cancel cleanly
            // instead of entering `Transcribing` where no audio stream exists to deliver a result.
            let run = self.active_run.take().expect("checked above");
            self.hold_state.reset();
            let mut actions = vec![DaemonAction::CancelCapture { run_id: run.run_id }];
            if run.is_test() {
                actions.push(DaemonAction::PublishEvent(DaemonEvent::TestTranscript {
                    run_id: run.run_id,
                    text: String::new(),
                    error: None,
                }));
                self.transition_to(AppState::Idle, None, None, &mut actions);
                self.flush_pending_reload_if_idle(&mut actions);
            } else {
                let gen = self.transition_to(AppState::NoSpeech, None, None, &mut actions);
                actions.push(DaemonAction::ScheduleIdleReset {
                    generation: gen,
                    delay: self.timings.no_speech_reset_delay,
                });
                self.flush_pending_reload_if_idle(&mut actions);
            }
            return actions;
        }

        let run_id = run.run_id;
        let is_test = run.is_test();
        let is_audio_clipboard = run.recording_mode.is_audio_clipboard();
        self.hold_state.reset();

        let mut actions = Vec::new();
        actions.push(DaemonAction::PlaySound(SoundName::Stop));
        let detail = (is_audio_clipboard && !is_test).then(|| SAVING_AUDIO.to_owned());
        self.transition_to(AppState::Transcribing, detail, None, &mut actions);
        actions.push(DaemonAction::StopCapture { run_id });
        self.replace_watchdog(self.timings.transcribing_timeout, &mut actions);
        actions
    }

    fn busy_actions(&self) -> Vec<DaemonAction> {
        // Non-destructive feedback: keep current transcribing/refining state untouched.
        vec![DaemonAction::PlaySound(SoundName::Error)]
    }

    fn transition_to(
        &mut self,
        next: AppState,
        detail: Option<String>,
        error: Option<DaemonStatusError>,
        actions: &mut Vec<DaemonAction>,
    ) -> u64 {
        self.state = next;
        self.state_generation = self.state_generation.saturating_add(1);
        let generation = self.state_generation;
        actions.push(DaemonAction::PublishEvent(DaemonEvent::StateChanged {
            state: next,
            detail,
            error,
            generation,
        }));
        generation
    }

    fn flush_pending_reload_if_idle(&mut self, actions: &mut Vec<DaemonAction>) {
        if self.pending_config_reload && self.active_run.is_none() && self.is_idle_like() {
            self.pending_config_reload = false;
            actions.push(DaemonAction::ApplyPendingConfigReload);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pulsescribe_core::transcript_delivery::{PASTED, PASTE_FAILED_MACOS};
    use pulsescribe_platform::HotkeySource;

    #[test]
    fn toggle_happy_path_delivers_saves_history_and_resets_to_idle() {
        let mut sm = DaemonStateMachine::default();
        assert_eq!(sm.state(), AppState::Idle);

        let start = sm.on_hotkey(HotkeyEvent::Toggle, Some("Mail".into()));
        let run_id = sm.active_run().unwrap().run_id;
        assert_eq!(sm.state(), AppState::Listening);
        assert!(start.contains(&DaemonAction::StartCapture {
            run_id,
            is_test: false,
            recording_mode: RecordingMode::Transcribe,
        }));

        let ready = sm.on_capture_started(run_id);
        assert!(ready.contains(&DaemonAction::PlaySound(SoundName::Ready)));

        let speech = sm.on_speech_detected(run_id);
        assert_eq!(sm.state(), AppState::Recording);
        assert_eq!(speech.len(), 1);

        let stop = sm.on_hotkey(HotkeyEvent::Toggle, None);
        assert_eq!(sm.state(), AppState::Transcribing);
        assert!(stop.contains(&DaemonAction::StopCapture { run_id }));
        assert!(stop.iter().any(
            |a| matches!(a, DaemonAction::ScheduleWatchdog { run_id: r, .. } if *r == run_id)
        ));

        // Toggle while transcribing does not clobber active run.
        let busy = sm.on_hotkey(HotkeyEvent::Toggle, None);
        assert_eq!(sm.state(), AppState::Transcribing);
        assert_eq!(busy, vec![DaemonAction::PlaySound(SoundName::Error)]);

        let _ = sm.on_refining_started(run_id, None);
        assert_eq!(sm.state(), AppState::Refining);

        let transcript = sm.on_transcript_ready(run_id, "  Hallo Welt  ".into(), Some(0.8));
        assert!(transcript.contains(&DaemonAction::CancelWatchdog));
        assert!(transcript.contains(&DaemonAction::SaveHistory {
            text: "Hallo Welt".into(),
            target_app: Some("Mail".into()),
        }));
        assert!(transcript.contains(&DaemonAction::DeliverTranscript {
            run_id,
            text: "Hallo Welt".into(),
            target_app: Some("Mail".into()),
            duration_secs: Some(0.8),
            interrupted: false,
        }));

        let delivered = sm.on_delivery_finished(
            run_id,
            "Hallo Welt".into(),
            DeliveryOutcome {
                ok: true,
                feedback: PASTED.into(),
            },
            Some("Mail".into()),
            Some(0.8),
            true,
        );
        assert_eq!(sm.state(), AppState::Done);
        assert!(sm.active_run().is_none());
        let done_gen = sm.state_generation;
        assert!(delivered.iter().any(|a| matches!(
            a,
            DaemonAction::PublishEvent(DaemonEvent::StateChanged {
                state: AppState::Done,
                detail: Some(d),
                ..
            }) if d == "Transcript pasted into Mail · 0.8 s"
        )));

        // Stale reset generation is ignored; matching generation returns to Idle.
        assert!(sm.on_reset_timer(done_gen - 1).is_empty());
        assert_eq!(sm.state(), AppState::Done);
        let _ = sm.on_reset_timer(done_gen);
        assert_eq!(sm.state(), AppState::Idle);
    }

    #[test]
    fn audio_refinement_replaces_the_watchdog_with_a_longer_one() {
        let mut sm = DaemonStateMachine::new(DaemonTimings::default());
        sm.set_recording_mode(RecordingMode::AudioClipboard);
        let _ = sm.on_hotkey(HotkeyEvent::Toggle, None);
        let run_id = sm.active_run().unwrap().run_id;
        let _ = sm.on_capture_started(run_id);
        let _ = sm.on_hotkey(HotkeyEvent::Toggle, None);
        let old_token = sm.active_run().unwrap().watchdog_token;

        let timeout = Duration::from_secs(200);
        let actions = sm.on_refining_started(run_id, Some(timeout));
        let token = sm.active_run().unwrap().watchdog_token;
        assert!(actions.contains(&DaemonAction::ScheduleWatchdog {
            run_id,
            token,
            timeout,
        }));

        assert!(sm.on_watchdog_timeout(run_id, old_token).is_empty());
        assert_eq!(sm.state(), AppState::Refining);
        let _ = sm.on_watchdog_timeout(run_id, token);
        assert_eq!(sm.state(), AppState::Error);
    }

    #[test]
    fn text_refinement_without_explicit_timeout_refreshes_watchdog_token() {
        let mut sm = DaemonStateMachine::new(DaemonTimings::default());
        let _ = sm.on_hotkey(HotkeyEvent::Toggle, None);
        let run_id = sm.active_run().unwrap().run_id;
        let _ = sm.on_capture_started(run_id);
        let _ = sm.on_hotkey(HotkeyEvent::Toggle, None);
        let old_token = sm.active_run().unwrap().watchdog_token;

        let actions = sm.on_refining_started(run_id, None);
        let new_token = sm.active_run().unwrap().watchdog_token;
        assert_eq!(sm.state(), AppState::Refining);
        assert_ne!(new_token, old_token);
        assert!(actions.contains(&DaemonAction::ScheduleWatchdog {
            run_id,
            token: new_token,
            timeout: sm.timings.transcribing_timeout,
        }));

        // Old transcription watchdog token is ignored; the refreshed token fires as expected.
        assert!(sm.on_watchdog_timeout(run_id, old_token).is_empty());
        assert_eq!(sm.state(), AppState::Refining);
        let _ = sm.on_watchdog_timeout(run_id, new_token);
        assert_eq!(sm.state(), AppState::Error);
    }

    #[test]
    fn transcription_start_extends_the_watchdog_by_the_recording_length() {
        let mut sm = DaemonStateMachine::new(DaemonTimings::default());
        let _ = sm.on_start_recording(None);
        let run_id = sm.active_run().unwrap().run_id;
        let _ = sm.on_capture_started(run_id);
        let audio = Duration::from_secs(600);
        assert!(sm.on_transcription_started(run_id, audio).is_empty());

        let _ = sm.on_stop_recording();
        let old_token = sm.active_run().unwrap().watchdog_token;
        assert!(sm.on_transcription_started(run_id + 1, audio).is_empty());
        let actions = sm.on_transcription_started(run_id, audio);
        let token = sm.active_run().unwrap().watchdog_token;
        assert_eq!(
            actions,
            vec![DaemonAction::ScheduleWatchdog {
                run_id,
                token,
                timeout: sm.timings.transcribing_timeout + audio,
            }]
        );
        assert!(sm.on_watchdog_timeout(run_id, old_token).is_empty());
        assert_eq!(sm.state(), AppState::Transcribing);
    }

    #[test]
    fn capture_limit_reached_transitions_to_transcribing_and_delivers_transcript() {
        let mut sm = DaemonStateMachine::default();
        let _ = sm.on_start_recording(Some("Mail".into()));
        let run_id = sm.active_run().unwrap().run_id;
        let _ = sm.on_capture_started(run_id);
        let _ = sm.on_speech_detected(run_id);
        assert_eq!(sm.state(), AppState::Recording);

        // Wrong run_id is ignored.
        assert!(sm.on_capture_limit_reached(run_id + 1).is_empty());
        assert_eq!(sm.state(), AppState::Recording);

        let limit_actions = sm.on_capture_limit_reached(run_id);
        assert_eq!(sm.state(), AppState::Transcribing);
        assert!(limit_actions.contains(&DaemonAction::PlaySound(SoundName::Stop)));
        assert!(limit_actions.iter().any(|a| matches!(
            a,
            DaemonAction::ScheduleWatchdog { run_id: r, .. } if *r == run_id
        )));
        assert!(limit_actions.iter().any(|a| matches!(
            a,
            DaemonAction::PublishEvent(DaemonEvent::StateChanged {
                state: AppState::Transcribing,
                detail: Some(d),
                ..
            }) if d.contains("10 min")
        )));

        // Duplicate CaptureLimitReached while already Transcribing is ignored.
        assert!(sm.on_capture_limit_reached(run_id).is_empty());

        // Subsequent TranscriptReady succeeds instead of being dropped.
        let ready = sm.on_transcript_ready(run_id, "Zehn Minuten Diktat".into(), Some(1.5));
        assert!(ready.contains(&DaemonAction::DeliverTranscript {
            run_id,
            text: "Zehn Minuten Diktat".into(),
            target_app: Some("Mail".into()),
            duration_secs: Some(1.5),
            interrupted: false,
        }));
    }

    #[test]
    fn interrupted_recording_keeps_the_microphone_error_until_text_is_delivered() {
        let microphone_err =
            || DaemonStatusError::new(DaemonErrorCode::MicrophoneUnavailable, Some("gone".into()));
        let start = |stop_first: bool| {
            let mut sm = DaemonStateMachine::default();
            let _ = sm.on_start_recording(None);
            let run_id = sm.active_run().unwrap().run_id;
            let _ = sm.on_capture_started(run_id);
            let _ = sm.on_speech_detected(run_id);
            if stop_first {
                let _ = sm.on_stop_recording();
            }
            assert!(sm
                .on_capture_interrupted(run_id + 1, microphone_err())
                .is_empty());
            let _ = sm.on_capture_interrupted(run_id, microphone_err());
            assert_eq!(sm.state(), AppState::Transcribing);
            (sm, run_id)
        };

        // The microphone may also fail just after the user stopped.
        for stop_first in [false, true] {
            let (mut sm, run_id) = start(stop_first);
            let ready = sm.on_transcript_ready(run_id, "Hallo".into(), None);
            assert!(ready.iter().any(|a| matches!(
                a,
                DaemonAction::DeliverTranscript {
                    interrupted: true,
                    ..
                }
            )));
        }

        // A hanging transcription reports the microphone error, not a timeout.
        let (mut sm, run_id) = start(false);
        let token = sm.active_run().unwrap().watchdog_token;
        let failed = sm.on_watchdog_timeout(run_id, token);
        assert!(failed.iter().any(|a| matches!(
            a,
            DaemonAction::PublishEvent(DaemonEvent::StateChanged {
                state: AppState::Error,
                error: Some(err),
                ..
            }) if *err == microphone_err()
        )));
    }

    #[test]
    fn refine_fallback_restarts_the_watchdog_and_reports_the_reason_when_done() {
        let mut sm = DaemonStateMachine::new(DaemonTimings::default());
        sm.set_recording_mode(RecordingMode::AudioClipboard);
        let _ = sm.on_hotkey(HotkeyEvent::Toggle, None);
        let run_id = sm.active_run().unwrap().run_id;
        let _ = sm.on_capture_started(run_id);
        let _ = sm.on_hotkey(HotkeyEvent::Toggle, None);
        let _ = sm.on_refining_started(run_id, Some(Duration::from_secs(200)));
        let refine_token = sm.active_run().unwrap().watchdog_token;

        let _ = sm.on_refine_fallback_started(
            run_id,
            RefineFailure::Unreachable,
            Duration::from_secs(200),
        );
        assert_eq!(sm.state(), AppState::Transcribing);
        assert!(sm.on_watchdog_timeout(run_id, refine_token).is_empty());

        let _ = sm.on_transcript_ready(run_id, "Hallo".to_owned(), None);
        let outcome = DeliveryOutcome {
            ok: true,
            feedback: "Transcript pasted".to_owned(),
        };
        let actions =
            sm.on_delivery_finished(run_id, "Hallo".to_owned(), outcome, None, Some(1.0), true);
        assert_eq!(sm.state(), AppState::Done);
        assert!(actions.iter().any(|a| matches!(
            a,
            DaemonAction::PublishEvent(DaemonEvent::StateChanged { detail: Some(d), .. })
                if *d == RefineFailure::Unreachable.transcribed_status()
        )));
    }

    #[test]
    fn hold_handles_multi_source_and_early_release_before_capture_started() {
        let mut sm = DaemonStateMachine::default();

        // Press from Carbon and EventTap: releasing only one keeps recording alive.
        let _ = sm.on_hotkey(
            HotkeyEvent::HoldDown {
                source: HotkeySource::Carbon,
            },
            None,
        );
        let run_id = sm.active_run().unwrap().run_id;
        let _ = sm.on_capture_started(run_id);
        let _ = sm.on_hotkey(
            HotkeyEvent::HoldDown {
                source: HotkeySource::EventTap,
            },
            None,
        );
        assert!(sm
            .on_hotkey(
                HotkeyEvent::HoldUp {
                    source: HotkeySource::Carbon
                },
                None
            )
            .is_empty());
        assert_eq!(sm.state(), AppState::Listening);

        let stop = sm.on_hotkey(
            HotkeyEvent::HoldUp {
                source: HotkeySource::EventTap,
            },
            None,
        );
        assert_eq!(sm.state(), AppState::Transcribing);
        assert!(stop.contains(&DaemonAction::StopCapture { run_id }));

        // Finish first run cleanly.
        let _ = sm.on_transcript_ready(run_id, String::new(), None);
        assert_eq!(sm.state(), AppState::NoSpeech);

        // Press & release BEFORE on_capture_started arrives (early-release race):
        // must cancel cleanly to NoSpeech instead of getting stuck in Transcribing.
        let _ = sm.on_hotkey(
            HotkeyEvent::HoldDown {
                source: HotkeySource::WindowsHook,
            },
            None,
        );
        let run2 = sm.active_run().unwrap().run_id;
        let stop_early = sm.on_hotkey(
            HotkeyEvent::HoldUp {
                source: HotkeySource::WindowsHook,
            },
            None,
        );
        assert_eq!(sm.state(), AppState::NoSpeech);
        assert!(sm.active_run().is_none());
        assert!(stop_early.contains(&DaemonAction::CancelCapture { run_id: run2 }));

        // Late on_capture_started for already-cancelled run tears down stream without touching state.
        assert_eq!(
            sm.on_capture_started(run2),
            vec![DaemonAction::CancelCapture { run_id: run2 }]
        );
        assert_eq!(sm.state(), AppState::NoSpeech);
    }

    #[test]
    fn test_run_bypasses_paste_and_history_and_emits_test_transcript() {
        let mut sm = DaemonStateMachine::default();

        let start = sm.on_start_test();
        let run_id = sm.active_run().unwrap().run_id;
        assert!(start.contains(&DaemonAction::StartCapture {
            run_id,
            is_test: true,
            recording_mode: RecordingMode::Transcribe,
        }));

        // Concurrent on_start_test while active is ignored without interrupting current run.
        assert!(sm.on_start_test().is_empty());

        let ready = sm.on_capture_started(run_id);
        assert!(ready.contains(&DaemonAction::PlaySound(SoundName::Ready)));

        let _ = sm.on_stop_recording();
        assert_eq!(sm.state(), AppState::Transcribing);

        let done = sm.on_transcript_ready(run_id, "Test eins zwei".into(), Some(0.4));
        assert!(!done
            .iter()
            .any(|a| matches!(a, DaemonAction::DeliverTranscript { .. })));
        assert!(!done
            .iter()
            .any(|a| matches!(a, DaemonAction::SaveHistory { .. })));
        assert!(
            done.contains(&DaemonAction::PublishEvent(DaemonEvent::TestTranscript {
                run_id,
                text: "Test eins zwei".into(),
                error: None,
            }))
        );
        assert_eq!(sm.state(), AppState::Done);
    }

    #[test]
    fn test_run_without_speech_reports_an_empty_transcript() {
        let mut sm = DaemonStateMachine::default();
        let empty = |run_id| {
            DaemonAction::PublishEvent(DaemonEvent::TestTranscript {
                run_id,
                text: String::new(),
                error: None,
            })
        };

        let _ = sm.on_start_test();
        let run_id = sm.active_run().unwrap().run_id;
        let _ = sm.on_capture_started(run_id);
        let _ = sm.on_stop_recording();
        let silent = sm.on_transcript_ready(run_id, "  ".into(), None);
        assert!(silent.contains(&empty(run_id)));
        assert_eq!(sm.state(), AppState::Idle);

        // Stopped before the microphone was open.
        let _ = sm.on_start_test();
        let run_id = sm.active_run().unwrap().run_id;
        let stopped = sm.on_stop_recording();
        assert!(stopped.contains(&empty(run_id)));
        assert_eq!(sm.state(), AppState::Idle);
    }

    #[test]
    fn stale_watchdog_and_deferred_config_reload_are_safe() {
        let mut sm = DaemonStateMachine::default();
        let _ = sm.on_start_recording(None);
        let run1 = sm.active_run().unwrap().run_id;
        let _ = sm.on_capture_started(run1);

        // Config reload during recording is deferred until Idle.
        assert!(sm.on_config_reload_requested().is_empty());

        let stop_actions = sm.on_stop_recording();
        assert_eq!(sm.state(), AppState::Transcribing);
        let initial_token = stop_actions
            .iter()
            .find_map(|a| match a {
                DaemonAction::ScheduleWatchdog { token, .. } => Some(*token),
                _ => None,
            })
            .unwrap();

        // Refreshing the watchdog supersedes `initial_token`; stale timeouts are ignored.
        let refresh_actions = sm.on_model_download_progress(
            run1,
            Some("Downloading canary-1b-v2 (50%)".into()),
            true,
        );
        let refreshed_token = refresh_actions
            .iter()
            .find_map(|a| match a {
                DaemonAction::ScheduleWatchdog { token, .. } => Some(*token),
                _ => None,
            })
            .unwrap();
        assert_ne!(initial_token, refreshed_token);
        assert!(sm.on_watchdog_timeout(run1, initial_token).is_empty());
        assert_eq!(sm.state(), AppState::Transcribing);

        // Current watchdog token fires for run1 -> transitions to Error, cancels capture, and
        // flushes the deferred config reload immediately so back-to-back runs pick it up.
        let timed_out = sm.on_watchdog_timeout(run1, refreshed_token);
        assert_eq!(sm.state(), AppState::Error);
        assert!(timed_out.contains(&DaemonAction::CancelCapture { run_id: run1 }));
        assert!(timed_out.contains(&DaemonAction::ApplyPendingConfigReload));
        assert!(sm.active_run().is_none());

        // Start a new run while Error is displayed; stale watchdog from run1 is ignored.
        let _ = sm.on_start_recording(None);
        let run2 = sm.active_run().unwrap().run_id;
        assert!(sm.on_watchdog_timeout(run1, refreshed_token).is_empty());
        assert_eq!(sm.state(), AppState::Listening);

        // Request another reload during run2 and cancel -> immediately resets to Idle AND flushes!
        assert!(sm.on_config_reload_requested().is_empty());
        let cancelled = sm.on_cancel();
        assert_eq!(sm.state(), AppState::Idle);
        assert!(cancelled.contains(&DaemonAction::CancelCapture { run_id: run2 }));
        assert!(cancelled.contains(&DaemonAction::ApplyPendingConfigReload));
    }

    #[test]
    fn deferred_config_reload_flushes_immediately_upon_done_no_speech_and_error() {
        let mut sm = DaemonStateMachine::default();

        // 1. Normal delivery -> Done flushes immediately before Idle reset timer fires.
        let _ = sm.on_start_recording(None);
        let r1 = sm.active_run().unwrap().run_id;
        let _ = sm.on_capture_started(r1);
        assert!(sm.on_config_reload_requested().is_empty());
        let _ = sm.on_stop_recording();
        let _ = sm.on_transcript_ready(r1, "Hallo".into(), Some(0.5));
        let done = sm.on_delivery_finished(
            r1,
            "Hallo".into(),
            DeliveryOutcome {
                ok: true,
                feedback: PASTED.into(),
            },
            None,
            Some(0.5),
            false,
        );
        assert_eq!(sm.state(), AppState::Done);
        assert!(done.contains(&DaemonAction::ApplyPendingConfigReload));

        // 2. Empty transcript -> NoSpeech flushes immediately.
        let _ = sm.on_start_recording(None);
        let r2 = sm.active_run().unwrap().run_id;
        let _ = sm.on_capture_started(r2);
        assert!(sm.on_config_reload_requested().is_empty());
        let _ = sm.on_stop_recording();
        let no_speech = sm.on_transcript_ready(r2, "   ".into(), None);
        assert_eq!(sm.state(), AppState::NoSpeech);
        assert!(no_speech.contains(&DaemonAction::ApplyPendingConfigReload));

        // 3. Test transcript -> Done flushes immediately.
        let _ = sm.on_start_test();
        let r3 = sm.active_run().unwrap().run_id;
        let _ = sm.on_capture_started(r3);
        assert!(sm.on_config_reload_requested().is_empty());
        let _ = sm.on_stop_recording();
        let test_done = sm.on_transcript_ready(r3, "Test".into(), None);
        assert_eq!(sm.state(), AppState::Done);
        assert!(test_done.contains(&DaemonAction::ApplyPendingConfigReload));

        // 4. AudioClipboard NoSpeech flushes immediately.
        sm.set_recording_mode(RecordingMode::AudioClipboard);
        let _ = sm.on_start_recording(None);
        let r4 = sm.active_run().unwrap().run_id;
        let _ = sm.on_capture_started(r4);
        assert!(sm.on_config_reload_requested().is_empty());
        let _ = sm.on_stop_recording();
        let audio_empty = sm.on_audio_file_ready(r4, None, None, None);
        assert_eq!(sm.state(), AppState::NoSpeech);
        assert!(audio_empty.contains(&DaemonAction::ApplyPendingConfigReload));

        // 5. AudioClipboard delivery finished -> Done/Error flushes immediately.
        let _ = sm.on_start_recording(None);
        let r5 = sm.active_run().unwrap().run_id;
        let _ = sm.on_capture_started(r5);
        assert!(sm.on_config_reload_requested().is_empty());
        let _ = sm.on_stop_recording();
        let _ = sm.on_audio_file_ready(r5, Some(PathBuf::from("/tmp/clip.wav")), Some(1.0), None);
        let audio_done = sm.on_audio_delivery_finished(
            r5,
            DeliveryOutcome {
                ok: true,
                feedback: "Audio copied".into(),
            },
            None,
            Some(1.0),
            false,
        );
        assert_eq!(sm.state(), AppState::Done);
        assert!(audio_done.contains(&DaemonAction::ApplyPendingConfigReload));

        // 6. Run failed -> Error flushes immediately.
        let _ = sm.on_start_recording(None);
        let r6 = sm.active_run().unwrap().run_id;
        assert!(sm.on_config_reload_requested().is_empty());
        let failed = sm.on_run_failed(
            r6,
            DaemonStatusError::new(DaemonErrorCode::Connection, Some("offline".into())),
        );
        assert_eq!(sm.state(), AppState::Error);
        assert!(failed.contains(&DaemonAction::ApplyPendingConfigReload));
    }

    #[test]
    fn paste_fallback_failure_uses_error_hold_duration_and_preserves_exact_feedback_with_rtf() {
        let mut sm = DaemonStateMachine::default();
        let _ = sm.on_start_recording(Some("Mail".into()));
        let run_id = sm.active_run().unwrap().run_id;
        let _ = sm.on_capture_started(run_id);
        let _ = sm.on_stop_recording();
        let _ = sm.on_transcript_ready(run_id, "Text".into(), Some(0.8));

        // Even with `show_rtf = true`, delivery failure must preserve exact `PASTE_FAILED_MACOS`
        // without appending ` · 0.8 s` so overlay badge & recovery hints match verbatim.
        let actions = sm.on_delivery_finished(
            run_id,
            "Text".into(),
            DeliveryOutcome {
                ok: false,
                feedback: PASTE_FAILED_MACOS.into(),
            },
            Some("Mail".into()),
            Some(0.8),
            true,
        );
        assert_eq!(sm.state(), AppState::Error);
        assert!(actions.contains(&DaemonAction::PlaySound(SoundName::Error)));
        assert!(actions.iter().any(|a| matches!(
            a,
            DaemonAction::PublishEvent(DaemonEvent::StateChanged {
                state: AppState::Error,
                detail: Some(detail),
                ..
            }) if detail == PASTE_FAILED_MACOS
        )));
        assert!(actions.iter().any(|a| matches!(
            a,
            DaemonAction::ScheduleIdleReset { delay, .. } if *delay == sm.timings.error_reset_delay
        )));
    }

    #[test]
    fn delivering_guards_against_duplicate_transcript_interim_and_late_watchdog_and_empty_test_resets_idle(
    ) {
        let mut sm = DaemonStateMachine::default();

        // Loading lifecycle transitions cleanly, accepts progress updates + config reloads, and
        // blocks recording until finished.
        let _ = sm.on_loading_started(Some("Starting up...".into()));
        assert_eq!(sm.state(), AppState::Loading);
        let progress = sm.on_loading_started(Some("Downloading canary-1b-v2 (50%)".into()));
        assert!(progress.iter().any(|a| matches!(
            a,
            DaemonAction::PublishEvent(DaemonEvent::StateChanged {
                state: AppState::Loading,
                detail: Some(d),
                ..
            }) if d == "Downloading canary-1b-v2 (50%)"
        )));
        assert_eq!(
            sm.on_config_reload_requested(),
            vec![DaemonAction::ApplyPendingConfigReload]
        );
        assert_eq!(
            sm.on_start_recording(None),
            vec![DaemonAction::PlaySound(SoundName::Error)]
        );
        let _ = sm.on_loading_finished();
        assert_eq!(sm.state(), AppState::Idle);

        let _ = sm.on_start_recording(Some("Notes".into()));
        let run_id = sm.active_run().unwrap().run_id;
        let _ = sm.on_capture_started(run_id);

        // Premature transcript while still capturing is ignored.
        assert!(sm
            .on_transcript_ready(run_id, "Too early".into(), None)
            .is_empty());

        let _ = sm.on_stop_recording();
        let first = sm.on_transcript_ready(run_id, "Delivered once".into(), None);
        assert!(first
            .iter()
            .any(|a| matches!(a, DaemonAction::DeliverTranscript { .. })));

        // Duplicate transcript, late interim text, and late watchdog during delivery are ignored.
        assert!(sm
            .on_transcript_ready(run_id, "Duplicate".into(), None)
            .is_empty());
        assert!(sm.on_interim_text(run_id, "Late interim".into()).is_empty());
        assert!(sm.on_watchdog_timeout(run_id, 1).is_empty());

        // Complete normal run, then verify an empty test transcript returns directly to Idle
        // and flushes any deferred config reload without flashing NoSpeech.
        let _ = sm.on_delivery_finished(
            run_id,
            "Delivered once".into(),
            DeliveryOutcome {
                ok: true,
                feedback: PASTED.into(),
            },
            Some("Notes".into()),
            None,
            false,
        );
        let _ = sm.on_reset_timer(sm.state_generation);
        assert_eq!(sm.state(), AppState::Idle);

        let _ = sm.on_start_test();
        let test_run_id = sm.active_run().unwrap().run_id;
        let _ = sm.on_capture_started(test_run_id);
        assert!(sm.on_config_reload_requested().is_empty());
        let _ = sm.on_stop_recording();
        let empty_done = sm.on_transcript_ready(test_run_id, "   ".into(), None);
        assert_eq!(sm.state(), AppState::Idle);
        assert!(empty_done.contains(&DaemonAction::ApplyPendingConfigReload));
        assert!(!empty_done
            .iter()
            .any(|a| matches!(a, DaemonAction::ScheduleIdleReset { .. })));

        // Mid-recording provider error tears down live capture via CancelCapture.
        let _ = sm.on_start_recording(None);
        let live_id = sm.active_run().unwrap().run_id;
        let _ = sm.on_capture_started(live_id);
        let _ = sm.on_speech_detected(live_id);
        let failed = sm.on_run_failed(
            live_id,
            DaemonStatusError::new(DaemonErrorCode::Connection, Some("ws dropped".into())),
        );
        assert_eq!(sm.state(), AppState::Error);
        assert!(sm.active_run().is_none());
        assert!(failed.contains(&DaemonAction::CancelCapture { run_id: live_id }));
    }

    #[test]
    fn secondary_hotkeys_use_alternate_recording_mode_and_isolate_hold_sources() {
        let mut sm = DaemonStateMachine::default();
        sm.set_recording_mode(RecordingMode::Transcribe);

        // SecondaryToggle with primary=Transcribe runs AudioClipboard and shows SAVING_AUDIO.
        let start = sm.on_hotkey(HotkeyEvent::SecondaryToggle, Some("Safari".into()));
        let run_id = sm.active_run().unwrap().run_id;
        assert!(start.contains(&DaemonAction::StartCapture {
            run_id,
            is_test: false,
            recording_mode: RecordingMode::AudioClipboard,
        }));
        let _ = sm.on_capture_started(run_id);
        let stop = sm.on_hotkey(HotkeyEvent::SecondaryToggle, None);
        assert!(stop.iter().any(|a| matches!(
            a,
            DaemonAction::PublishEvent(DaemonEvent::StateChanged {
                state: AppState::Transcribing,
                detail: Some(d),
                ..
            }) if d == SAVING_AUDIO
        )));
        let _ = sm.on_cancel();

        // Primary=AudioClipboard -> SecondaryHold uses Transcribe (no SAVING_AUDIO detail).
        sm.set_recording_mode(RecordingMode::AudioClipboard);
        let sec_start = sm.on_hotkey(
            HotkeyEvent::SecondaryHoldDown {
                source: HotkeySource::EventTap,
            },
            None,
        );
        let sec_id = sm.active_run().unwrap().run_id;
        assert!(sec_start.contains(&DaemonAction::StartCapture {
            run_id: sec_id,
            is_test: false,
            recording_mode: RecordingMode::Transcribe,
        }));
        let _ = sm.on_capture_started(sec_id);

        // Pressing & releasing the primary hold while secondary hold is active must not stop it.
        assert!(sm
            .on_hotkey(
                HotkeyEvent::HoldDown {
                    source: HotkeySource::EventTap
                },
                None,
            )
            .is_empty());
        assert!(sm
            .on_hotkey(
                HotkeyEvent::HoldUp {
                    source: HotkeySource::EventTap
                },
                None,
            )
            .is_empty());
        assert_eq!(sm.state(), AppState::Listening);

        // Releasing the secondary hold stops capture and enters standard Transcribing.
        let sec_stop = sm.on_hotkey(
            HotkeyEvent::SecondaryHoldUp {
                source: HotkeySource::EventTap,
            },
            None,
        );
        assert!(sec_stop.iter().any(|a| matches!(
            a,
            DaemonAction::PublishEvent(DaemonEvent::StateChanged {
                state: AppState::Transcribing,
                detail: None,
                ..
            })
        )));
        let _ = sm.on_cancel();

        // While a local transcription model is downloading/loading, AudioClipboard capture stays
        // available, whereas Transcription triggers still return busy feedback.
        let _ = sm.on_loading_started(Some("Downloading large-v3-turbo…".into()));
        assert_eq!(sm.state(), AppState::Loading);

        // Secondary transcribe hotkey is blocked during Loading.
        let blocked = sm.on_hotkey(HotkeyEvent::SecondaryToggle, None);
        assert_eq!(blocked, vec![DaemonAction::PlaySound(SoundName::Error)]);
        assert_eq!(sm.state(), AppState::Loading);

        // Primary AudioClipboard hotkey starts immediately even during Loading.
        let allowed = sm.on_hotkey(HotkeyEvent::Toggle, None);
        let clip_run_id = sm.active_run().unwrap().run_id;
        assert_eq!(sm.state(), AppState::Listening);
        assert!(allowed.contains(&DaemonAction::StartCapture {
            run_id: clip_run_id,
            is_test: false,
            recording_mode: RecordingMode::AudioClipboard,
        }));
    }
}
