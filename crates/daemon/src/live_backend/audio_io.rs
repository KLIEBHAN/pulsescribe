use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use bytes::Bytes;
use pulsescribe_audio::{
    encode_ogg_opus_16k_mono, encode_wav_i16_bytes, f32_to_pcm16_le_into, rms_f32, AudioError,
    CaptureConfig, CaptureStream, MonoResampler, TARGET_CHANNELS, TARGET_SAMPLE_RATE,
};
use pulsescribe_core::lock_unpoisoned;
use tokio::sync::{mpsc, oneshot};

use crate::clipboard_audio::{
    create_clipboard_audio_wav_writer, remove_clipboard_audio_file, remove_file_with_retry,
};
use crate::local_preview::SettledPreviewStore;
use crate::runtime::PipelineEvent;

/// Normalized RMS threshold triggering `Listening -> Recording` VAD transition.
pub const SPEECH_VAD_THRESHOLD_RMS: f32 = 0.002;

/// Polling cadence of the blocking audio drain loop.
pub const CAPTURE_POLL_INTERVAL: Duration = Duration::from_millis(20);

/// Throttle interval for emitting [`PipelineEvent::AudioLevel`] (~30 Hz).
pub const AUDIO_LEVEL_EMIT_INTERVAL: Duration = Duration::from_millis(33);

/// Safety cap on buffered 16 kHz mono samples during batch capture (~10 minutes, ~38 MiB).
pub const MAX_BATCH_CAPTURE_SAMPLES: usize = (TARGET_SAMPLE_RATE as usize) * 60 * 10;

/// Safety cap on streamed 16 kHz mono samples in Audio-to-Clipboard mode (~2 hours, ~230 MiB WAV).
/// Exceeding this fails explicitly instead of silently truncating recorded audio.
pub const MAX_AUDIO_CLIPBOARD_SAMPLES: usize = (TARGET_SAMPLE_RATE as usize) * 60 * 120;

static TEMP_AUDIO_SEQ: AtomicU64 = AtomicU64::new(0);

/// Live mono audio source owned exclusively by the capture thread.
pub trait AudioSource {
    fn sample_rate(&self) -> u32;
    fn drain_into(&mut self, out: &mut Vec<f32>) -> usize;
    fn latest_rms(&self) -> f32;
    fn take_error(&self) -> Option<String>;
    /// Stop buffering new samples so a final tail drain does not race with incoming audio.
    fn disarm(&mut self) {}
}

/// Factory creating an [`AudioSource`] on the capture thread.
///
/// Keeping `AudioSource` construction inside the capture thread ensures non-`Send` OS audio
/// handles (such as `cpal::Stream` on some targets) never cross thread boundaries.
pub trait AudioSourceFactory: Send + Sync {
    fn open(&self, device_name: Option<&str>) -> Result<Box<dyn AudioSource>, AudioError>;
}

struct CpalAudioSource(CaptureStream);

impl AudioSource for CpalAudioSource {
    fn sample_rate(&self) -> u32 {
        self.0.sample_rate()
    }

    fn drain_into(&mut self, out: &mut Vec<f32>) -> usize {
        self.0.reader_mut().drain_into(out)
    }

    fn latest_rms(&self) -> f32 {
        self.0.latest_rms()
    }

    fn take_error(&self) -> Option<String> {
        self.0.take_stream_error()
    }

    fn disarm(&mut self) {
        self.0.disarm();
    }
}

/// Production [`AudioSourceFactory`] backed by [`CaptureStream`] (`cpal`).
#[derive(Debug, Default, Clone, Copy)]
pub struct CpalAudioSourceFactory;

impl AudioSourceFactory for CpalAudioSourceFactory {
    fn open(&self, device_name: Option<&str>) -> Result<Box<dyn AudioSource>, AudioError> {
        let config = CaptureConfig {
            device_name: device_name.map(ToOwned::to_owned),
        };
        let stream = CaptureStream::open(config)?;
        Ok(Box::new(CpalAudioSource(stream)))
    }
}

#[derive(Default)]
struct CaptureSignal {
    stop: bool,
    cancel: bool,
}

pub(super) struct CaptureControl {
    state: Mutex<CaptureSignal>,
    condvar: Condvar,
}

impl CaptureControl {
    pub(super) fn new() -> Self {
        Self {
            state: Mutex::new(CaptureSignal::default()),
            condvar: Condvar::new(),
        }
    }

    pub(super) fn signal_stop(&self) {
        let mut guard = lock_unpoisoned(&self.state);
        guard.stop = true;
        self.condvar.notify_all();
    }

    pub(super) fn signal_cancel(&self) {
        let mut guard = lock_unpoisoned(&self.state);
        guard.cancel = true;
        self.condvar.notify_all();
    }

    pub(super) fn is_cancelled(&self) -> bool {
        lock_unpoisoned(&self.state).cancel
    }

    pub(super) fn is_stopped(&self) -> bool {
        lock_unpoisoned(&self.state).stop
    }

    fn poll_signal(&self) -> (bool, bool) {
        let guard = lock_unpoisoned(&self.state);
        (guard.cancel, guard.stop)
    }

    fn wait_timeout(&self, timeout: Duration) -> (bool, bool) {
        let guard = lock_unpoisoned(&self.state);
        if guard.cancel || guard.stop {
            return (guard.cancel, guard.stop);
        }
        let (guard, _) = self
            .condvar
            .wait_timeout(guard, timeout)
            .unwrap_or_else(|e| e.into_inner());
        (guard.cancel, guard.stop)
    }

    /// Wait up to `timeout` for cancellation only (does not short-circuit on `stop`, avoiding
    /// busy-spins while flushing tail PCM chunks after `stop` into a full channel).
    fn wait_cancel_timeout(&self, timeout: Duration) -> bool {
        let guard = lock_unpoisoned(&self.state);
        if guard.cancel {
            return true;
        }
        let (guard, _) = self
            .condvar
            .wait_timeout(guard, timeout)
            .unwrap_or_else(|e| e.into_inner());
        guard.cancel
    }
}

/// Finalized WAV recording ready to be copied to the clipboard.
pub(super) struct ClipboardCapture {
    pub(super) path: PathBuf,
    pub(super) stopped_at: Instant,
    /// Length of the recorded audio.
    pub(super) duration: Duration,
    /// Capture ended on its own (device lost, 2-hour cap) instead of by a user stop.
    pub(super) interrupted: bool,
}

/// Stream 16 kHz mono audio directly into a private WAV file in constant memory.
///
/// When capture ends unexpectedly (device lost, 2-hour cap) after speech was recorded, returns
/// the audio so far flagged as `interrupted` instead of discarding it. Removes any partial file on
/// cancel, silence, or when the WAV cannot be finalized.
pub(super) fn capture_audio_clipboard_loop(
    factory: &dyn AudioSourceFactory,
    device_name: Option<&str>,
    control: &CaptureControl,
    run_id: u64,
    event_tx: &mpsc::UnboundedSender<(u64, PipelineEvent)>,
    output_dir: &Path,
) -> Result<Option<ClipboardCapture>, AudioError> {
    let mut writer_slot: Option<(PathBuf, pulsescribe_audio::WavI16StreamWriter)> = None;
    let mut write_err: Option<AudioError> = None;
    let mut had_speech = false;

    let loop_res = capture_audio_loop(
        factory,
        device_name,
        control,
        run_id,
        event_tx,
        None,
        &mut had_speech,
        |chunk_16k, _disarm| {
            if writer_slot.is_none() {
                match create_clipboard_audio_wav_writer(output_dir) {
                    Ok(pair) => writer_slot = Some(pair),
                    Err(err) => {
                        write_err = Some(err);
                        return false;
                    }
                }
            }
            let Some((_, writer)) = writer_slot.as_mut() else {
                return false;
            };
            let next_total = writer.samples_written().saturating_add(chunk_16k.len());
            if next_total > MAX_AUDIO_CLIPBOARD_SAMPLES {
                write_err = Some(AudioError::TooLarge(
                    "recording exceeded the 2-hour audio-clipboard limit".to_owned(),
                ));
                return false;
            }
            if let Err(err) = writer.push_samples(chunk_16k) {
                write_err = Some(err);
                return false;
            }
            true
        },
    );

    let (stopped_at, interruption) = match (write_err, loop_res) {
        (None, Ok(stopped_at)) => (stopped_at, None),
        (Some(err), _) | (None, Err(err)) => (Instant::now(), Some(err)),
    };

    let Some((path, writer)) = writer_slot.take() else {
        return interruption.map_or(Ok(None), Err);
    };

    if control.is_cancelled() || !had_speech || writer.samples_written() == 0 {
        drop(writer);
        remove_clipboard_audio_file(&path);
        return interruption.map_or(Ok(None), Err);
    }

    let duration =
        Duration::from_secs_f64(writer.samples_written() as f64 / f64::from(TARGET_SAMPLE_RATE));
    if let Err(err) = writer.finalize() {
        remove_clipboard_audio_file(&path);
        return Err(interruption.unwrap_or(err));
    }

    if let Some(err) = &interruption {
        tracing::warn!(error = %err, "recording interrupted; keeping audio captured so far");
    }
    Ok(Some(ClipboardCapture {
        path,
        stopped_at,
        duration,
        interrupted: interruption.is_some(),
    }))
}

/// Treat a capture error as an interruption when speech was recorded before it, so that speech is
/// still transcribed.
fn interrupted_after_speech(
    loop_res: Result<Instant, AudioError>,
    had_speech: bool,
) -> Result<(Instant, Option<AudioError>), AudioError> {
    match loop_res {
        Ok(stopped_at) => Ok((stopped_at, None)),
        Err(err) if had_speech => {
            tracing::warn!(error = %err, "recording interrupted; transcribing audio captured so far");
            Ok((Instant::now(), Some(err)))
        }
        Err(err) => Err(err),
    }
}

/// Stream microphone audio into `audio_tx`. Returns when capture ended and, if it failed after
/// speech was recorded, the error that interrupted it.
pub(super) fn capture_streaming_loop(
    factory: &dyn AudioSourceFactory,
    device_name: Option<&str>,
    control: &CaptureControl,
    run_id: u64,
    event_tx: &mpsc::UnboundedSender<(u64, PipelineEvent)>,
    ready_tx: oneshot::Sender<Result<(), AudioError>>,
    audio_tx: mpsc::Sender<Bytes>,
) -> Result<(Instant, Option<AudioError>), AudioError> {
    let mut pcm_buf = Vec::with_capacity(4096);
    let mut had_speech = false;
    let loop_res = capture_audio_loop(
        factory,
        device_name,
        control,
        run_id,
        event_tx,
        Some(ready_tx),
        &mut had_speech,
        |samples_16k, disarm| {
            pcm_buf.clear();
            f32_to_pcm16_le_into(samples_16k, &mut pcm_buf);
            send_pcm_chunk(Bytes::copy_from_slice(&pcm_buf), &audio_tx, control, disarm)
        },
    );
    interrupted_after_speech(loop_res, had_speech)
}

/// Completed batch recording buffer and capture metadata.
pub(super) struct BatchCapture {
    pub(super) samples_16k: Vec<f32>,
    pub(super) had_speech: bool,
    pub(super) stopped_at: Instant,
    /// Capture stopped automatically because the maximum batch duration was reached.
    pub(super) reached_limit: bool,
    /// Capture failed (device lost) after speech was recorded.
    pub(super) interruption: Option<AudioError>,
}

pub(super) fn capture_batch_loop(
    factory: &dyn AudioSourceFactory,
    device_name: Option<&str>,
    control: &CaptureControl,
    run_id: u64,
    event_tx: &mpsc::UnboundedSender<(u64, PipelineEvent)>,
    preview_tx: Option<std::sync::mpsc::SyncSender<Vec<f32>>>,
    settled_preview: Option<&SettledPreviewStore>,
) -> Result<BatchCapture, AudioError> {
    capture_batch_loop_with_limit(
        factory,
        device_name,
        control,
        run_id,
        event_tx,
        preview_tx,
        settled_preview,
        MAX_BATCH_CAPTURE_SAMPLES,
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn capture_batch_loop_with_limit(
    factory: &dyn AudioSourceFactory,
    device_name: Option<&str>,
    control: &CaptureControl,
    run_id: u64,
    event_tx: &mpsc::UnboundedSender<(u64, PipelineEvent)>,
    mut preview_tx: Option<std::sync::mpsc::SyncSender<Vec<f32>>>,
    settled_preview: Option<&SettledPreviewStore>,
    max_samples: usize,
) -> Result<BatchCapture, AudioError> {
    let mut samples_16k = Vec::with_capacity((TARGET_SAMPLE_RATE as usize * 4).min(max_samples));
    let mut reached_limit = false;
    let mut had_speech = false;
    let loop_res = capture_audio_loop(
        factory,
        device_name,
        control,
        run_id,
        event_tx,
        None,
        &mut had_speech,
        |chunk_16k, _disarm| {
            let remaining = max_samples.saturating_sub(samples_16k.len());
            let take = chunk_16k.len().min(remaining);
            if take > 0 {
                if let Some(tx) = preview_tx.as_ref() {
                    match tx.try_send(chunk_16k[..take].to_vec()) {
                        Ok(()) => {}
                        Err(std::sync::mpsc::TrySendError::Full(_)) => {
                            if let Some(store) = settled_preview {
                                store.mark_chunk_dropped();
                            }
                        }
                        Err(std::sync::mpsc::TrySendError::Disconnected(_)) => {
                            // Preview worker exited (e.g., Nemotron not installed); stop cloning chunks.
                            preview_tx = None;
                        }
                    }
                }
                samples_16k.extend_from_slice(&chunk_16k[..take]);
            }
            if samples_16k.len() >= max_samples {
                if take < chunk_16k.len() {
                    if let Some(store) = settled_preview {
                        store.mark_chunk_dropped();
                    }
                }
                reached_limit = true;
                tracing::warn!(
                    max_samples,
                    "batch recording reached maximum buffer duration; stopping capture and transcribing"
                );
                return false;
            }
            true
        },
    );
    let (stopped_at, interruption) = interrupted_after_speech(loop_res, had_speech)?;
    if control.is_cancelled() {
        return Ok(BatchCapture {
            samples_16k: Vec::new(),
            had_speech: false,
            stopped_at,
            reached_limit: false,
            interruption: None,
        });
    }
    Ok(BatchCapture {
        samples_16k,
        had_speech,
        stopped_at,
        reached_limit,
        interruption,
    })
}

/// Feed 16 kHz microphone audio to `on_samples_16k` until stop, cancel, or an error.
///
/// Sets `had_speech` once speech was heard, also when capture fails afterwards.
#[allow(clippy::too_many_arguments)]
fn capture_audio_loop<F>(
    factory: &dyn AudioSourceFactory,
    device_name: Option<&str>,
    control: &CaptureControl,
    run_id: u64,
    event_tx: &mpsc::UnboundedSender<(u64, PipelineEvent)>,
    ready_tx: Option<oneshot::Sender<Result<(), AudioError>>>,
    had_speech: &mut bool,
    mut on_samples_16k: F,
) -> Result<Instant, AudioError>
where
    F: FnMut(&[f32], &mut dyn FnMut()) -> bool,
{
    let mut source = match factory.open(device_name) {
        Ok(src) => src,
        Err(err) => {
            if let Some(tx) = ready_tx {
                let msg = err.to_string();
                let _ = tx.send(Err(err));
                return Err(AudioError::Capture(msg));
            }
            return Err(err);
        }
    };

    let sample_rate = source.sample_rate();
    let mut resampler = match MonoResampler::new(sample_rate, TARGET_SAMPLE_RATE) {
        Ok(r) => r,
        Err(err) => {
            if let Some(tx) = ready_tx {
                let msg = err.to_string();
                let _ = tx.send(Err(err));
                return Err(AudioError::Resample(msg));
            }
            return Err(err);
        }
    };

    if let Some(tx) = ready_tx {
        let _ = tx.send(Ok(()));
    }
    let _ = event_tx.send((run_id, PipelineEvent::CaptureStarted));

    let mut raw_buf = Vec::with_capacity(4096);
    let mut resampled_buf = Vec::with_capacity(2048);
    let mut disarmed = false;
    let mut stopped_at: Option<Instant> = None;
    let mut last_level_at = Instant::now()
        .checked_sub(AUDIO_LEVEL_EMIT_INTERVAL)
        .unwrap_or_else(Instant::now);

    loop {
        if let Some(err) = source.take_error() {
            if !disarmed {
                source.disarm();
            }
            return Err(AudioError::Capture(err));
        }

        let (cancelled, stopped) = control.poll_signal();
        if cancelled {
            if !disarmed {
                source.disarm();
            }
            return Ok(Instant::now());
        }

        if stopped {
            let stop_ts = stopped_at.unwrap_or_else(Instant::now);
            if !disarmed {
                source.disarm();
            }
            let mut keep_flushing = true;
            raw_buf.clear();
            if source.drain_into(&mut raw_buf) > 0 {
                let rms = effective_rms(source.latest_rms(), &raw_buf);
                maybe_emit_level_and_vad(run_id, rms, had_speech, &mut last_level_at, event_tx);
                resampled_buf.clear();
                resampler.push(&raw_buf, &mut resampled_buf)?;
                if !resampled_buf.is_empty() {
                    let mut noop = || {};
                    keep_flushing = on_samples_16k(&resampled_buf, &mut noop);
                }
            }
            if keep_flushing {
                resampled_buf.clear();
                resampler.flush(&mut resampled_buf)?;
                if !resampled_buf.is_empty() {
                    let mut noop = || {};
                    let _ = on_samples_16k(&resampled_buf, &mut noop);
                }
            }
            return Ok(stop_ts);
        }

        raw_buf.clear();
        let drained = source.drain_into(&mut raw_buf);
        if drained > 0 {
            let rms = effective_rms(source.latest_rms(), &raw_buf);
            maybe_emit_level_and_vad(run_id, rms, had_speech, &mut last_level_at, event_tx);

            resampled_buf.clear();
            resampler.push(&raw_buf, &mut resampled_buf)?;
            if !resampled_buf.is_empty() {
                let mut disarm_hook = || {
                    if !disarmed {
                        source.disarm();
                        disarmed = true;
                        stopped_at.get_or_insert_with(Instant::now);
                    }
                };
                if !on_samples_16k(&resampled_buf, &mut disarm_hook) {
                    drop(disarm_hook);
                    if !disarmed {
                        source.disarm();
                    }
                    return Ok(stopped_at.unwrap_or_else(Instant::now));
                }
            }
        }

        if drained == 0 {
            let (cancelled, _) = control.wait_timeout(CAPTURE_POLL_INTERVAL);
            if cancelled {
                if !disarmed {
                    source.disarm();
                }
                return Ok(Instant::now());
            }
        }
    }
}

fn send_pcm_chunk(
    mut chunk: Bytes,
    audio_tx: &mpsc::Sender<Bytes>,
    control: &CaptureControl,
    disarm: &mut dyn FnMut(),
) -> bool {
    let mut disarmed = false;
    loop {
        if control.is_cancelled() {
            return false;
        }
        if !disarmed && control.is_stopped() {
            disarm();
            disarmed = true;
        }
        match audio_tx.try_send(chunk) {
            Ok(()) => return true,
            Err(mpsc::error::TrySendError::Closed(_)) => return false,
            Err(mpsc::error::TrySendError::Full(returned)) => {
                chunk = returned;
                if !disarmed {
                    let (cancelled, stopped) = control.wait_timeout(Duration::from_millis(5));
                    if cancelled {
                        return false;
                    }
                    if stopped {
                        disarm();
                        disarmed = true;
                    }
                } else if control.wait_cancel_timeout(Duration::from_millis(5)) {
                    return false;
                }
            }
        }
    }
}

fn effective_rms(reported_rms: f32, chunk: &[f32]) -> f32 {
    if reported_rms.is_finite() && reported_rms > 0.0 {
        reported_rms
    } else {
        rms_f32(chunk)
    }
}

fn maybe_emit_level_and_vad(
    run_id: u64,
    rms: f32,
    had_speech: &mut bool,
    last_level_at: &mut Instant,
    event_tx: &mpsc::UnboundedSender<(u64, PipelineEvent)>,
) {
    if !*had_speech && rms > SPEECH_VAD_THRESHOLD_RMS {
        *had_speech = true;
        let _ = event_tx.send((run_id, PipelineEvent::SpeechDetected));
    }

    let now = Instant::now();
    if now.duration_since(*last_level_at) >= AUDIO_LEVEL_EMIT_INTERVAL {
        *last_level_at = now;
        let _ = event_tx.send((run_id, PipelineEvent::AudioLevel(rms)));
    }
}

pub(super) struct TempAudioGuard {
    path: Option<PathBuf>,
}

impl TempAudioGuard {
    fn new(path: PathBuf) -> Self {
        Self { path: Some(path) }
    }

    pub(super) fn path(&self) -> &Path {
        self.path.as_deref().expect("TempAudioGuard path consumed")
    }

    pub(super) async fn remove_async(mut self) {
        if let Some(path) = self.path.take() {
            let _ = tokio::task::spawn_blocking(move || remove_file_with_retry(&path)).await;
        }
    }
}

impl Drop for TempAudioGuard {
    fn drop(&mut self) {
        if let Some(path) = self.path.take() {
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                handle.spawn_blocking(move || remove_file_with_retry(&path));
            } else {
                remove_file_with_retry(&path);
            }
        }
    }
}

/// Write a recording for upload: Ogg Opus when the provider accepts it (about a tenth of the WAV
/// size, which matters on slow uplinks), otherwise or if encoding fails 16-bit WAV.
pub(super) fn write_private_temp_recording(
    samples_16k: &[f32],
    ogg_opus: bool,
) -> Result<TempAudioGuard, AudioError> {
    if ogg_opus {
        match encode_ogg_opus_16k_mono(samples_16k) {
            Ok(ogg) => return write_private_temp_file(&ogg, "ogg"),
            Err(err) => tracing::warn!(error = %err, "Ogg Opus encoding failed; uploading WAV"),
        }
    }
    write_private_temp_wav(samples_16k)
}

pub(super) fn write_private_temp_wav(samples_16k: &[f32]) -> Result<TempAudioGuard, AudioError> {
    let wav_bytes = encode_wav_i16_bytes(samples_16k, TARGET_SAMPLE_RATE, TARGET_CHANNELS)?;
    write_private_temp_file(&wav_bytes, "wav")
}

/// Write `bytes` to a new owner-only temp file with extension `ext`, deleted when the guard drops.
fn write_private_temp_file(bytes: &[u8], ext: &str) -> Result<TempAudioGuard, AudioError> {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let pid = std::process::id();

    for _ in 0..8 {
        let seq = TEMP_AUDIO_SEQ.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("pulsescribe-rec-{pid}-{nanos}-{seq}.{ext}"));
        let mut opts = OpenOptions::new();
        opts.create_new(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        match opts.open(&path) {
            Ok(mut file) => {
                let guard = TempAudioGuard::new(path);
                file.write_all(bytes)?;
                file.flush()?;
                return Ok(guard);
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(AudioError::Io(err)),
        }
    }

    Err(AudioError::Io(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        "failed to allocate unique temporary audio path",
    )))
}
