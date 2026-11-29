//! Multi-format audio file decoding via `symphonia` and `symphonia-opus`
//! (OPUS, OGG/Vorbis, MP3/MP2/MP1, M4A/MP4/AAC/ALAC, WAV, FLAC, WebM/MKV, AIFF, CAF).

use std::fs::File;
use std::io::Cursor;
use std::path::Path;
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

use crate::{AudioBuffer, AudioError};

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
    decode_file(path)?.into_mono_16k()
}

fn decode_media_source(
    source: Box<dyn MediaSource>,
    extension_hint: Option<&str>,
) -> Result<AudioBuffer, AudioError> {
    let mss = MediaSourceStream::new(source, MediaSourceStreamOptions::default());

    let mut hint = Hint::new();
    if let Some(ext) = extension_hint {
        hint.with_extension(ext);
    }

    let mut format = symphonia::default::get_probe()
        .probe(
            &hint,
            mss,
            FormatOptions::default(),
            MetadataOptions::default(),
        )
        .map_err(|err| AudioError::Decode(format!("failed to probe audio container: {err}")))?;

    let (track_id, audio_params) = {
        let track = format
            .default_track(TrackType::Audio)
            .ok_or_else(|| AudioError::Decode("no supported audio track found".to_string()))?;
        let params = match &track.codec_params {
            Some(CodecParameters::Audio(audio)) => audio.clone(),
            _ => {
                return Err(AudioError::Decode(
                    "selected track has no audio codec parameters".to_string(),
                ));
            }
        };
        (track.id, params)
    };

    let mut decoder = codec_registry()
        .make_audio_decoder(&audio_params, &AudioDecoderOptions::default())
        .map_err(|err| AudioError::Decode(format!("unsupported audio codec: {err}")))?;

    let mut samples = Vec::new();
    let mut packet_buf = Vec::new();
    let mut sample_rate: Option<u32> = None;
    let mut channels: Option<u16> = None;

    while let Some(packet) = format
        .next_packet()
        .map_err(|err| AudioError::Decode(format!("failed reading audio packet: {err}")))?
    {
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

    #[test]
    fn decodes_ogg_opus_to_16k_mono() {
        let serial = 0x1234_5678u32;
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

        // 10 valid 20 ms Fullband mono CELT silence frames (TOC 0xF8 = config 31, mono, 1 frame).
        let audio_pkt: [u8; 3] = [0xF8, 0xFF, 0xFE];
        let packets: Vec<&[u8]> = vec![&audio_pkt; 10];

        let mut ogg_opus = Vec::new();
        ogg_opus.extend_from_slice(&build_ogg_page(0x02, 0, serial, 0, &[&opus_head]));
        ogg_opus.extend_from_slice(&build_ogg_page(0x00, 0, serial, 1, &[&opus_tags]));
        ogg_opus.extend_from_slice(&build_ogg_page(0x04, 960 * 10, serial, 2, &packets));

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
}
