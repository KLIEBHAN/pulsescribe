//! Lock-free SPSC audio ring buffer for real-time capture.
//!
//! The producer (`AudioRingWriter`) is designed to run inside OS audio callbacks with zero
//! heap allocations and zero locks: it downmixes interleaved channels on the stack, updates an
//! atomic RMS level for overlays/VAD, and stops enqueueing once `disarm()` is called so a final
//! tail drain cannot race with incoming audio.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;

use ringbuf::traits::{Consumer, Producer, Split};
use ringbuf::{HeapCons, HeapProd, HeapRb};

use crate::AudioError;

const STACK_DOWNMIX_FRAMES: usize = 256;

struct SharedRingState {
    armed: AtomicBool,
    dropped_samples: AtomicU64,
    latest_rms_bits: AtomicU32,
}

impl SharedRingState {
    fn new() -> Self {
        Self {
            armed: AtomicBool::new(true),
            dropped_samples: AtomicU64::new(0),
            latest_rms_bits: AtomicU32::new(0.0_f32.to_bits()),
        }
    }

    #[inline]
    fn is_armed(&self) -> bool {
        self.armed.load(Ordering::Acquire)
    }

    #[inline]
    fn record_rms(&self, rms: f32) {
        let sanitized = if rms.is_finite() { rms } else { 0.0 };
        self.latest_rms_bits
            .store(sanitized.to_bits(), Ordering::Relaxed);
    }

    #[inline]
    fn latest_rms(&self) -> f32 {
        f32::from_bits(self.latest_rms_bits.load(Ordering::Relaxed))
    }

    #[inline]
    fn add_dropped(&self, count: usize) {
        if count > 0 {
            self.dropped_samples
                .fetch_add(count as u64, Ordering::Relaxed);
        }
    }
}

/// Real-time producer side of an audio capture ring buffer (zero allocations, lock-free).
pub(crate) struct AudioRingWriter {
    prod: HeapProd<f32>,
    channels: usize,
    shared: Arc<SharedRingState>,
}

impl AudioRingWriter {
    /// Convert interleaved samples of any audio format to `f32` and downmix to mono on the fly.
    pub(crate) fn push_interleaved_converted<T: Copy>(
        &mut self,
        samples: &[T],
        to_f32: impl Fn(T) -> f32,
    ) {
        if samples.is_empty() {
            return;
        }
        let armed = self.shared.is_armed();
        let mut mono_buf = [0.0_f32; STACK_DOWNMIX_FRAMES];
        let mut sum_sq = 0.0_f64;
        let mut total_frames = 0_usize;
        let inv_channels = 1.0 / self.channels as f32;

        let mut frames_iter = samples.chunks_exact(self.channels);
        loop {
            let mut count = 0;
            for slot in &mut mono_buf {
                let Some(frame) = frames_iter.next() else {
                    break;
                };
                let mono = if self.channels == 1 {
                    to_f32(frame[0])
                } else if self.channels == 2 {
                    (to_f32(frame[0]) + to_f32(frame[1])) * 0.5
                } else {
                    frame.iter().copied().map(&to_f32).sum::<f32>() * inv_channels
                };
                *slot = mono;
                if mono.is_finite() {
                    let v = f64::from(mono);
                    sum_sq += v * v;
                }
                count += 1;
            }
            if count == 0 {
                break;
            }
            total_frames += count;
            if armed {
                let written = self.prod.push_slice(&mono_buf[..count]);
                self.shared.add_dropped(count - written);
            }
        }

        if total_frames > 0 {
            self.shared
                .record_rms((sum_sq / total_frames as f64).sqrt() as f32);
        }
    }
}

/// Consumer side of an audio capture ring buffer yielding mono `f32` samples.
pub struct AudioRingReader {
    cons: HeapCons<f32>,
    shared: Arc<SharedRingState>,
}

impl AudioRingReader {
    /// Drain all currently buffered mono `f32` samples into `out`.
    pub fn drain_into(&mut self, out: &mut Vec<f32>) -> usize {
        let (first, second) = self.cons.as_slices();
        let total = first.len() + second.len();
        if total == 0 {
            return 0;
        }

        out.reserve(total);
        out.extend_from_slice(first);
        out.extend_from_slice(second);
        self.cons.skip(total);
        total
    }

    /// Stop enqueueing new callback samples while keeping already-buffered samples drainable.
    pub(crate) fn disarm(&self) {
        self.shared.armed.store(false, Ordering::Release);
    }

    /// Most recent callback RMS amplitude (`0.0..=1.0` for in-range audio).
    pub(crate) fn latest_rms(&self) -> f32 {
        self.shared.latest_rms()
    }

    /// Total mono samples dropped due to ring-buffer overflow.
    pub(crate) fn dropped_samples(&self) -> u64 {
        self.shared.dropped_samples.load(Ordering::Relaxed)
    }
}

/// Create a lock-free SPSC audio ring channel carrying mono `f32` samples.
pub(crate) fn audio_ring_channel(
    capacity_samples: usize,
    channels: u16,
) -> Result<(AudioRingWriter, AudioRingReader), AudioError> {
    if capacity_samples == 0 {
        return Err(AudioError::InvalidParameter(
            "ring buffer capacity must be greater than 0".to_string(),
        ));
    }
    if channels == 0 {
        return Err(AudioError::InvalidParameter(
            "channels must be greater than 0".to_string(),
        ));
    }

    let rb = HeapRb::<f32>::new(capacity_samples);
    let (prod, cons) = rb.split();
    let shared = Arc::new(SharedRingState::new());

    let writer = AudioRingWriter {
        prod,
        channels: usize::from(channels),
        shared: Arc::clone(&shared),
    };
    let reader = AudioRingReader { cons, shared };
    Ok((writer, reader))
}

#[cfg(test)]
mod tests {
    use std::thread;

    use super::*;

    #[test]
    fn stereo_push_downmixes_and_updates_rms() {
        let (mut writer, mut reader) = audio_ring_channel(64, 2).unwrap();
        let stereo = vec![0.2_f32, 0.6, -0.4, -0.4, 1.0, -1.0];
        writer.push_interleaved_converted(&stereo, |s| s);

        let mut drained = Vec::new();
        assert_eq!(reader.drain_into(&mut drained), 3);
        assert!((drained[0] - 0.4).abs() < 1e-6);
        assert!((drained[1] + 0.4).abs() < 1e-6);
        assert!(drained[2].abs() < 1e-6);

        let expected_rms = ((0.4_f32 * 0.4 + 0.4 * 0.4) / 3.0).sqrt();
        assert!((reader.latest_rms() - expected_rms).abs() < 1e-5);
        assert_eq!(reader.dropped_samples(), 0);
    }

    #[test]
    fn disarm_stops_new_samples_while_allowing_final_tail_drain() {
        let (mut writer, mut reader) = audio_ring_channel(16, 1).unwrap();
        writer.push_interleaved_converted(&[0.1, 0.2], |s| s);
        reader.disarm();
        writer.push_interleaved_converted(&[0.9, 0.9], |s| s);
        let mut out = Vec::new();
        assert_eq!(reader.drain_into(&mut out), 2);
        assert_eq!(out, vec![0.1, 0.2]);
    }

    #[test]
    fn overflow_counts_dropped_samples_and_converted_i16_scales_correctly() {
        let (mut writer, mut reader) = audio_ring_channel(4, 1).unwrap();
        writer.push_interleaved_converted(&[0_i16, i16::MAX, -i16::MAX, 0, 100, 200], |s| {
            f32::from(s) / f32::from(i16::MAX)
        });
        assert_eq!(reader.dropped_samples(), 2);

        let mut out = Vec::new();
        assert_eq!(reader.drain_into(&mut out), 4);
        assert_eq!(out[0], 0.0);
        assert!((out[1] - 1.0).abs() < 1e-4);
        assert!((out[2] + 1.0).abs() < 1e-4);
        assert_eq!(out[3], 0.0);
    }

    #[test]
    fn concurrent_spsc_transfer_preserves_sample_order_and_accounting() {
        const TOTAL: usize = 65_536;
        let (mut writer, mut reader) = audio_ring_channel(8192, 1).unwrap();

        let producer = thread::spawn(move || {
            let mut next = 0_usize;
            while next < TOTAL {
                let end = (next + 128).min(TOTAL);
                let chunk: Vec<f32> = (next..end).map(|i| i as f32).collect();
                writer.push_interleaved_converted(&chunk, |s| s);
                next = end;
                thread::yield_now();
            }
        });

        let mut collected = Vec::with_capacity(TOTAL);
        while collected.len() + (reader.dropped_samples() as usize) < TOTAL {
            if reader.drain_into(&mut collected) == 0 {
                thread::yield_now();
            }
        }
        producer.join().unwrap();
        reader.drain_into(&mut collected);

        assert_eq!(collected.len() + reader.dropped_samples() as usize, TOTAL);
        assert!(collected.windows(2).all(|w| w[1] > w[0]));
    }
}
