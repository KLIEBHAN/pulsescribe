//! Multi-format audio file decoding via `symphonia` and `symphonia-opus`
//! (OPUS, OGG/Vorbis, MP3/MP2/MP1, M4A/MP4/AAC/ALAC, WAV, FLAC, WebM/MKV, AIFF, CAF).

use std::fs::File;
use std::io::Cursor;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;

use symphonia::core::codecs::audio::AudioDecoderOptions;
use symphonia::core::codecs::registry::CodecRegistry;
use symphonia::core::codecs::CodecParameters;
use symphonia::core::common::Tier;
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, TrackType};
use symphonia::core::io::{MediaSource, MediaSourceStream, MediaSourceStreamOptions};
use symphonia::core::meta::MetadataOptions;
use symphonia_opus::OpusDecoder;

use crate::level::downmix_to_mono_into;
use crate::resample::MonoResampler;
use crate::{AudioBuffer, AudioError, TARGET_SAMPLE_RATE};

/// Maximum decoded 16 kHz mono sample count accepted by bounded file decoding (~2 hours, ~440 MiB).
pub const MAX_DECODED_AUDIO_SAMPLES_16K: usize = (TARGET_SAMPLE_RATE as usize) * 60 * 120;

/// File extensions supported by PulseScribe's audio decoder and file-transcription picker.
pub const SUPPORTED_AUDIO_EXTENSIONS: &[&str] = &[
    "opus", "ogg", "oga", "mp3", "mp2", "mp1", "m4a", "mp4", "aac", "wav", "flac", "webm", "mkv",
    "aiff", "aif", "caf",
];

/// Return `true` when `ext` (with or without a leading `.`) is a supported audio file extension.
pub fn is_supported_audio_extension(ext: &str) -> bool {
    let normalized = ext.trim().trim_start_matches('.').to_ascii_lowercase();
    SUPPORTED_AUDIO_EXTENSIONS.contains(&normalized.as_str())
}

fn codec_registry() -> &'static CodecRegistry {
    static REGISTRY: OnceLock<CodecRegistry> = OnceLock::new();
    REGISTRY.get_or_init(|| {
        let mut registry = CodecRegistry::new();
        symphonia::default::register_enabled_codecs(&mut registry);
        registry.register_audio_decoder_at_tier::<OpusDecoder>(Tier::Fallback);
        registry
    })
}

/// Decode an audio file on disk (OPUS, MP3, M4A/AAC/ALAC, OGG/Vorbis, WAV, FLAC, WebM, AIFF, CAF)
/// into interleaved `f32` PCM.
pub fn decode_file(path: &Path) -> Result<AudioBuffer, AudioError> {
    let file = File::open(path)?;
    let ext = path.extension().and_then(|e| e.to_str());
    decode_media_source(Box::new(file), ext)
}

/// Decode an in-memory audio container into interleaved `f32` PCM.
pub fn decode_bytes(
    bytes: Vec<u8>,
    extension_hint: Option<&str>,
) -> Result<AudioBuffer, AudioError> {
    decode_media_source(Box::new(Cursor::new(bytes)), extension_hint)
}

/// Decode any supported audio file directly into 16 kHz mono `f32` samples.
pub fn decode_file_to_mono_16k(path: &Path) -> Result<Vec<f32>, AudioError> {
    let never_cancel = AtomicBool::new(false);
    decode_file_to_mono_16k_cancellable(path, &never_cancel, MAX_DECODED_AUDIO_SAMPLES_16K)
}

/// Stream-decode any supported audio file directly into 16 kHz mono `f32` samples, downmixing and
/// resampling packet-by-packet while honoring cooperative cancellation and a hard sample budget.
pub fn decode_file_to_mono_16k_cancellable(
    path: &Path,
    cancel_flag: &AtomicBool,
    max_samples_16k: usize,
) -> Result<Vec<f32>, AudioError> {
    if cancel_flag.load(Ordering::Acquire) {
        return Err(AudioError::Cancelled);
    }
    let file = File::open(path)?;
    let ext = path.extension().and_then(|e| e.to_str());
    decode_media_source_to_mono_16k(Box::new(file), ext, cancel_flag, max_samples_16k)
}

/// Stream-decode an in-memory audio container directly into 16 kHz mono `f32` samples with
/// cooperative cancellation and a hard output sample budget.
pub fn decode_bytes_to_mono_16k_cancellable(
    bytes: Vec<u8>,
    extension_hint: Option<&str>,
    cancel_flag: &AtomicBool,
    max_samples_16k: usize,
) -> Result<Vec<f32>, AudioError> {
    if cancel_flag.load(Ordering::Acquire) {
        return Err(AudioError::Cancelled);
    }
    decode_media_source_to_mono_16k(
        Box::new(Cursor::new(bytes)),
        extension_hint,
        cancel_flag,
        max_samples_16k,
    )
}

fn select_audio_track_and_decoder(
    format: &dyn symphonia::core::formats::FormatReader,
) -> Result<(u32, Box<dyn symphonia::core::codecs::audio::AudioDecoder>), AudioError> {
    let track = format
        .default_track(TrackType::Audio)
        .ok_or_else(|| AudioError::Decode("no supported audio track found".to_string()))?;
    let audio_params = match &track.codec_params {
        Some(CodecParameters::Audio(audio)) => audio.clone(),
        _ => {
            return Err(AudioError::Decode(
                "selected track has no audio codec parameters".to_string(),
            ));
        }
    };
    let decoder = codec_registry()
        .make_audio_decoder(&audio_params, &AudioDecoderOptions::default())
        .map_err(|err| AudioError::Decode(format!("unsupported audio codec: {err}")))?;
    Ok((track.id, decoder))
}

fn probe_media_source(
    source: Box<dyn MediaSource>,
    extension_hint: Option<&str>,
) -> Result<Box<dyn symphonia::core::formats::FormatReader>, AudioError> {
    let mss = MediaSourceStream::new(source, MediaSourceStreamOptions::default());

    let mut hint = Hint::new();
    if let Some(ext) = extension_hint {
        hint.with_extension(ext);
    }

    symphonia::default::get_probe()
        .probe(
            &hint,
            mss,
            FormatOptions::default(),
            MetadataOptions::default(),
        )
        .map_err(|err| AudioError::Decode(format!("failed to probe audio container: {err}")))
}

fn decode_media_source(
    source: Box<dyn MediaSource>,
    extension_hint: Option<&str>,
) -> Result<AudioBuffer, AudioError> {
    let mut format = probe_media_source(source, extension_hint)?;
    let (mut track_id, mut decoder) = select_audio_track_and_decoder(format.as_ref())?;

    let mut samples = Vec::new();
    let mut packet_buf = Vec::new();
    let mut sample_rate: Option<u32> = None;
    let mut channels: Option<u16> = None;

    loop {
        let packet = match format.next_packet() {
            Ok(Some(packet)) => packet,
            Ok(None) => break,
            Err(SymphoniaError::ResetRequired) => {
                let (next_track_id, next_decoder) =
                    select_audio_track_and_decoder(format.as_ref())?;
                track_id = next_track_id;
                decoder = next_decoder;
                continue;
            }
            Err(SymphoniaError::IoError(err))
                if err.kind() == std::io::ErrorKind::UnexpectedEof =>
            {
                // WhatsApp and streamed Ogg Opus files commonly omit the final page EOS flag
                // (`0x04`), so Symphonia reports `UnexpectedEof` at clean end-of-stream.
                break;
            }
            Err(err) => {
                return Err(AudioError::Decode(format!(
                    "failed reading audio packet: {err}"
                )));
            }
        };

        if packet.track_id != track_id {
            continue;
        }

        let decoded = match decoder.decode(&packet) {
            Ok(decoded) => decoded,
            Err(SymphoniaError::DecodeError(msg)) => {
                tracing::warn!(%msg, "skipping corrupt audio frame during decode");
                continue;
            }
            Err(err) => {
                return Err(AudioError::Decode(format!(
                    "failed decoding audio packet: {err}"
                )));
            }
        };

        if decoded.is_empty() {
            continue;
        }

        let spec = decoded.spec();
        let pkt_rate = spec.rate();
        let pkt_channels = u16::try_from(spec.channels().count()).map_err(|_| {
            AudioError::Decode(format!(
                "unsupported channel count: {}",
                spec.channels().count()
            ))
        })?;
        if pkt_rate == 0 || pkt_channels == 0 {
            return Err(AudioError::Decode(format!(
                "decoded packet has invalid audio spec: rate={pkt_rate}, channels={pkt_channels}"
            )));
        }

        match (sample_rate, channels) {
            (None, None) => {
                sample_rate = Some(pkt_rate);
                channels = Some(pkt_channels);
            }
            (Some(r), Some(c)) if r == pkt_rate && c == pkt_channels => {}
            (Some(r), Some(c)) => {
                return Err(AudioError::Decode(format!(
                    "mid-stream format change ({r} Hz/{c} ch -> {pkt_rate} Hz/{pkt_channels} ch) is not supported"
                )));
            }
            _ => unreachable!(),
        }

        packet_buf.clear();
        decoded.copy_to_vec_interleaved(&mut packet_buf);
        samples.extend_from_slice(&packet_buf);
    }

    let (Some(sample_rate), Some(channels)) = (sample_rate, channels) else {
        return Err(AudioError::EmptyAudio);
    };
    if samples.is_empty() {
        return Err(AudioError::EmptyAudio);
    }

    AudioBuffer::new(samples, sample_rate, channels)
}

fn push_bounded_16k(
    out: &mut Vec<f32>,
    chunk: &[f32],
    max_samples_16k: usize,
) -> Result<(), AudioError> {
    if out.len().saturating_add(chunk.len()) > max_samples_16k {
        let max_mins = (max_samples_16k as f64 / f64::from(TARGET_SAMPLE_RATE)) / 60.0;
        return Err(AudioError::TooLarge(format!(
            "audio exceeds the {max_mins:.0}-minute decoding limit"
        )));
    }
    out.extend_from_slice(chunk);
    Ok(())
}

fn decode_media_source_to_mono_16k(
    source: Box<dyn MediaSource>,
    extension_hint: Option<&str>,
    cancel_flag: &AtomicBool,
    max_samples_16k: usize,
) -> Result<Vec<f32>, AudioError> {
    let mut format = probe_media_source(source, extension_hint)?;
    let (mut track_id, mut decoder) = select_audio_track_and_decoder(format.as_ref())?;

    let mut out_16k = Vec::new();
    let mut packet_buf = Vec::new();
    let mut mono_buf = Vec::new();
    let mut resampled_buf = Vec::new();
    let mut resampler: Option<(u32, MonoResampler)> = None;

    loop {
        if cancel_flag.load(Ordering::Acquire) {
            return Err(AudioError::Cancelled);
        }

        let packet = match format.next_packet() {
            Ok(Some(packet)) => packet,
            Ok(None) => break,
            Err(SymphoniaError::ResetRequired) => {
                if let Some((_, mut active)) = resampler.take() {
                    resampled_buf.clear();
                    active.flush(&mut resampled_buf)?;
                    push_bounded_16k(&mut out_16k, &resampled_buf, max_samples_16k)?;
                }
                let (next_track_id, next_decoder) =
                    select_audio_track_and_decoder(format.as_ref())?;
                track_id = next_track_id;
                decoder = next_decoder;
                continue;
            }
            Err(SymphoniaError::IoError(err))
                if err.kind() == std::io::ErrorKind::UnexpectedEof =>
            {
                // WhatsApp and streamed Ogg Opus files commonly omit the final page EOS flag
                // (`0x04`), so Symphonia reports `UnexpectedEof` at clean end-of-stream.
                break;
            }
            Err(err) => {
                return Err(AudioError::Decode(format!(
                    "failed reading audio packet: {err}"
                )));
            }
        };

        if packet.track_id != track_id {
            continue;
        }

        let decoded = match decoder.decode(&packet) {
            Ok(decoded) => decoded,
            Err(SymphoniaError::DecodeError(msg)) => {
                tracing::warn!(%msg, "skipping corrupt audio frame during decode");
                continue;
            }
            Err(err) => {
                return Err(AudioError::Decode(format!(
                    "failed decoding audio packet: {err}"
                )));
            }
        };

        if decoded.is_empty() {
            continue;
        }

        let spec = decoded.spec();
        let pkt_rate = spec.rate();
        let pkt_channels = spec.channels().count();
        if pkt_rate == 0 || pkt_channels == 0 {
            return Err(AudioError::Decode(format!(
                "decoded packet has invalid audio spec: rate={pkt_rate}, channels={pkt_channels}"
            )));
        }

        packet_buf.clear();
        decoded.copy_to_vec_interleaved(&mut packet_buf);
        downmix_to_mono_into(&packet_buf, pkt_channels, &mut mono_buf)?;

        if pkt_rate == TARGET_SAMPLE_RATE {
            if let Some((_, mut active)) = resampler.take() {
                resampled_buf.clear();
                active.flush(&mut resampled_buf)?;
                push_bounded_16k(&mut out_16k, &resampled_buf, max_samples_16k)?;
            }
            push_bounded_16k(&mut out_16k, &mono_buf, max_samples_16k)?;
        } else {
            let needs_new_resampler = !matches!(resampler, Some((r, _)) if r == pkt_rate);
            if needs_new_resampler {
                if let Some((_, mut prev)) = resampler.take() {
                    resampled_buf.clear();
                    prev.flush(&mut resampled_buf)?;
                    push_bounded_16k(&mut out_16k, &resampled_buf, max_samples_16k)?;
                }
                resampler = Some((pkt_rate, MonoResampler::new(pkt_rate, TARGET_SAMPLE_RATE)?));
            }
            if let Some((_, active)) = resampler.as_mut() {
                resampled_buf.clear();
                active.push(&mono_buf, &mut resampled_buf)?;
                push_bounded_16k(&mut out_16k, &resampled_buf, max_samples_16k)?;
            }
        }
    }

    if cancel_flag.load(Ordering::Acquire) {
        return Err(AudioError::Cancelled);
    }

    if let Some((_, mut active)) = resampler.take() {
        resampled_buf.clear();
        active.flush(&mut resampled_buf)?;
        push_bounded_16k(&mut out_16k, &resampled_buf, max_samples_16k)?;
    }

    if out_16k.is_empty() {
        return Err(AudioError::EmptyAudio);
    }

    Ok(out_16k)
}

#[cfg(test)]
mod tests {
    use std::f32::consts::TAU;

    use super::*;
    use crate::wav::encode_wav_i16_bytes;
    use crate::TARGET_SAMPLE_RATE;

    #[test]
    fn decodes_stereo_48k_wav_to_16k_mono() {
        let from_rate = 48_000_u32;
        let frames = from_rate as usize / 2; // 0.5 s
        let mut stereo = Vec::with_capacity(frames * 2);
        for i in 0..frames {
            let v = 0.6 * (TAU * 440.0 * i as f32 / from_rate as f32).sin();
            stereo.push(v);
            stereo.push(v);
        }

        let wav_bytes = encode_wav_i16_bytes(&stereo, from_rate, 2).unwrap();
        // Probe without an extension hint to exercise content sniffing as well.
        let decoded = decode_bytes(wav_bytes.clone(), None).unwrap();
        assert_eq!(decoded.sample_rate(), from_rate);
        assert_eq!(decoded.channels(), 2);
        assert_eq!(decoded.frame_count(), frames);
        assert!((decoded.duration_secs() - 0.5).abs() < 1e-6);

        let mono_16k = decoded.into_mono_16k().unwrap();
        assert_eq!(mono_16k.len(), TARGET_SAMPLE_RATE as usize / 2);

        let level = crate::compute_level_f32(&mono_16k[500..7500]);
        let expected_rms = 0.6 * std::f32::consts::FRAC_1_SQRT_2;
        assert!(
            (level.rms - expected_rms).abs() < 1e-2,
            "unexpected decoded RMS: {} vs {}",
            level.rms,
            expected_rms
        );

        let path = std::env::temp_dir().join(format!(
            "pulsescribe_audio_decode_test_{}.wav",
            std::process::id()
        ));
        std::fs::write(&path, &wav_bytes).unwrap();
        let from_file = decode_file_to_mono_16k(&path).unwrap();
        let _ = std::fs::remove_file(&path);
        assert_eq!(from_file, mono_16k);
    }

    #[test]
    fn rejects_invalid_container_bytes() {
        let err = decode_bytes(b"not an audio file".to_vec(), Some("mp3")).unwrap_err();
        assert!(matches!(err, AudioError::Decode(_)));
    }

    #[test]
    fn supported_extension_check_is_case_insensitive_and_includes_opus() {
        assert!(is_supported_audio_extension("opus"));
        assert!(is_supported_audio_extension(".OPUS"));
        assert!(is_supported_audio_extension("mp3"));
        assert!(is_supported_audio_extension("m4a"));
        assert!(is_supported_audio_extension("webm"));
        assert!(is_supported_audio_extension("caf"));
        assert!(!is_supported_audio_extension("txt"));
        assert!(!is_supported_audio_extension(""));
    }

    fn ogg_crc(data: &[u8]) -> u32 {
        let mut crc: u32 = 0;
        for &byte in data {
            crc ^= u32::from(byte) << 24;
            for _ in 0..8 {
                if (crc & 0x8000_0000) != 0 {
                    crc = (crc << 1) ^ 0x04c1_1db7;
                } else {
                    crc <<= 1;
                }
            }
        }
        crc
    }

    fn build_ogg_page(
        header_type: u8,
        granule_pos: u64,
        serial: u32,
        page_seq: u32,
        packets: &[&[u8]],
    ) -> Vec<u8> {
        let mut segment_table = Vec::new();
        let mut payload_len = 0usize;
        for pkt in packets {
            payload_len += pkt.len();
            let mut rem = pkt.len();
            while rem >= 255 {
                segment_table.push(255u8);
                rem -= 255;
            }
            segment_table.push(rem as u8);
        }

        let mut page = Vec::with_capacity(27 + segment_table.len() + payload_len);
        page.extend_from_slice(b"OggS");
        page.push(0); // stream_structure_version
        page.push(header_type);
        page.extend_from_slice(&granule_pos.to_le_bytes());
        page.extend_from_slice(&serial.to_le_bytes());
        page.extend_from_slice(&page_seq.to_le_bytes());
        page.extend_from_slice(&0u32.to_le_bytes()); // CRC placeholder
        page.push(segment_table.len() as u8);
        page.extend_from_slice(&segment_table);
        for pkt in packets {
            page.extend_from_slice(pkt);
        }
        let crc = ogg_crc(&page);
        page[22..26].copy_from_slice(&crc.to_le_bytes());
        page
    }

    fn build_ogg_opus_stream(serial: u32, page_frame_counts: &[usize], set_eos: bool) -> Vec<u8> {
        // RFC 7845 OpusHead: version=1, channels=1, pre_skip=0, input_rate=48000, gain=0, map=0.
        let opus_head: [u8; 19] = [
            b'O', b'p', b'u', b's', b'H', b'e', b'a', b'd', //
            1, 1, 0, 0, //
            0x80, 0xBB, 0x00, 0x00, //
            0, 0, 0,
        ];
        // Minimal RFC 7845 OpusTags packet.
        let mut opus_tags = Vec::new();
        opus_tags.extend_from_slice(b"OpusTags");
        opus_tags.extend_from_slice(&4u32.to_le_bytes());
        opus_tags.extend_from_slice(b"test");
        opus_tags.extend_from_slice(&0u32.to_le_bytes());

        // Valid 20 ms Fullband mono CELT silence frame (TOC 0xF8 = config 31, mono, 1 frame).
        let audio_pkt: [u8; 3] = [0xF8, 0xFF, 0xFE];

        let mut stream = Vec::new();
        stream.extend_from_slice(&build_ogg_page(0x02, 0, serial, 0, &[&opus_head]));
        let tags_header_type = if page_frame_counts.is_empty() && set_eos {
            0x04
        } else {
            0x00
        };
        stream.extend_from_slice(&build_ogg_page(
            tags_header_type,
            0,
            serial,
            1,
            &[&opus_tags],
        ));

        let mut total_granule = 0u64;
        for (idx, &frame_count) in page_frame_counts.iter().enumerate() {
            total_granule += 960 * frame_count as u64;
            let is_last = idx + 1 == page_frame_counts.len();
            let header_type = if is_last && set_eos { 0x04 } else { 0x00 };
            let packets: Vec<&[u8]> = vec![&audio_pkt; frame_count];
            stream.extend_from_slice(&build_ogg_page(
                header_type,
                total_granule,
                serial,
                (idx + 2) as u32,
                &packets,
            ));
        }

        stream
    }

    #[test]
    fn decodes_ogg_opus_to_16k_mono() {
        let ogg_opus = build_ogg_opus_stream(0x1234_5678, &[10], true);

        let decoded = decode_bytes(ogg_opus.clone(), Some("opus")).unwrap();
        assert_eq!(decoded.sample_rate(), 48_000);
        assert_eq!(decoded.channels(), 1);
        assert_eq!(decoded.frame_count(), 960 * 10);

        let mono_16k = decoded.into_mono_16k().unwrap();
        // 200 ms at 16 kHz = 3200 samples.
        assert!((mono_16k.len() as isize - 3200).abs() <= 64);

        // Also verify probing without extension hint.
        let sniffed = decode_bytes(ogg_opus, None).unwrap();
        assert_eq!(sniffed.sample_rate(), 48_000);
        assert_eq!(sniffed.frame_count(), 960 * 10);
    }

    fn build_single_link_ogg_opus(serial: u32, frame_count: usize) -> Vec<u8> {
        build_ogg_opus_stream(serial, &[frame_count], true)
    }

    #[test]
    fn decodes_chained_ogg_opus_links_preserving_both_links() {
        let mut chained = build_single_link_ogg_opus(0x1111_1111, 5);
        chained.extend_from_slice(&build_single_link_ogg_opus(0x2222_2222, 7));

        let decoded = decode_bytes(chained.clone(), Some("opus")).unwrap();
        assert_eq!(decoded.sample_rate(), 48_000);
        assert_eq!(decoded.frame_count(), 960 * 12);

        let never_cancel = AtomicBool::new(false);
        let mono_16k = decode_bytes_to_mono_16k_cancellable(
            chained,
            Some("opus"),
            &never_cancel,
            MAX_DECODED_AUDIO_SAMPLES_16K,
        )
        .unwrap();
        // 12 * 20 ms = 240 ms at 16 kHz = 3840 samples.
        assert!((mono_16k.len() as isize - 3840).abs() <= 96);
    }

    #[test]
    fn cancellable_decode_honors_cancel_flag_and_sample_budget() {
        let ogg_opus = build_single_link_ogg_opus(0x3333_3333, 10);

        let cancelled = AtomicBool::new(true);
        let err = decode_bytes_to_mono_16k_cancellable(
            ogg_opus.clone(),
            Some("opus"),
            &cancelled,
            MAX_DECODED_AUDIO_SAMPLES_16K,
        )
        .unwrap_err();
        assert!(matches!(err, AudioError::Cancelled));

        let never_cancel = AtomicBool::new(false);
        let too_large =
            decode_bytes_to_mono_16k_cancellable(ogg_opus, Some("opus"), &never_cancel, 100)
                .unwrap_err();
        assert!(matches!(too_large, AudioError::TooLarge(_)));
    }

    #[test]
    fn decodes_ogg_opus_without_eos_flag_like_whatsapp_voice_notes() {
        // Final audio page deliberately has header_type = 0x00 (no 0x04 EOS flag).
        let ogg_no_eos = build_ogg_opus_stream(0x4444_4444, &[8], false);

        let decoded = decode_bytes(ogg_no_eos.clone(), Some("opus")).unwrap();
        assert_eq!(decoded.sample_rate(), 48_000);
        assert_eq!(decoded.frame_count(), 960 * 8);

        let never_cancel = AtomicBool::new(false);
        let mono_16k = decode_bytes_to_mono_16k_cancellable(
            ogg_no_eos,
            Some("opus"),
            &never_cancel,
            MAX_DECODED_AUDIO_SAMPLES_16K,
        )
        .unwrap();
        // 8 * 20 ms = 160 ms at 16 kHz = 2560 samples.
        assert!((mono_16k.len() as isize - 2560).abs() <= 64);
    }

    #[test]
    fn decodes_multipage_ogg_file_without_eos_flag_from_disk() {
        struct TempFileGuard(std::path::PathBuf);
        impl Drop for TempFileGuard {
            fn drop(&mut self) {
                let _ = std::fs::remove_file(&self.0);
            }
        }

        // Three sequential audio pages (4 + 6 + 5 = 15 frames = 300 ms), none marked EOS (0x04).
        let ogg_no_eos = build_ogg_opus_stream(0x5555_5555, &[4, 6, 5], false);
        let path = std::env::temp_dir().join(format!(
            "pulsescribe_ogg_no_eos_test_{}.ogg",
            std::process::id()
        ));
        let _guard = TempFileGuard(path.clone());
        std::fs::write(&path, &ogg_no_eos).unwrap();

        let from_file = decode_file(&path).unwrap();
        assert_eq!(from_file.sample_rate(), 48_000);
        assert_eq!(from_file.channels(), 1);
        assert_eq!(from_file.frame_count(), 960 * 15);

        let from_file_16k = decode_file_to_mono_16k(&path).unwrap();
        // 15 * 20 ms = 300 ms at 16 kHz = 4800 samples.
        assert!((from_file_16k.len() as isize - 4800).abs() <= 64);

        // Also verify container sniffing without an extension hint.
        let sniffed = decode_bytes(ogg_no_eos, None).unwrap();
        assert_eq!(sniffed.frame_count(), 960 * 15);
    }

    #[test]
    fn rejects_empty_and_header_only_ogg_without_eos_flag() {
        let never_cancel = AtomicBool::new(false);

        // 1. Header-only (OpusHead + OpusTags, no audio pages, no 0x04 EOS flag):
        // Symphonia's Ogg probe expects at least one data page after headers.
        let ogg_header_only = build_ogg_opus_stream(0x6666_6666, &[], false);
        assert!(matches!(
            decode_bytes(ogg_header_only.clone(), Some("ogg")),
            Err(AudioError::Decode(_))
        ));
        assert!(matches!(
            decode_bytes_to_mono_16k_cancellable(
                ogg_header_only,
                Some("ogg"),
                &never_cancel,
                MAX_DECODED_AUDIO_SAMPLES_16K,
            ),
            Err(AudioError::Decode(_))
        ));

        // 2. Audio page whose packet cannot decode any samples (invalid Opus code-3 with 0 frames)
        // and no 0x04 EOS flag: probe succeeds and `next_packet()` exits via `UnexpectedEof`,
        // which must still report `AudioError::EmptyAudio` rather than succeeding with empty output.
        let mut ogg_zero_audio = build_ogg_opus_stream(0x7777_7777, &[], false);
        ogg_zero_audio.extend_from_slice(&build_ogg_page(
            0x00,
            0,
            0x7777_7777,
            2,
            &[&[0x03, 0x00]],
        ));
        let err = decode_bytes(ogg_zero_audio.clone(), Some("ogg")).unwrap_err();
        assert!(
            matches!(err, AudioError::EmptyAudio),
            "expected EmptyAudio, got {err:?}"
        );

        let err_16k = decode_bytes_to_mono_16k_cancellable(
            ogg_zero_audio,
            Some("ogg"),
            &never_cancel,
            MAX_DECODED_AUDIO_SAMPLES_16K,
        )
        .unwrap_err();
        assert!(
            matches!(err_16k, AudioError::EmptyAudio),
            "expected EmptyAudio, got {err_16k:?}"
        );
    }
}
