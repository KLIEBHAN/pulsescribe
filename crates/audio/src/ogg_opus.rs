//! Ogg Opus encoding (RFC 7845) of 16 kHz mono recordings for compact cloud uploads.
//!
//! VoIP Opus at 24 kbit/s is about 11x smaller than 16-bit WAV and transcribes the same, which
//! matters on slow uplinks. The muxer writes one logical stream, puts each header packet on its
//! own page, and never splits an audio packet across pages (so no page needs a continuation flag).

use opus_rs::{Application, OpusEncoder};

use crate::level::f32_to_i16_sample;
use crate::{AudioError, TARGET_SAMPLE_RATE};

const BITRATE_BPS: i32 = 24_000;
/// 20 ms at 16 kHz.
const FRAME_SAMPLES: usize = 320;
/// Ogg Opus granule positions count 48 kHz samples whatever the input rate.
const GRANULE_PER_SAMPLE: u64 = 48_000 / TARGET_SAMPLE_RATE as u64;
/// libopus' recommended packet buffer; a 20 ms packet at 24 kbit/s needs about 60 bytes.
const MAX_PACKET_BYTES: usize = 4000;
/// Each file holds a single logical stream, so a fixed serial number is enough.
const STREAM_SERIAL: u32 = 0x5053_4F50;
const VENDOR: &[u8] = b"PulseScribe (opus-rs)";
const MAX_PAGE_SEGMENTS: usize = 255;
const PAGE_BOS: u8 = 0x02;
const PAGE_EOS: u8 = 0x04;

/// Encode 16 kHz mono `f32` samples as an in-memory Ogg Opus file (mono, 20 ms VoIP frames,
/// 24 kbit/s VBR). The last page's granule position trims the zero padding, so decoders return
/// exactly the input duration.
pub fn encode_ogg_opus_16k_mono(samples_16k: &[f32]) -> Result<Vec<u8>, AudioError> {
    if samples_16k.is_empty() {
        return Err(AudioError::EmptyAudio);
    }
    let mut encoder =
        OpusEncoder::new(TARGET_SAMPLE_RATE as i32, 1, Application::Voip).map_err(encode_error)?;
    encoder.bitrate_bps = BITRATE_BPS;
    let lookahead = encoder.lookahead();
    let pre_skip = u16::try_from(lookahead as u64 * GRANULE_PER_SAMPLE)
        .map_err(|_| encode_error("encoder lookahead exceeds the OpusHead pre-skip field"))?;

    // 24 kbit/s is 0.19 bytes per input sample; a quarter byte leaves room for page headers.
    let mut ogg = OggWriter::with_capacity(samples_16k.len() / 4);
    ogg.add_packet(&opus_head(pre_skip));
    ogg.flush_page(PAGE_BOS, 0);
    ogg.add_packet(&opus_tags());
    ogg.flush_page(0, 0);

    // Encode past the input by the lookahead so its last samples leave the encoder.
    let frame_count = (samples_16k.len() + lookahead).div_ceil(FRAME_SAMPLES);
    let mut chunks = samples_16k.chunks(FRAME_SAMPLES);
    let mut pcm = [0_i16; FRAME_SAMPLES];
    let mut packet = [0_u8; MAX_PACKET_BYTES];
    let mut granule = 0_u64;
    for _ in 0..frame_count {
        pcm.fill(0);
        for (dst, &src) in pcm.iter_mut().zip(chunks.next().unwrap_or_default()) {
            *dst = f32_to_i16_sample(src);
        }
        let len = encoder
            .encode_i16(&pcm, FRAME_SAMPLES, &mut packet)
            .map_err(encode_error)?;
        if !ogg.fits(len) {
            ogg.flush_page(0, granule);
        }
        ogg.add_packet(&packet[..len]);
        granule += FRAME_SAMPLES as u64 * GRANULE_PER_SAMPLE;
    }
    let end_granule = u64::from(pre_skip) + samples_16k.len() as u64 * GRANULE_PER_SAMPLE;
    ogg.flush_page(PAGE_EOS, end_granule);
    Ok(ogg.out)
}

fn encode_error(detail: &str) -> AudioError {
    AudioError::Encode(format!("Opus: {detail}"))
}

fn opus_head(pre_skip: u16) -> [u8; 19] {
    let mut head = [0_u8; 19];
    head[..8].copy_from_slice(b"OpusHead");
    head[8] = 1; // version
    head[9] = 1; // channel count
    head[10..12].copy_from_slice(&pre_skip.to_le_bytes());
    head[12..16].copy_from_slice(&TARGET_SAMPLE_RATE.to_le_bytes());
    // Output gain 0 dB and channel mapping family 0 stay zero.
    head
}

fn opus_tags() -> Vec<u8> {
    let mut tags = Vec::with_capacity(16 + VENDOR.len());
    tags.extend_from_slice(b"OpusTags");
    tags.extend_from_slice(&(VENDOR.len() as u32).to_le_bytes());
    tags.extend_from_slice(VENDOR);
    tags.extend_from_slice(&0_u32.to_le_bytes()); // user comment count
    tags
}

/// Single-stream Ogg page writer; packets are added whole and pages flushed explicitly.
struct OggWriter {
    out: Vec<u8>,
    sequence: u32,
    lacing: Vec<u8>,
    body: Vec<u8>,
}

impl OggWriter {
    fn with_capacity(bytes: usize) -> Self {
        Self {
            out: Vec::with_capacity(bytes),
            sequence: 0,
            lacing: Vec::with_capacity(MAX_PAGE_SEGMENTS),
            body: Vec::new(),
        }
    }

    /// Whether a packet of `len` bytes (`len / 255 + 1` lacing values) still fits the page.
    fn fits(&self, len: usize) -> bool {
        self.lacing.len() + len / 255 < MAX_PAGE_SEGMENTS
    }

    fn add_packet(&mut self, packet: &[u8]) {
        self.lacing
            .extend(std::iter::repeat_n(255, packet.len() / 255));
        self.lacing.push((packet.len() % 255) as u8);
        self.body.extend_from_slice(packet);
    }

    fn flush_page(&mut self, header_type: u8, granule: u64) {
        let start = self.out.len();
        self.out.extend_from_slice(b"OggS");
        self.out.push(0); // stream structure version
        self.out.push(header_type);
        self.out.extend_from_slice(&granule.to_le_bytes());
        self.out.extend_from_slice(&STREAM_SERIAL.to_le_bytes());
        self.out.extend_from_slice(&self.sequence.to_le_bytes());
        self.out.extend_from_slice(&[0; 4]); // CRC, filled in below
        self.out.push(self.lacing.len() as u8);
        self.out.append(&mut self.lacing);
        self.out.append(&mut self.body);
        let crc = ogg_crc(&self.out[start..]);
        self.out[start + 22..start + 26].copy_from_slice(&crc.to_le_bytes());
        self.sequence += 1;
    }
}

/// Ogg page checksum: CRC-32, polynomial 0x04C11DB7, initial value 0, no reflection, no final XOR.
fn ogg_crc(data: &[u8]) -> u32 {
    data.iter().fold(0, |crc, &byte| {
        let mut crc = crc ^ (u32::from(byte) << 24);
        for _ in 0..8 {
            crc = if crc & 0x8000_0000 != 0 {
                (crc << 1) ^ 0x04C1_1DB7
            } else {
                crc << 1
            };
        }
        crc
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decode::decode_bytes;

    struct Page {
        header_type: u8,
        granule: u64,
        serial: u32,
        sequence: u32,
        packets: Vec<Vec<u8>>,
    }

    /// Split an Ogg file into pages, checking each CRC and that no packet spans pages.
    fn parse_pages(mut bytes: &[u8]) -> Vec<Page> {
        let mut pages = Vec::new();
        while !bytes.is_empty() {
            assert_eq!(&bytes[..4], b"OggS");
            assert_eq!(bytes[4], 0, "stream structure version");
            let segments = usize::from(bytes[26]);
            let lacing = &bytes[27..27 + segments];
            let header_len = 27 + segments;
            let page_len = header_len + lacing.iter().map(|&v| usize::from(v)).sum::<usize>();
            let mut zeroed = bytes[..page_len].to_vec();
            zeroed[22..26].fill(0);
            let crc = u32::from_le_bytes(bytes[22..26].try_into().unwrap());
            assert_eq!(ogg_crc(&zeroed), crc, "page CRC");
            assert_ne!(lacing.last(), Some(&255), "packet continues on next page");

            let mut packets = Vec::new();
            let mut packet = Vec::new();
            let mut offset = header_len;
            for &value in lacing {
                packet.extend_from_slice(&bytes[offset..offset + usize::from(value)]);
                offset += usize::from(value);
                if value < 255 {
                    packets.push(std::mem::take(&mut packet));
                }
            }
            pages.push(Page {
                header_type: bytes[5],
                granule: u64::from_le_bytes(bytes[6..14].try_into().unwrap()),
                serial: u32::from_le_bytes(bytes[14..18].try_into().unwrap()),
                sequence: u32::from_le_bytes(bytes[18..22].try_into().unwrap()),
                packets,
            });
            bytes = &bytes[page_len..];
        }
        pages
    }

    /// Deterministic speech-like test signal: a gliding harmonic tone with a syllable envelope.
    fn speech_like(samples: usize) -> Vec<f32> {
        (0..samples)
            .map(|i| {
                let t = i as f32 / TARGET_SAMPLE_RATE as f32;
                let pitch = 140.0 + 40.0 * (t * 1.3).sin();
                let envelope = (t * std::f32::consts::TAU * 4.0).sin().abs();
                let tone: f32 = (1..=5)
                    .map(|h| (t * pitch * h as f32 * std::f32::consts::TAU).sin() / h as f32)
                    .sum();
                0.2 * envelope * tone
            })
            .collect()
    }

    #[test]
    fn ogg_crc_matches_reference_check_value() {
        // CRC-32/CKSUM check value 0x765E7680 without its final XOR.
        assert_eq!(ogg_crc(b"123456789"), 0x89A1_897F);
        assert_eq!(ogg_crc(b""), 0);
    }

    #[test]
    fn encodes_single_stream_with_rfc7845_headers_and_trimmed_end() {
        let samples = speech_like(TARGET_SAMPLE_RATE as usize * 12 + 123);
        let ogg = encode_ogg_opus_16k_mono(&samples).unwrap();
        let pages = parse_pages(&ogg);

        // 12 s of 20 ms packets needs several audio pages.
        assert!(pages.len() >= 5, "pages: {}", pages.len());
        for (index, page) in pages.iter().enumerate() {
            assert_eq!(page.serial, STREAM_SERIAL);
            assert_eq!(page.sequence, index as u32);
            let expected_flags = match index {
                0 => PAGE_BOS,
                i if i + 1 == pages.len() => PAGE_EOS,
                _ => 0,
            };
            assert_eq!(page.header_type, expected_flags, "page {index} flags");
        }

        let [head] = pages[0].packets.as_slice() else {
            panic!("OpusHead page must hold exactly one packet");
        };
        assert_eq!(head.len(), 19);
        assert_eq!(&head[..8], b"OpusHead");
        assert_eq!(head[8], 1, "version");
        assert_eq!(head[9], 1, "channel count");
        let pre_skip = u16::from_le_bytes([head[10], head[11]]);
        assert_eq!(pre_skip, 312, "lookahead of 104 samples at 16 kHz");
        assert_eq!(&head[12..16], &16_000_u32.to_le_bytes(), "input rate");
        assert_eq!(&head[16..19], &[0, 0, 0], "gain and mapping family");
        assert_eq!(pages[0].granule, 0);

        let [tags] = pages[1].packets.as_slice() else {
            panic!("OpusTags page must hold exactly one packet");
        };
        assert!(tags.len() >= 16);
        assert_eq!(&tags[..8], b"OpusTags");
        let vendor_len = u32::from_le_bytes(tags[8..12].try_into().unwrap()) as usize;
        assert_eq!(tags.len(), 16 + vendor_len);
        assert_eq!(
            &tags[12 + vendor_len..],
            &0_u32.to_le_bytes(),
            "comment count"
        );
        assert_eq!(pages[1].granule, 0);

        let audio_pages = &pages[2..];
        let mut packets = 0_u64;
        for page in audio_pages {
            assert!(!page.packets.is_empty());
            packets += page.packets.len() as u64;
            for packet in &page.packets {
                // RFC 6716 TOC byte: mono, one frame per packet, 20 ms frame duration.
                let config = usize::from(packet[0] >> 3);
                let frame_us = match config {
                    0..=11 => [10_000, 20_000, 40_000, 60_000][config % 4],
                    12..=15 => [10_000, 20_000][config % 2],
                    _ => [2_500, 5_000, 10_000, 20_000][config % 4],
                };
                assert_eq!(frame_us, 20_000, "TOC config {config}");
                assert_eq!(packet[0] & 0x07, 0, "mono, single frame");
            }
            if page.header_type != PAGE_EOS {
                assert_eq!(page.granule, packets * 960);
            }
        }
        let last = audio_pages.last().unwrap();
        assert_eq!(last.granule, u64::from(pre_skip) + samples.len() as u64 * 3);
        assert!(
            last.granule <= packets * 960,
            "end trim within decoded audio"
        );
        assert!(
            audio_pages[audio_pages.len() - 2].granule <= last.granule,
            "granules never decrease"
        );
    }

    #[test]
    fn ogg_opus_decodes_to_original_duration() {
        let samples = speech_like(TARGET_SAMPLE_RATE as usize * 3 + 77);
        let ogg = encode_ogg_opus_16k_mono(&samples).unwrap();
        assert!(
            ogg.len() * 10 < samples.len() * 2,
            "Ogg Opus is >10x smaller than WAV"
        );

        let decoded = decode_bytes(ogg, Some("ogg")).unwrap();
        assert_eq!(decoded.channels(), 1);
        assert_eq!(decoded.sample_rate(), 48_000);
        let expected = samples.len() * 3;
        assert!(
            decoded.frame_count().abs_diff(expected) <= 960,
            "decoded {} samples at 48 kHz, expected {expected}",
            decoded.frame_count()
        );
        assert!(
            crate::level::rms_f32(decoded.samples()) > 0.02,
            "audio survives"
        );
    }

    #[test]
    fn empty_input_is_rejected() {
        assert!(matches!(
            encode_ogg_opus_16k_mono(&[]),
            Err(AudioError::EmptyAudio)
        ));
    }
}
