//! Audio I/O, multi-format decoding, resampling, and DSP utilities for PulseScribe.
//!
//! All audio buffers in this crate use normalized `f32` samples in `[-1.0, 1.0]`,
//! interleaved by frame when `channels > 1`.

mod capture;
mod decode;
mod device;
mod level;
mod ogg_opus;
mod resample;
mod ring;
mod wav;

use thiserror::Error;

/// Canonical ASR sample rate used across PulseScribe.
pub const TARGET_SAMPLE_RATE: u32 = 16_000;

/// Canonical mono channel count.
pub const TARGET_CHANNELS: u16 = 1;

/// Temporary WAV filename written by CLI/recorder flows.
pub const TEMP_RECORDING_FILENAME: &str = "pulsescribe_recording.wav";

/// Errors returned by offline audio I/O, decoding, and DSP operations.
#[derive(Debug, Error)]
pub enum AudioError {
    #[error("audio I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("WAV error: {0}")]
    Wav(#[from] hound::Error),

    #[error("audio decode error: {0}")]
    Decode(String),

    #[error("audio encode error: {0}")]
    Encode(String),

    #[error("audio resample error: {0}")]
    Resample(String),

    #[error("invalid audio parameter: {0}")]
    InvalidParameter(String),

    #[error("audio input device not found: {0}")]
    DeviceNotFound(String),

    #[error("audio capture error: {0}")]
    Capture(String),

    #[error("audio contains no samples")]
    EmptyAudio,

    #[error("audio decoding cancelled")]
    Cancelled,

    #[error("audio exceeds maximum decoded size: {0}")]
    TooLarge(String),
}

/// Interleaved `f32` audio buffer with validated sample rate, channel count, and frame alignment.
#[derive(Debug, Clone, PartialEq)]
pub struct AudioBuffer {
    samples: Vec<f32>,
    sample_rate: u32,
    channels: u16,
}

impl AudioBuffer {
    /// Construct a validated interleaved audio buffer.
    pub fn new(samples: Vec<f32>, sample_rate: u32, channels: u16) -> Result<Self, AudioError> {
        validate_format(samples.len(), sample_rate, channels)?;
        Ok(Self {
            samples,
            sample_rate,
            channels,
        })
    }

    /// Interleaved `f32` samples in `[-1.0, 1.0]`.
    pub fn samples(&self) -> &[f32] {
        &self.samples
    }

    /// Sample rate in Hz (guaranteed `> 0`).
    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// Channel count (guaranteed `> 0`).
    pub fn channels(&self) -> u16 {
        self.channels
    }

    /// Number of multi-channel frames in this buffer.
    pub fn frame_count(&self) -> usize {
        self.samples.len() / usize::from(self.channels)
    }

    /// Duration in seconds.
    pub fn duration_secs(&self) -> f64 {
        self.frame_count() as f64 / f64::from(self.sample_rate)
    }
}

pub(crate) fn validate_format(
    sample_count: usize,
    sample_rate: u32,
    channels: u16,
) -> Result<(), AudioError> {
    if sample_rate == 0 {
        return Err(AudioError::InvalidParameter(
            "sample_rate must be greater than 0".to_string(),
        ));
    }
    if channels == 0 {
        return Err(AudioError::InvalidParameter(
            "channels must be greater than 0".to_string(),
        ));
    }
    let ch = usize::from(channels);
    if !sample_count.is_multiple_of(ch) {
        return Err(AudioError::InvalidParameter(format!(
            "sample count ({sample_count}) is not a multiple of channel count ({ch})"
        )));
    }
    Ok(())
}

pub use capture::{AudioRecorder, CaptureConfig, CaptureStream};
pub use decode::{
    decode_file_to_mono_16k, decode_file_to_mono_16k_cancellable, MAX_DECODED_AUDIO_SAMPLES_16K,
    SUPPORTED_AUDIO_EXTENSIONS,
};
pub use device::{list_input_devices, InputDeviceInfo};
pub use level::{f32_to_pcm16_le_into, rms_f32};
pub use ogg_opus::encode_ogg_opus_16k_mono;
pub use resample::MonoResampler;
pub use ring::AudioRingReader;
pub use wav::{encode_wav_i16_bytes, read_wav, write_wav_i16, WavI16StreamWriter};
