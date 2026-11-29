//! Periodic live-preview planner and worker using the active local ASR model.
//!
//! Mirrors Python's `audio/live_preview.py` (`#167`, `#186`): instead of loading a second
//! dedicated Nemotron streaming model (~1.9 GB RAM), re-transcribes the running audio window
//! with the already-loaded local model (CoreML/ANE Parakeet, Whisper Metal, or fast sherpa CPU).
//!
//! - While speaking, *draft* passes hold back the incomplete trailing word and space themselves
//!   adaptively (`max(0.7s, 2 * last_pass)`).
//! - After a brief pause (`0.35s` quiet), a *settled* pass reveals the final word.
//! - Long recordings slide the preview window anchor to the quietest chunk so each pass stays
//!   bounded at <= 20 s of audio.
//! - If a draft pass exceeds 1.0 s (slow model/CPU), preview pauses for the rest of the run so
//!   final transcription latency is never harmed.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use pulsescribe_local_asr::trim_leading_trailing_silence;
use tokio::sync::mpsc::UnboundedSender;

use crate::live_backend::{LocalTranscriber, LocalTranscriptionRequest, SPEECH_VAD_THRESHOLD_RMS};
use crate::runtime::PipelineEvent;

/// Audio sample rate expected by local ASR engines (16 kHz mono).
const PREVIEW_SAMPLE_RATE: usize = 16_000;
/// Standard minimum elapsed audio after speech onset before the first draft pass.
const SPEECH_BEFORE_FIRST_DRAFT_SECS: f64 = 1.0;
/// Tighter initial wait for ultra-fast Apple Neural Engine CoreML models (~30–80 ms/pass).
const FAST_ANE_FIRST_DRAFT_SECS: f64 = 0.6;
/// Minimum cumulative speech samples before any pass runs.
const MIN_SPEECH_SECS: f64 = 0.5;
/// Standard minimum start-to-start spacing between consecutive draft passes.
const MIN_DRAFT_INTERVAL_SECS: f64 = 0.7;
/// Tighter minimum draft spacing for ultra-fast Apple Neural Engine CoreML models.
const FAST_ANE_MIN_DRAFT_INTERVAL_SECS: f64 = 0.35;
/// Adaptive spacing factor relative to the previous draft pass duration.
const DRAFT_INTERVAL_FACTOR: f64 = 2.0;
/// Quiet tail required before triggering a settled pass (`0.25s` trim pad + `0.10s` margin).
const PAUSE_HOLD_SECS: f64 = 0.35;
/// Maximum audio window length previewed in one pass.
const WINDOW_MAX_SECS: f64 = 20.0;
/// Newest audio retained when sliding the preview window forward.
const WINDOW_KEEP_SECS: f64 = 10.0;
/// Search band before `WINDOW_KEEP_SECS` where the quietest chunk cut is chosen.
const WINDOW_SEARCH_SECS: f64 = 4.0;
/// Draft pass ceiling above which active-model preview pauses for the rest of the recording.
const SLOW_DRAFT_SECS: f64 = 1.0;
/// Quiet RMS ceiling matching `crates/local-asr`'s silence trimmer (`0.0008`).
const QUIET_MAX_THRESHOLD_RMS: f32 = 0.0008;
/// Relative quiet threshold (`5%` of peak RMS) for soft recordings.
const QUIET_RELATIVE_RATIO: f32 = 0.05;
/// Poll interval while waiting for new chunks or draft cooldown expiry.
const WORKER_POLL_INTERVAL: Duration = Duration::from_millis(50);

/// Timing cadence controlling when active-model draft passes fire.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PreviewCadence {
    pub first_draft_secs: f64,
    pub min_draft_interval_secs: f64,
}

impl PreviewCadence {
    /// Standard cadence for Whisper Metal and CPU engines (`1.0 s` first draft, `0.7 s` spacing).
    pub const STANDARD: Self = Self {
        first_draft_secs: SPEECH_BEFORE_FIRST_DRAFT_SECS,
        min_draft_interval_secs: MIN_DRAFT_INTERVAL_SECS,
    };

    /// Tighter cadence for Apple Neural Engine CoreML models (`0.6 s` first draft, `0.35 s` spacing).
    pub const FAST_ANE: Self = Self {
        first_draft_secs: FAST_ANE_FIRST_DRAFT_SECS,
        min_draft_interval_secs: FAST_ANE_MIN_DRAFT_INTERVAL_SECS,
    };
}

impl Default for PreviewCadence {
    fn default() -> Self {
        Self::STANDARD
    }
}

#[derive(Debug, Clone)]
struct SettledPreview {
    sample_count: usize,
    transcript: String,
}

/// Shared slot holding the latest settled active-model preview starting at sample 0.
///
/// If recording stops after a pause without new non-quiet sound (verified bit-for-bit via
/// `trim_leading_trailing_silence`) and no preview chunks were dropped, the batch session reuses
/// `transcript` directly for near-zero post-stop latency.
#[derive(Debug, Default)]
pub struct SettledPreviewStore {
    slot: Mutex<Option<SettledPreview>>,
    dropped_chunks: AtomicBool,
}

impl SettledPreviewStore {
    pub fn record_settled(&self, sample_count: usize, transcript: String) {
        if self.dropped_chunks.load(Ordering::Acquire) || sample_count == 0 || transcript.is_empty()
        {
            return;
        }
        let mut guard = self.slot.lock().unwrap_or_else(|e| e.into_inner());
        *guard = Some(SettledPreview {
            sample_count,
            transcript,
        });
    }

    pub fn clear(&self) {
        let mut guard = self.slot.lock().unwrap_or_else(|e| e.into_inner());
        *guard = None;
    }

    /// Permanently disable settled-pass reuse for this recording after any dropped/truncated chunk.
    pub fn mark_chunk_dropped(&self) {
        self.dropped_chunks.store(true, Ordering::Release);
        self.clear();
    }

    /// Return the settled transcript if `final_samples_16k` has the exact same silence-trimmed
    /// speech span as the settled preview pass.
    pub fn take_reusable(&self, final_samples_16k: &[f32]) -> Option<String> {
        if self.dropped_chunks.load(Ordering::Acquire) {
            return None;
        }
        let settled = self.slot.lock().unwrap_or_else(|e| e.into_inner()).take()?;
        if settled.transcript.is_empty()
            || settled.sample_count == 0
            || settled.sample_count > final_samples_16k.len()
        {
            return None;
        }
        let trimmed_full =
            trim_leading_trailing_silence(final_samples_16k, PREVIEW_SAMPLE_RATE as u32);
        let trimmed_settled = trim_leading_trailing_silence(
            &final_samples_16k[..settled.sample_count],
            PREVIEW_SAMPLE_RATE as u32,
        );
        if !trimmed_full.is_empty() && trimmed_full == trimmed_settled {
            Some(settled.transcript)
        } else {
            None
        }
    }
}

/// One planned active-model preview pass over `chunks[start_chunk..end_chunk]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PreviewPass {
    pub start_chunk: usize,
    pub end_chunk: usize,
    pub draft: bool,
}

/// Deterministic scheduler deciding when and over which chunks to run the next preview pass.
#[derive(Debug)]
pub struct PreviewPlanner {
    sample_rate: usize,
    speech_threshold: f32,
    pause_samples: usize,
    min_speech_samples: usize,
    first_draft_samples: usize,
    min_draft_interval_secs: f64,
    window_max_samples: usize,
    window_keep_samples: usize,
    window_search_samples: usize,
    base_chunk: usize,
    base_sample: usize,
    ends: VecDeque<usize>,
    levels: VecDeque<f32>,
    max_level: f32,
    speech_start: Option<usize>,
    speech_end: usize,
    speech_samples: usize,
    sound_end: usize,
    covered_end: usize,
    covered_by_draft: bool,
    anchor: usize,
    next_draft_at: f64,
}

impl PreviewPlanner {
    pub fn new(sample_rate: usize, speech_threshold: f32) -> Self {
        Self::with_cadence(sample_rate, speech_threshold, PreviewCadence::STANDARD)
    }

    pub fn with_cadence(
        sample_rate: usize,
        speech_threshold: f32,
        cadence: PreviewCadence,
    ) -> Self {
        let rate = sample_rate.max(1);
        Self {
            sample_rate: rate,
            speech_threshold,
            pause_samples: (PAUSE_HOLD_SECS * rate as f64) as usize,
            min_speech_samples: (MIN_SPEECH_SECS * rate as f64) as usize,
            first_draft_samples: (cadence.first_draft_secs * rate as f64) as usize,
            min_draft_interval_secs: cadence.min_draft_interval_secs,
            window_max_samples: (WINDOW_MAX_SECS * rate as f64) as usize,
            window_keep_samples: (WINDOW_KEEP_SECS * rate as f64) as usize,
            window_search_samples: (WINDOW_SEARCH_SECS * rate as f64) as usize,
            base_chunk: 0,
            base_sample: 0,
            ends: VecDeque::new(),
            levels: VecDeque::new(),
            max_level: 0.0,
            speech_start: None,
            speech_end: 0,
            speech_samples: 0,
            sound_end: 0,
            covered_end: 0,
            covered_by_draft: false,
            anchor: 0,
            next_draft_at: 0.0,
        }
    }

    /// Logical index of the earliest chunk still required by the active preview window.
    pub fn anchor(&self) -> usize {
        self.anchor
    }

    /// Record one newly captured chunk's sample count and normalized RMS level.
    pub fn observe(&mut self, chunk_samples: usize, rms: f32) {
        if chunk_samples == 0 {
            return;
        }
        let start = self.ends.back().copied().unwrap_or(self.base_sample);
        let total = start.saturating_add(chunk_samples);
        let level = if rms.is_finite() && rms > 0.0 {
            rms
        } else {
            0.0
        };
        self.ends.push_back(total);
        self.levels.push_back(level);
        if level > self.max_level {
            self.max_level = level;
        }
        let quiet_threshold = QUIET_MAX_THRESHOLD_RMS.min(self.max_level * QUIET_RELATIVE_RATIO);
        if level >= quiet_threshold && level > 0.0 {
            self.sound_end = total;
        }
        if level > self.speech_threshold {
            if self.speech_start.is_none() {
                self.speech_start = Some(start);
            }
            self.speech_end = total;
            self.speech_samples = self.speech_samples.saturating_add(chunk_samples);
        }
        // Keep the sliding anchor and metadata bounded even during long silence or model loading.
        self.move_anchor();
    }

    /// Plan the next pass at monotonic time `now_secs`, if one is due.
    pub fn next_pass(&mut self, now_secs: f64) -> Option<PreviewPass> {
        let speech_start = self.speech_start?;
        if self.speech_samples < self.min_speech_samples {
            return None;
        }
        let total = *self.ends.back()?;
        if total.saturating_sub(self.sound_end) >= self.pause_samples {
            if self.sound_end > self.covered_end || self.covered_by_draft {
                return Some(self.plan(false));
            }
            return None;
        }
        if self.speech_end <= self.covered_end || now_secs < self.next_draft_at {
            return None;
        }
        if total.saturating_sub(speech_start) < self.first_draft_samples {
            return None;
        }
        Some(self.plan(true))
    }

    /// Update draft spacing after a pass completes.
    pub fn completed(&mut self, pass: PreviewPass, started_at: f64, duration_secs: f64) {
        if pass.draft {
            let interval = self
                .min_draft_interval_secs
                .max(DRAFT_INTERVAL_FACTOR * duration_secs);
            self.next_draft_at = started_at + interval;
        }
    }

    pub fn sample_rate(&self) -> usize {
        self.sample_rate
    }

    /// End sample offset of the most recently observed non-quiet audio chunk.
    pub fn sound_end(&self) -> usize {
        self.sound_end
    }

    fn plan(&mut self, draft: bool) -> PreviewPass {
        self.covered_end = self.ends.back().copied().unwrap_or(self.base_sample);
        self.covered_by_draft = draft;
        self.move_anchor();
        PreviewPass {
            start_chunk: self.anchor,
            end_chunk: self.base_chunk + self.ends.len(),
            draft,
        }
    }

    fn move_anchor(&mut self) {
        let Some(&total) = self.ends.back() else {
            return;
        };
        if total.saturating_sub(self.chunk_start(self.anchor)) <= self.window_max_samples {
            return;
        }
        let search_start_sample =
            total.saturating_sub(self.window_keep_samples + self.window_search_samples);
        let search_end_sample = total.saturating_sub(self.window_keep_samples);
        let first_rel = self.chunk_at_rel(search_start_sample);
        let last_rel = self
            .chunk_at_rel(search_end_sample)
            .max(first_rel + 1)
            .min(self.levels.len());
        if first_rel >= last_rel {
            return;
        }
        let mut best_rel = first_rel;
        let mut best_level = self.levels[first_rel];
        for (rel, &lvl) in self
            .levels
            .iter()
            .enumerate()
            .take(last_rel)
            .skip(first_rel + 1)
        {
            if lvl < best_level {
                best_level = lvl;
                best_rel = rel;
            }
        }
        self.anchor = self.base_chunk + best_rel;
        self.prune_before_anchor();
    }

    fn prune_before_anchor(&mut self) {
        while self.base_chunk < self.anchor {
            let Some(dropped_end) = self.ends.pop_front() else {
                break;
            };
            self.levels.pop_front();
            self.base_sample = dropped_end;
            self.base_chunk += 1;
        }
    }

    fn chunk_start(&self, logical_index: usize) -> usize {
        if logical_index <= self.base_chunk {
            return self.base_sample;
        }
        let rel = logical_index - self.base_chunk;
        self.ends.get(rel - 1).copied().unwrap_or(self.base_sample)
    }

    fn chunk_at_rel(&self, sample: usize) -> usize {
        if self.ends.is_empty() {
            return 0;
        }
        let pos = self.ends.partition_point(|&end| end <= sample);
        pos.min(self.ends.len() - 1)
    }
}

/// Format draft preview text while speaking: drop the unstable trailing word (or trailing
/// character for spaceless CJK scripts) and never shrink an already-shown prefix (e.g. right
/// after a settled pause revealed the full sentence).
pub fn draft_display_text(text: &str, shown: &str) -> String {
    let trimmed = text.trim();
    let all_words: Vec<&str> = trimmed.split_whitespace().collect();
    if all_words.len() <= 1 {
        let chars: Vec<char> = trimmed.chars().collect();
        if chars.len() > 2 && chars.iter().any(|&c| is_spaceless_script_char(c)) {
            let prefix: String = chars[..chars.len() - 1].iter().collect();
            if shown.starts_with(&prefix) {
                return shown.to_owned();
            }
            return prefix;
        }
        return shown.to_owned();
    }
    let words = &all_words[..all_words.len() - 1];
    let shown_words: Vec<&str> = shown.split_whitespace().collect();
    if words.len() <= shown_words.len() && shown_words[..words.len()] == *words {
        return shown.to_owned();
    }
    words.join(" ")
}

fn is_spaceless_script_char(c: char) -> bool {
    matches!(
        c as u32,
        0x3040..=0x30FF // Hiragana & Katakana
        | 0x3400..=0x4DBF // CJK Extension A
        | 0x4E00..=0x9FFF // CJK Unified Ideographs
        | 0xF900..=0xFAFF // CJK Compatibility Ideographs
        | 0x0E00..=0x0E7F // Thai
    )
}

fn chunk_rms(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let sum_sq: f64 = samples
        .iter()
        .map(|&s| {
            let v = if s.is_finite() { f64::from(s) } else { 0.0 };
            v * v
        })
        .sum();
    (sum_sq / samples.len() as f64).sqrt() as f32
}

/// Parameters for running periodic live-preview passes with the active local model.
pub struct ActiveModelPreviewParams<'a> {
    pub local: &'a dyn LocalTranscriber,
    pub model: Option<String>,
    pub language: Option<String>,
    pub keywords: Vec<String>,
    pub cadence: PreviewCadence,
    pub settled: Option<Arc<SettledPreviewStore>>,
    pub rx: Receiver<Vec<f32>>,
    pub run_id: u64,
    pub cancel_flag: Arc<AtomicBool>,
    pub event_tx: &'a UnboundedSender<(u64, PipelineEvent)>,
}

/// Run periodic live-preview passes using the already-loaded active local ASR model.
pub fn run_active_model_preview_worker(params: ActiveModelPreviewParams<'_>) {
    let ActiveModelPreviewParams {
        local,
        model,
        language,
        keywords,
        cadence,
        settled,
        rx,
        run_id,
        cancel_flag,
        event_tx,
    } = params;

    if cancel_flag.load(Ordering::Acquire) {
        return;
    }

    let origin = Instant::now();
    let mut planner =
        PreviewPlanner::with_cadence(PREVIEW_SAMPLE_RATE, SPEECH_VAD_THRESHOLD_RMS, cadence);
    let mut chunks: VecDeque<Vec<f32>> = VecDeque::new();
    let mut base_chunk: usize = 0;
    let mut last_emitted = String::new();
    let mut last_settled_sound_end: usize = 0;

    loop {
        if cancel_flag.load(Ordering::Acquire) {
            break;
        }
        match rx.recv_timeout(WORKER_POLL_INTERVAL) {
            Ok(first) => {
                let rms = chunk_rms(&first);
                planner.observe(first.len(), rms);
                chunks.push_back(first);
                while let Ok(more) = rx.try_recv() {
                    let rms = chunk_rms(&more);
                    planner.observe(more.len(), rms);
                    chunks.push_back(more);
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }

        if cancel_flag.load(Ordering::Acquire) {
            break;
        }
        // Invalidate any cached settled preview as soon as new non-quiet sound arrives or the
        // sliding window moves past sample 0.
        if planner.sound_end() > last_settled_sound_end || planner.anchor() > 0 {
            if let Some(ref store) = settled {
                store.clear();
            }
        }
        // Always prune chunks older than the sliding anchor, even while waiting for speech or
        // model load, so unattended long recordings never grow preview RAM unboundedly.
        while base_chunk < planner.anchor() {
            if chunks.pop_front().is_none() {
                break;
            }
            base_chunk += 1;
        }
        // Never trigger a blocking cold load or compete with auto-download from the preview loop.
        if !local.is_model_loaded(model.as_deref(), language.as_deref()) {
            continue;
        }

        let now_secs = origin.elapsed().as_secs_f64();
        let Some(pass) = planner.next_pass(now_secs) else {
            continue;
        };
        if cancel_flag.load(Ordering::Acquire) {
            break;
        }

        // Release chunks older than the sliding window anchor so long dictations stay bounded.
        while base_chunk < pass.start_chunk {
            if chunks.pop_front().is_none() {
                break;
            }
            base_chunk += 1;
        }
        let rel_start = pass.start_chunk.saturating_sub(base_chunk);
        let rel_end = pass.end_chunk.saturating_sub(base_chunk).min(chunks.len());
        if rel_start >= rel_end {
            continue;
        }
        let total_samples: usize = chunks
            .iter()
            .skip(rel_start)
            .take(rel_end - rel_start)
            .map(Vec::len)
            .sum();
        let mut window_audio = Vec::with_capacity(total_samples);
        for chunk in chunks.iter().skip(rel_start).take(rel_end - rel_start) {
            window_audio.extend_from_slice(chunk);
        }

        let pass_started = origin.elapsed().as_secs_f64();
        let pass_sound_end = planner.sound_end();
        let req = LocalTranscriptionRequest {
            samples_16k: window_audio,
            model: model.clone(),
            language: language.clone(),
            keywords: keywords.clone(),
            cancel_flag: Arc::clone(&cancel_flag),
        };
        let transcript = match local.transcribe(req) {
            Ok(text) => text,
            Err(err) => {
                tracing::debug!(
                    error = %err,
                    "active-model live preview pass failed; continuing offline capture"
                );
                break;
            }
        };
        let duration_secs = (origin.elapsed().as_secs_f64() - pass_started).max(0.0);
        planner.completed(pass, pass_started, duration_secs);

        if cancel_flag.load(Ordering::Acquire) {
            break;
        }

        let trimmed = transcript.trim();
        let display = if pass.draft {
            draft_display_text(trimmed, &last_emitted)
        } else {
            if pass.start_chunk == 0 {
                if let Some(ref store) = settled {
                    if !trimmed.is_empty() {
                        last_settled_sound_end = pass_sound_end;
                        store.record_settled(total_samples, trimmed.to_owned());
                    }
                }
            }
            trimmed.to_owned()
        };
        if !display.is_empty() && display != last_emitted && !cancel_flag.load(Ordering::Acquire) {
            last_emitted = display;
            let _ = event_tx.send((run_id, PipelineEvent::InterimText(last_emitted.clone())));
        }

        if pass.draft && duration_secs > SLOW_DRAFT_SECS {
            tracing::info!(
                duration_secs,
                "pausing active-model live preview for this recording: draft pass exceeded threshold"
            );
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn planner_waits_for_speech_and_spaces_draft_passes_adaptively() {
        let mut planner = PreviewPlanner::new(16_000, 0.002);
        // 0.4 s of speech -> below MIN_SPEECH_SECS (0.5 s)
        for _ in 0..4 {
            planner.observe(1_600, 0.05);
        }
        assert_eq!(planner.next_pass(0.5), None);

        // Reach 1.0 s since speech onset -> first draft due
        for _ in 0..6 {
            planner.observe(1_600, 0.05);
        }
        let first = planner.next_pass(1.0).expect("first draft pass");
        assert!(first.draft);
        assert_eq!(first.start_chunk, 0);
        assert_eq!(first.end_chunk, 10);

        // Adaptive spacing: 0.45 s pass -> next draft waits 0.9 s (2 * 0.45 > 0.7)
        planner.completed(first, 1.0, 0.45);
        planner.observe(1_600, 0.05);
        assert_eq!(planner.next_pass(1.85), None);
        let second = planner.next_pass(1.91).expect("second draft pass");
        assert!(second.draft);
        assert_eq!(second.end_chunk, 11);
    }

    #[test]
    fn planner_triggers_settled_pass_after_pause_and_slides_window_at_quietest_chunk() {
        let mut planner = PreviewPlanner::new(16_000, 0.002);
        // 1.0 s of speech -> draft
        for _ in 0..10 {
            planner.observe(1_600, 0.05);
        }
        let draft = planner.next_pass(1.0).expect("draft");
        planner.completed(draft, 1.0, 0.1);

        // 0.4 s of silence (> 0.35 s PAUSE_HOLD_SECS) -> settled pass even before next_draft_at
        for _ in 0..4 {
            planner.observe(1_600, 0.0);
        }
        let settled = planner.next_pass(1.1).expect("settled pass on pause");
        assert!(!settled.draft);
        assert_eq!(planner.next_pass(1.2), None);

        // Grow to 20.1 s (201 chunks * 0.1 s) with a quiet dip at chunk index 95 inside [6.1s..10.1s]
        for idx in 14..201 {
            let level = if idx == 95 { 0.0001 } else { 0.04 };
            planner.observe(1_600, level);
        }
        let sliding = planner.next_pass(25.0).expect("sliding window pass");
        assert_eq!(
            sliding.start_chunk, 95,
            "anchor should move to the quietest chunk in the 10-14 s search band"
        );
    }

    #[test]
    fn planner_bounds_retained_metadata_during_long_silence_without_any_pass() {
        let mut planner = PreviewPlanner::new(16_000, 0.002);
        // Simulate 120 seconds of silence (1,200 * 0.1 s chunks) with zero passes scheduled.
        for _ in 0..1_200 {
            planner.observe(1_600, 0.0);
        }
        assert!(
            planner.anchor() > 1_000,
            "anchor must advance during long silence (got {})",
            planner.anchor()
        );
        assert!(
            planner.ends.len() <= 201,
            "retained chunk metadata must stay bounded at <= 20s (got {})",
            planner.ends.len()
        );
    }

    #[test]
    fn draft_display_text_holds_last_word_and_never_shrinks_settled_prefix() {
        assert_eq!(draft_display_text("Hallo", ""), "");
        assert_eq!(draft_display_text("Hallo Welt", ""), "Hallo");
        assert_eq!(draft_display_text("Hallo Welt wie", "Hallo"), "Hallo Welt");
        // After a settled pause showed "Hallo Welt", a draft holding back "Welt" keeps "Hallo Welt"
        assert_eq!(draft_display_text("Hallo Welt", "Hallo Welt"), "Hallo Welt");
        assert_eq!(
            draft_display_text("Hallo Welt heute", "Hallo Welt"),
            "Hallo Welt"
        );
        assert_eq!(
            draft_display_text("Hallo Welt heute Abend", "Hallo Welt"),
            "Hallo Welt heute"
        );
        // Spaceless CJK scripts hold back only the trailing character instead of hiding all text.
        assert_eq!(draft_display_text("今日は良い天気", ""), "今日は良い天");
        assert_eq!(
            draft_display_text("今日は良い天", "今日は良い天気"),
            "今日は良い天気"
        );
    }

    #[test]
    fn fast_ane_cadence_fires_earlier_first_draft_and_tighter_interval() {
        let mut planner = PreviewPlanner::with_cadence(16_000, 0.002, PreviewCadence::FAST_ANE);
        // 0.6 s of speech (6 * 0.1 s) -> already triggers first draft under FAST_ANE (0.6 s)
        for _ in 0..6 {
            planner.observe(1_600, 0.05);
        }
        let first = planner
            .next_pass(0.6)
            .expect("FAST_ANE first draft at 0.6s");
        assert!(first.draft);

        // 0.05 s ANE pass -> next draft waits 0.35 s (instead of 0.7 s standard)
        planner.completed(first, 0.6, 0.05);
        planner.observe(1_600, 0.05);
        assert_eq!(planner.next_pass(0.90), None);
        let second = planner
            .next_pass(0.96)
            .expect("FAST_ANE second draft after 0.35s");
        assert!(second.draft);
    }

    #[test]
    fn settled_preview_store_reuses_exact_silent_tail_and_rejects_new_speech_or_drops() {
        let store = SettledPreviewStore::default();
        // 1.0 s speech + 0.4 s silence settled at 1.4 s (22,400 samples)
        let mut audio = vec![0.08_f32; 16_000];
        audio.extend(std::iter::repeat_n(0.0_f32, 6_400));
        let settled_len = audio.len();
        store.record_settled(settled_len, "Hallo Welt.".to_owned());

        // Appending 0.3 s more silence keeps the trimmed audio identical -> reusable!
        let mut extended_silent = audio.clone();
        extended_silent.extend(std::iter::repeat_n(0.0_f32, 4_800));
        assert_eq!(
            store.take_reusable(&extended_silent).as_deref(),
            Some("Hallo Welt.")
        );

        // Appending new speech after the pause changes trimmed audio -> must NOT reuse!
        store.record_settled(settled_len, "Hallo Welt.".to_owned());
        let mut with_more_speech = audio.clone();
        with_more_speech.extend(std::iter::repeat_n(0.05_f32, 3_200));
        assert_eq!(store.take_reusable(&with_more_speech), None);

        // Once any chunk was dropped, settled reuse is permanently disabled for the run.
        store.record_settled(settled_len, "Hallo Welt.".to_owned());
        store.mark_chunk_dropped();
        assert_eq!(store.take_reusable(&extended_silent), None);
    }
}
