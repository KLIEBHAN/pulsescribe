//! Audio level measurement, channel downmixing, and PCM16 conversion helpers.
//!
//! Designed for zero-allocation reuse in hot audio-capture paths.

use crate::AudioError;

/// Root-mean-square amplitude of normalized `f32` samples (`0.0..=1.0` for in-range signals).
///
/// Non-finite samples are treated as `0.0` so a single corrupt sample never poisons
/// downstream visualization or VAD thresholds.
pub fn rms_f32(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }

    let mut sum_sq = 0.0_f64;
    for &sample in samples {
        if !sample.is_finite() {
            continue;
        }
        let v = f64::from(sample);
        sum_sq += v * v;
    }

    (sum_sq / samples.len() as f64).sqrt() as f32
}

/// Convert a single normalized `f32` sample (`[-1.0, 1.0]`) to signed 16-bit PCM.
///
/// Non-finite values map to `0`; out-of-range values clamp symmetrically to `[-32767, 32767]`.
#[inline]
pub(crate) fn f32_to_i16_sample(sample: f32) -> i16 {
    if !sample.is_finite() {
        return 0;
    }
    (sample.clamp(-1.0, 1.0) * f32::from(i16::MAX)).round() as i16
}

/// Convert `f32` samples into little-endian `linear16` bytes, clearing and reusing `out`.
pub fn f32_to_pcm16_le_into(samples: &[f32], out: &mut Vec<u8>) {
    out.clear();
    out.reserve(samples.len() * 2);
    for &sample in samples {
        out.extend_from_slice(&f32_to_i16_sample(sample).to_le_bytes());
    }
}

/// Downmix interleaved `f32` audio to mono by averaging channels per frame, clearing `out`.
pub(crate) fn downmix_to_mono_into(
    interleaved: &[f32],
    channels: usize,
    out: &mut Vec<f32>,
) -> Result<(), AudioError> {
    if channels == 0 {
        return Err(AudioError::InvalidParameter(
            "channels must be greater than 0".to_string(),
        ));
    }
    if !interleaved.len().is_multiple_of(channels) {
        return Err(AudioError::InvalidParameter(format!(
            "interleaved length ({}) is not a multiple of channels ({channels})",
            interleaved.len()
        )));
    }

    out.clear();
    match channels {
        1 => out.extend_from_slice(interleaved),
        2 => {
            out.reserve(interleaved.len() / 2);
            for &[l, r] in interleaved.as_chunks::<2>().0 {
                out.push((l + r) * 0.5);
            }
        }
        _ => {
            let inv = 1.0 / channels as f32;
            out.reserve(interleaved.len() / channels);
            for frame in interleaved.chunks_exact(channels) {
                let sum: f32 = frame.iter().copied().sum();
                out.push(sum * inv);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::f32::consts::TAU;

    use super::*;

    #[test]
    fn full_scale_sine_has_expected_rms() {
        let samples: Vec<f32> = (0..1600)
            .map(|i| (TAU * 400.0 * i as f32 / 16_000.0).sin())
            .collect();
        let expected_rms = std::f32::consts::FRAC_1_SQRT_2;
        assert!((rms_f32(&samples) - expected_rms).abs() < 1e-3);
        assert_eq!(rms_f32(&[]), 0.0);
    }

    #[test]
    fn non_finite_and_out_of_range_samples_are_handled_safely() {
        let rms = rms_f32(&[f32::NAN, f32::INFINITY, 0.5, -0.5]);
        assert!((rms - (0.5_f32 / 4.0).sqrt()).abs() < 1e-6);

        assert_eq!(f32_to_i16_sample(f32::NAN), 0);
        assert_eq!(f32_to_i16_sample(f32::NEG_INFINITY), 0);
        assert_eq!(f32_to_i16_sample(2.0), i16::MAX);
        assert_eq!(f32_to_i16_sample(-2.0), -i16::MAX);

        let mut bytes = vec![1, 2, 3];
        f32_to_pcm16_le_into(&[0.0, 1.0, -1.0], &mut bytes);
        assert_eq!(
            bytes,
            [
                0_i16.to_le_bytes(),
                i16::MAX.to_le_bytes(),
                (-i16::MAX).to_le_bytes(),
            ]
            .concat()
        );
    }

    #[test]
    fn downmix_handles_stereo_and_multichannel() {
        let stereo = vec![1.0, -1.0, 0.25, 0.75];
        let mut mono = vec![99.0];
        downmix_to_mono_into(&stereo, 2, &mut mono).unwrap();
        assert_eq!(mono, vec![0.0, 0.5]);

        let tri = vec![0.3, 0.6, 0.9, -0.3, 0.0, 0.3];
        downmix_to_mono_into(&tri, 3, &mut mono).unwrap();
        assert_eq!(mono.len(), 2);
        assert!((mono[0] - 0.6).abs() < 1e-6);
        assert!(mono[1].abs() < 1e-6);

        assert!(matches!(
            downmix_to_mono_into(&[0.0; 3], 2, &mut mono),
            Err(AudioError::InvalidParameter(_))
        ));
    }
}
