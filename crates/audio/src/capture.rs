//! Live microphone capture and `AudioRecorder` via `cpal`.

use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use cpal::traits::{DeviceTrait, StreamTrait};
use cpal::{
    BufferSize, ErrorKind, FromSample, Sample, SampleFormat, SizedSample, Stream, StreamConfig,
    I24, U24,
};

use crate::device::{
    build_stream_config, preferred_device_from_env, resolve_input_device, windows_audio_blocksize,
    InputDeviceInfo, ResolvedInputDevice,
};
use crate::ring::{audio_ring_channel, AudioRingReader, AudioRingWriter};
use crate::wav::write_wav_i16;
use crate::{AudioBuffer, AudioError};

const DEFAULT_RING_BUFFER_SECONDS: f32 = 5.0;
const MIN_RING_CAPACITY_SAMPLES: usize = 1024;
const MAX_RING_CAPACITY_SAMPLES: usize = 12_000_000; // ~48 MiB cap (4 B per f32 sample)
const MAX_INITIAL_RECORDING_CAPACITY: usize = 480_000; // 10 s at 48 kHz; grows dynamically
const DRAIN_POLL_INTERVAL: Duration = Duration::from_millis(10);

/// Configuration for opening a live `CaptureStream` or `AudioRecorder`.
#[derive(Debug, Clone, Default)]
pub struct CaptureConfig {
    /// Exact preferred input device name (falls back to OS default if unavailable).
    pub device_name: Option<String>,
}

impl CaptureConfig {
    /// Build a capture configuration picking up `PULSESCRIBE_INPUT_DEVICE` from the environment.
    pub fn from_env() -> Self {
        Self {
            device_name: preferred_device_from_env(),
        }
    }
}

fn ring_capacity_samples(sample_rate: u32) -> usize {
    let scaled = (f64::from(sample_rate) * f64::from(DEFAULT_RING_BUFFER_SECONDS)).ceil();
    scaled.clamp(
        MIN_RING_CAPACITY_SAMPLES as f64,
        MAX_RING_CAPACITY_SAMPLES as f64,
    ) as usize
}

/// Active `cpal` input stream connected to a lock-free mono `AudioRingReader`.
pub struct CaptureStream {
    stream: Stream,
    device: InputDeviceInfo,
    sample_rate: u32,
    reader: AudioRingReader,
    stream_error: Arc<Mutex<Option<String>>>,
    xrun_count: Arc<AtomicU64>,
}

impl CaptureStream {
    /// Open and start a live microphone capture stream with one automatic device reprobe on failure.
    pub fn open(config: CaptureConfig) -> Result<Self, AudioError> {
        let auto_device = config.device_name.is_none();
        let resolved = resolve_input_device(config.device_name.as_deref())?;

        match open_stream_for_device(&resolved) {
            Ok(stream) => Ok(stream),
            Err(first_err) if auto_device => {
                let Ok(refreshed) = resolve_input_device(None) else {
                    return Err(first_err);
                };
                if same_resolved_target(&resolved.info, &refreshed.info) {
                    return Err(first_err);
                }
                tracing::info!(
                    previous = %resolved.info.name,
                    refreshed = %refreshed.info.name,
                    "input stream open failed; retrying after device reprobe"
                );
                open_stream_for_device(&refreshed)
            }
            Err(err) => Err(err),
        }
    }

    pub fn device(&self) -> &InputDeviceInfo {
        &self.device
    }

    /// Native hardware sample rate in Hz.
    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// Access the lock-free consumer to drain captured mono `f32` samples.
    pub fn reader_mut(&mut self) -> &mut AudioRingReader {
        &mut self.reader
    }

    /// Stop buffering incoming samples so a final tail drain does not race with incoming audio.
    pub fn disarm(&mut self) {
        self.reader.disarm();
    }

    pub fn latest_rms(&self) -> f32 {
        self.reader.latest_rms()
    }

    /// Return and clear the first fatal runtime stream error reported by `cpal`, if any.
    pub fn take_stream_error(&self) -> Option<String> {
        self.stream_error
            .lock()
            .ok()
            .and_then(|mut guard| guard.take())
    }

    /// Split into the running stream handle (drop to stop capture) and the consumer reader.
    fn split(self) -> (StreamHandle, AudioRingReader) {
        let handle = StreamHandle {
            stream: self.stream,
            sample_rate: self.sample_rate,
            stream_error: self.stream_error,
            xrun_count: self.xrun_count,
        };
        (handle, self.reader)
    }
}

struct StreamHandle {
    stream: Stream,
    sample_rate: u32,
    stream_error: Arc<Mutex<Option<String>>>,
    xrun_count: Arc<AtomicU64>,
}

impl StreamHandle {
    fn stop(self) -> (Option<String>, u64) {
        let pause_err = self.stream.pause().err().map(|e| e.to_string());
        drop(self.stream);
        let cb_err = self
            .stream_error
            .lock()
            .ok()
            .and_then(|mut guard| guard.take());
        let xruns = self.xrun_count.load(Ordering::Relaxed);
        (cb_err.or(pause_err), xruns)
    }
}

fn same_resolved_target(a: &InputDeviceInfo, b: &InputDeviceInfo) -> bool {
    a.id == b.id
        && a.name == b.name
        && a.default_sample_rate == b.default_sample_rate
        && a.default_channels == b.default_channels
}

fn open_stream_for_device(resolved: &ResolvedInputDevice) -> Result<CaptureStream, AudioError> {
    let sample_rate = resolved.config.sample_rate();
    let sample_format = resolved.config.sample_format();
    let requested_blocksize =
        cfg!(target_os = "windows").then(|| windows_audio_blocksize(sample_rate));
    let stream_cfg = build_stream_config(&resolved.config, requested_blocksize);

    match build_and_play(resolved, stream_cfg, sample_format) {
        Ok(capture) => Ok(capture),
        Err(err) if stream_cfg.buffer_size != BufferSize::Default => {
            tracing::debug!(
                device = %resolved.info.name,
                %err,
                "fixed buffer size rejected by driver; falling back to default buffer size"
            );
            let fallback_cfg = StreamConfig {
                buffer_size: BufferSize::Default,
                ..stream_cfg
            };
            build_and_play(resolved, fallback_cfg, sample_format)
        }
        Err(err) => Err(err),
    }
}

fn build_and_play(
    resolved: &ResolvedInputDevice,
    stream_cfg: StreamConfig,
    sample_format: SampleFormat,
) -> Result<CaptureStream, AudioError> {
    let sample_rate = stream_cfg.sample_rate;
    let channels = stream_cfg.channels;
    let capacity = ring_capacity_samples(sample_rate);
    let (writer, reader) = audio_ring_channel(capacity, channels)?;
    let stream_error = Arc::new(Mutex::new(None));
    let xrun_count = Arc::new(AtomicU64::new(0));

    macro_rules! build_converted {
        ($sample_ty:ty) => {
            build_converted_input_stream::<$sample_ty>(
                &resolved.device,
                stream_cfg,
                writer,
                Arc::clone(&stream_error),
                Arc::clone(&xrun_count),
            )
        };
    }

    let stream = match sample_format {
        SampleFormat::F32 => build_converted!(f32),
        SampleFormat::I16 => build_converted!(i16),
        SampleFormat::I32 => build_converted!(i32),
        SampleFormat::U16 => build_converted!(u16),
        SampleFormat::I8 => build_converted!(i8),
        SampleFormat::U8 => build_converted!(u8),
        SampleFormat::I24 => build_converted!(I24),
        SampleFormat::U24 => build_converted!(U24),
        SampleFormat::F64 => build_converted!(f64),
        SampleFormat::I64 => build_converted!(i64),
        SampleFormat::U32 => build_converted!(u32),
        SampleFormat::U64 => build_converted!(u64),
        other => {
            return Err(AudioError::Capture(format!(
                "unsupported cpal sample format: {other:?}"
            )));
        }
    }
    .map_err(|err| AudioError::Capture(format!("failed to build input stream: {err}")))?;

    stream
        .play()
        .map_err(|err| AudioError::Capture(format!("failed to start input stream: {err}")))?;

    tracing::info!(
        device = %resolved.info.name,
        sample_rate,
        channels,
        ?sample_format,
        "audio input stream started"
    );

    Ok(CaptureStream {
        stream,
        device: resolved.info.clone(),
        sample_rate,
        reader,
        stream_error,
        xrun_count,
    })
}

fn build_converted_input_stream<T>(
    device: &cpal::Device,
    config: StreamConfig,
    mut writer: AudioRingWriter,
    stream_error: Arc<Mutex<Option<String>>>,
    xrun_count: Arc<AtomicU64>,
) -> Result<Stream, cpal::Error>
where
    T: SizedSample,
    f32: FromSample<T>,
{
    device.build_input_stream(
        config,
        move |data: &[T], _: &cpal::InputCallbackInfo| {
            writer.push_interleaved_converted(data, f32::from_sample);
        },
        make_error_callback(stream_error, xrun_count),
        None,
    )
}

/// Returns `true` for CPAL stream notifications that do not terminate audio delivery.
fn is_recoverable_stream_error(kind: ErrorKind) -> bool {
    matches!(
        kind,
        ErrorKind::Xrun | ErrorKind::DeviceChanged | ErrorKind::RealtimeDenied
    )
}

fn record_stream_error(
    err: &cpal::Error,
    stream_error: &Mutex<Option<String>>,
    xrun_count: &AtomicU64,
) {
    let kind = err.kind();
    if is_recoverable_stream_error(kind) {
        if kind == ErrorKind::Xrun {
            xrun_count.fetch_add(1, Ordering::Relaxed);
        }
        tracing::debug!(%err, ?kind, "recoverable audio input stream notification");
        return;
    }

    tracing::warn!(%err, ?kind, "fatal audio input stream error");
    if let Ok(mut guard) = stream_error.try_lock() {
        if guard.is_none() {
            *guard = Some(err.to_string());
        }
    }
}

fn make_error_callback(
    stream_error: Arc<Mutex<Option<String>>>,
    xrun_count: Arc<AtomicU64>,
) -> impl FnMut(cpal::Error) + Send + 'static {
    move |err| record_stream_error(&err, &stream_error, &xrun_count)
}

struct StopSignal {
    stopped: Mutex<bool>,
    condvar: Condvar,
}

impl StopSignal {
    fn new() -> Self {
        Self {
            stopped: Mutex::new(false),
            condvar: Condvar::new(),
        }
    }

    fn signal(&self) {
        if let Ok(mut stopped) = self.stopped.lock() {
            *stopped = true;
            self.condvar.notify_all();
        }
    }

    /// Wait up to `timeout`; returns `true` once stop has been requested.
    fn wait_timeout(&self, timeout: Duration) -> bool {
        let Ok(guard) = self.stopped.lock() else {
            return true;
        };
        if *guard {
            return true;
        }
        self.condvar
            .wait_timeout(guard, timeout)
            .map(|(guard, _)| *guard)
            .unwrap_or(true)
    }
}

fn run_drain_loop(
    mut reader: AudioRingReader,
    stop: Arc<StopSignal>,
    initial_capacity: usize,
) -> (Vec<f32>, u64) {
    let mut recorded = Vec::with_capacity(initial_capacity);
    loop {
        reader.drain_into(&mut recorded);
        if stop.wait_timeout(DRAIN_POLL_INTERVAL) {
            break;
        }
    }
    reader.drain_into(&mut recorded);
    (recorded, reader.dropped_samples())
}

struct ActiveRecording {
    handle: StreamHandle,
    stop_signal: Arc<StopSignal>,
    drain_thread: JoinHandle<(Vec<f32>, u64)>,
}

/// High-level microphone recorder backed by `CaptureStream`.
///
/// Captures mono `f32` audio on a lock-free ring buffer drained by a dedicated thread so
/// arbitrarily long recordings never overflow the real-time callback buffer.
pub struct AudioRecorder {
    config: CaptureConfig,
    active: Option<ActiveRecording>,
}

impl AudioRecorder {
    /// Create a recorder with an explicit `CaptureConfig`.
    pub fn new(config: CaptureConfig) -> Self {
        Self {
            config,
            active: None,
        }
    }

    /// Create a recorder configured from `PULSESCRIBE_INPUT_DEVICE`.
    pub fn from_env() -> Self {
        Self::new(CaptureConfig::from_env())
    }

    /// Start capturing audio from the resolved input device.
    pub fn start(&mut self) -> Result<InputDeviceInfo, AudioError> {
        if self.active.is_some() {
            return Err(AudioError::Capture(
                "recording is already active".to_string(),
            ));
        }

        let capture = CaptureStream::open(self.config.clone())?;
        let device = capture.device().clone();
        let initial_cap = (capture.sample_rate() as usize)
            .saturating_mul(10)
            .min(MAX_INITIAL_RECORDING_CAPACITY);

        let (handle, reader) = capture.split();
        let stop_signal = Arc::new(StopSignal::new());
        let thread_stop = Arc::clone(&stop_signal);

        let drain_thread = match thread::Builder::new()
            .name("pulsescribe-audio-drain".to_string())
            .spawn(move || run_drain_loop(reader, thread_stop, initial_cap))
        {
            Ok(thread) => thread,
            Err(err) => {
                let _ = handle.stop();
                return Err(AudioError::Io(err));
            }
        };

        self.active = Some(ActiveRecording {
            handle,
            stop_signal,
            drain_thread,
        });
        Ok(device)
    }

    /// Stop recording, drain all remaining samples, and return a validated mono `AudioBuffer`.
    ///
    /// If the microphone failed, the audio captured until then is returned with the error.
    pub fn stop(&mut self) -> Result<(AudioBuffer, Option<AudioError>), AudioError> {
        let active = self
            .active
            .take()
            .ok_or_else(|| AudioError::Capture("no active recording".to_string()))?;

        let sample_rate = active.handle.sample_rate;
        let (stream_err, xruns) = active.handle.stop();
        active.stop_signal.signal();

        let (samples, dropped) = active
            .drain_thread
            .join()
            .map_err(|_| AudioError::Capture("audio drain thread panicked".to_string()))?;

        if dropped > 0 || xruns > 0 {
            tracing::warn!(
                dropped_samples = dropped,
                xrun_notifications = xruns,
                "audio discontinuities observed during recording"
            );
        }
        finish_recording(samples, sample_rate, stream_err)
    }

    /// Stop recording and write the captured mono audio as a 16-bit PCM WAV file.
    ///
    /// Returns the same as [`Self::stop`].
    pub fn stop_to_wav(
        &mut self,
        output_path: &Path,
    ) -> Result<(AudioBuffer, Option<AudioError>), AudioError> {
        let (buffer, interruption) = self.stop()?;
        write_wav_i16(
            output_path,
            buffer.samples(),
            buffer.sample_rate(),
            buffer.channels(),
        )?;
        Ok((buffer, interruption))
    }
}

fn finish_recording(
    samples: Vec<f32>,
    sample_rate: u32,
    stream_err: Option<String>,
) -> Result<(AudioBuffer, Option<AudioError>), AudioError> {
    let interruption = stream_err.map(AudioError::Capture);
    if samples.is_empty() {
        return Err(interruption.unwrap_or(AudioError::EmptyAudio));
    }
    Ok((AudioBuffer::new(samples, sample_rate, 1)?, interruption))
}

impl Drop for AudioRecorder {
    fn drop(&mut self) {
        if let Some(active) = self.active.take() {
            let _ = active.handle.stop();
            active.stop_signal.signal();
            let _ = active.drain_thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_microphone_failure_keeps_the_audio_recorded_before_it() {
        let failure = || Some("device unplugged".to_string());

        let (buffer, interruption) = finish_recording(vec![0.1; 160], 16_000, failure()).unwrap();
        assert_eq!(buffer.samples().len(), 160);
        assert!(matches!(interruption, Some(AudioError::Capture(_))));

        let (_, interruption) = finish_recording(vec![0.1; 160], 16_000, None).unwrap();
        assert!(interruption.is_none());

        assert!(matches!(
            finish_recording(Vec::new(), 16_000, failure()),
            Err(AudioError::Capture(_))
        ));
        assert!(matches!(
            finish_recording(Vec::new(), 16_000, None),
            Err(AudioError::EmptyAudio)
        ));
    }

    #[test]
    fn ring_capacity_clamps_to_bounds() {
        assert_eq!(ring_capacity_samples(100), MIN_RING_CAPACITY_SAMPLES);
        assert_eq!(ring_capacity_samples(48_000), 240_000);
        assert_eq!(ring_capacity_samples(u32::MAX), MAX_RING_CAPACITY_SAMPLES);
    }

    #[test]
    fn drain_loop_collects_all_samples_and_exits_promptly_on_stop() {
        let (mut writer, reader) = audio_ring_channel(4096, 1).unwrap();
        let stop = Arc::new(StopSignal::new());
        let drain_stop = Arc::clone(&stop);

        let drain_handle = thread::spawn(move || run_drain_loop(reader, drain_stop, 1024));

        let expected: Vec<f32> = (0..2048).map(|i| i as f32 * 0.0001).collect();
        for chunk in expected.chunks(64) {
            writer.push_interleaved_converted(chunk, |s| s);
        }
        drop(writer);
        stop.signal();

        let (recorded, dropped) = drain_handle.join().unwrap();
        assert_eq!(dropped, 0);
        assert_eq!(recorded, expected);
    }

    #[test]
    fn recoverable_stream_notifications_do_not_become_fatal_session_errors() {
        let stream_error = Mutex::new(None);
        let xrun_count = AtomicU64::new(0);

        record_stream_error(
            &cpal::Error::new(ErrorKind::Xrun),
            &stream_error,
            &xrun_count,
        );
        record_stream_error(
            &cpal::Error::new(ErrorKind::DeviceChanged),
            &stream_error,
            &xrun_count,
        );
        record_stream_error(
            &cpal::Error::new(ErrorKind::RealtimeDenied),
            &stream_error,
            &xrun_count,
        );

        assert_eq!(xrun_count.load(Ordering::Relaxed), 1);
        assert!(stream_error.lock().unwrap().is_none());

        record_stream_error(
            &cpal::Error::new(ErrorKind::DeviceNotAvailable),
            &stream_error,
            &xrun_count,
        );
        assert!(stream_error.lock().unwrap().is_some());
    }
}
