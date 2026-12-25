//! License-clean 48 kHz runtime MP3 decoder and Bevy audio asset pipeline.
//!
//! Uses `nanomp3` (`MIT OR Apache-2.0`, `#![forbid(unsafe_code)]`) instead of
//! `bevy/mp3` (`symphonia`, `MPL-2.0`). Enforces 48 kHz output, parses
//! Xing/Info/LAME `ENC_DELAY` and `ENC_PADDING` tags for gapless playback,
//! bounds input bytes and decoded PCM sample counts to prevent OOM bombs, and
//! rejects malformed streams with typed errors and zero panics.

use bevy::{
    asset::{AssetLoader, AsyncReadExt, LoadContext, io::Reader},
    audio::{AddAudioSource, ChannelCount, SampleRate, Source},
    prelude::*,
};
use std::{fmt, sync::Arc, time::Duration};

/// Required playback sample rate for runtime MP3 assets (48 kHz).
pub const REQUIRED_SAMPLE_RATE_HZ: u32 = crate::sound::SFX_RATE_HZ;

/// Hard upper bound on encoded `.mp3` asset byte size (16 MiB).
pub const MAX_MP3_INPUT_BYTES: usize = 16 * 1024 * 1024;

/// Hard upper bound on decoded interleaved `f32` samples (6 min of 48 kHz stereo ≈ 131.8 MiB).
pub const MAX_DECODED_SAMPLES: usize = REQUIRED_SAMPLE_RATE_HZ as usize * 2 * 360;

/// Standard MPEG-1 Layer III synthesis filterbank delay (samples per channel),
/// matching `nanomp3` / `minimp3_ex` / LAME gapless convention.
pub const MP3_DECODER_DELAY_SAMPLES: u16 = 529;

/// Bounded chunk size for streaming reads inside [`Mp3Loader`].
const READ_CHUNK_BYTES: usize = 16 * 1024;

/// Cap upfront `Vec` pre-allocation so a crafted VBR frame count cannot trigger
/// a huge speculative allocation before decoding verifies the stream.
const MAX_INITIAL_CAPACITY_SAMPLES: usize = REQUIRED_SAMPLE_RATE_HZ as usize * 2 * 10;

const MONO_CHANNELS: ChannelCount = match ChannelCount::new(1) {
    Some(count) => count,
    None => unreachable!(),
};

const STEREO_CHANNELS: ChannelCount = match ChannelCount::new(2) {
    Some(count) => count,
    None => unreachable!(),
};

const REQUIRED_SAMPLE_RATE: SampleRate = match SampleRate::new(REQUIRED_SAMPLE_RATE_HZ) {
    Some(rate) => rate,
    None => unreachable!(),
};

/// Gapless trim metadata parsed from a Xing/Info/LAME VBR header frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GaplessInfo {
    /// Audio frame count declared by the Xing/Info header, if present.
    pub frame_count: Option<u32>,
    /// Leading encoder delay (`ENC_DELAY`) in samples per channel.
    pub encoder_delay: u16,
    /// Trailing encoder padding (`ENC_PADDING`) in samples per channel.
    pub encoder_padding: u16,
}

/// Typed errors produced while loading or decoding an [`Mp3Clip`].
#[derive(Debug)]
pub enum Mp3Error {
    /// Underlying asset reader I/O failure.
    Io(std::io::Error),
    /// Encoded input buffer was empty.
    EmptyInput,
    /// Encoded input exceeded the configured byte ceiling.
    InputTooLarge { bytes: usize, max_bytes: usize },
    /// No valid MPEG audio frames were found in the buffer.
    NoValidFrames,
    /// Stream was not MPEG Layer III (MP3).
    UnsupportedLayer { layer: u8 },
    /// Stream sample rate did not match the required 48 kHz runtime rate.
    UnsupportedSampleRate { found_hz: u32, expected_hz: u32 },
    /// Sample rate, layer, or channel count changed mid-stream or trailed off
    /// into a corrupt/truncated frame.
    FormatChanged,
    /// A frame referenced bit-reservoir data not available from prior decoded frames.
    ReservoirUnavailable,
    /// Actual decoded MPEG audio frame count did not match the Xing/Info header.
    FrameCountMismatch { decoded: u64, declared: u32 },
    /// Final trimmed interleaved PCM sample count did not match the Xing/Info/LAME header.
    SampleCountMismatch { decoded: usize, expected: usize },
    /// Decoded PCM sample count exceeded the configured ceiling (OOM guard).
    DecodedTooLarge { samples: usize, max_samples: usize },
    /// Decoder emitted a non-finite (`NaN` / `Inf`) sample.
    NonFiniteSample,
    /// Stream decoded to zero PCM samples (e.g., tag-only or fully trimmed).
    EmptyAudio,
}

impl fmt::Display for Mp3Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(err) => write!(f, "MP3 I/O error: {err}"),
            Self::EmptyInput => f.write_str("MP3 input is empty"),
            Self::InputTooLarge { bytes, max_bytes } => {
                write!(f, "MP3 input size {bytes} bytes exceeds limit {max_bytes}")
            }
            Self::NoValidFrames => f.write_str("MP3 stream contains no valid MPEG frames"),
            Self::UnsupportedLayer { layer } => {
                write!(f, "unsupported MPEG audio layer {layer}; expected Layer 3")
            }
            Self::UnsupportedSampleRate {
                found_hz,
                expected_hz,
            } => write!(
                f,
                "unsupported MP3 sample rate {found_hz} Hz; expected {expected_hz} Hz"
            ),
            Self::FormatChanged => {
                f.write_str("MP3 stream changed format mid-stream or ended with a corrupt frame")
            }
            Self::ReservoirUnavailable => {
                f.write_str("MP3 frame depends on unavailable bit-reservoir data")
            }
            Self::FrameCountMismatch { decoded, declared } => write!(
                f,
                "decoded MP3 frame count {decoded} does not match Xing/Info header count {declared}"
            ),
            Self::SampleCountMismatch { decoded, expected } => write!(
                f,
                "trimmed MP3 sample count {decoded} does not match expected {expected} from Xing/Info/LAME header"
            ),
            Self::DecodedTooLarge {
                samples,
                max_samples,
            } => write!(
                f,
                "decoded MP3 sample count {samples} exceeds limit {max_samples}"
            ),
            Self::NonFiniteSample => f.write_str("decoded MP3 contained non-finite PCM sample"),
            Self::EmptyAudio => f.write_str("MP3 stream decoded to zero audio samples"),
        }
    }
}

impl std::error::Error for Mp3Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(err) => Some(err),
            _ => None,
        }
    }
}

impl From<std::io::Error> for Mp3Error {
    fn from(err: std::io::Error) -> Self {
        Self::Io(err)
    }
}

/// Decoded 48 kHz mono or stereo PCM clip loaded from an `.mp3` asset.
#[derive(Asset, TypePath, Clone, Debug)]
pub struct Mp3Clip {
    samples: Arc<[f32]>,
    channels: ChannelCount,
    sample_rate: SampleRate,
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "gapless metadata retained for upcoming 48 kHz BGM/SFX asset callers"
        )
    )]
    gapless: Option<GaplessInfo>,
}

impl Mp3Clip {
    /// Decode a 48 kHz mono/stereo MP3 buffer with default memory limits.
    pub fn decode(bytes: &[u8]) -> Result<Self, Mp3Error> {
        Self::decode_with_limits(bytes, MAX_MP3_INPUT_BYTES, MAX_DECODED_SAMPLES)
    }

    /// Decode a 48 kHz mono/stereo MP3 buffer with explicit input-byte and
    /// decoded-sample ceilings.
    pub fn decode_with_limits(
        bytes: &[u8],
        max_input_bytes: usize,
        max_decoded_samples: usize,
    ) -> Result<Self, Mp3Error> {
        if bytes.is_empty() {
            return Err(Mp3Error::EmptyInput);
        }
        if bytes.len() > max_input_bytes {
            return Err(Mp3Error::InputTooLarge {
                bytes: bytes.len(),
                max_bytes: max_input_bytes,
            });
        }

        let first = nanomp3::frames(bytes)
            .next()
            .ok_or(Mp3Error::NoValidFrames)?;
        if first.layer != 3 {
            return Err(Mp3Error::UnsupportedLayer { layer: first.layer });
        }
        if first.sample_rate != REQUIRED_SAMPLE_RATE_HZ {
            return Err(Mp3Error::UnsupportedSampleRate {
                found_hz: first.sample_rate,
                expected_hz: REQUIRED_SAMPLE_RATE_HZ,
            });
        }
        let channels = map_channels(first.channels);
        let channel_count_usize = usize::from(channels.get());
        let channel_count = u64::from(channels.get());

        let vbr_tag = nanomp3::VbrTag::parse(first.data);
        let gapless = vbr_tag.and_then(|tag| {
            tag.encoder_delay_padding
                .map(|(encoder_delay, encoder_padding)| GaplessInfo {
                    frame_count: tag.frames,
                    encoder_delay,
                    encoder_padding,
                })
        });

        let mut declared_frames = None;
        let mut expected_interleaved = None;
        let mut start_skip_interleaved = 0_u64;
        let mut trim_end_interleaved = None;
        if let Some(tag) = vbr_tag
            && let Some(frame_count) = tag.frames
        {
            declared_frames = Some(frame_count);
            let total_per_channel = u64::from(frame_count).saturating_mul(first.samples as u64);
            let total_interleaved = total_per_channel.saturating_mul(channel_count);
            let (start_skip_per_ch, end_trim_per_ch) = match tag.encoder_delay_padding {
                Some((delay, padding)) => (
                    u64::from(delay) + u64::from(MP3_DECODER_DELAY_SAMPLES),
                    u64::from(padding).saturating_sub(u64::from(MP3_DECODER_DELAY_SAMPLES)),
                ),
                None => (0, 0),
            };
            let trimmed_per_channel =
                total_per_channel.saturating_sub(start_skip_per_ch.saturating_add(end_trim_per_ch));
            if trimmed_per_channel == 0 {
                return Err(Mp3Error::EmptyAudio);
            }
            if total_interleaved > max_decoded_samples as u64 {
                return Err(Mp3Error::DecodedTooLarge {
                    samples: usize::try_from(total_interleaved).unwrap_or(usize::MAX),
                    max_samples: max_decoded_samples,
                });
            }
            let interleaved = trimmed_per_channel.saturating_mul(channel_count);
            if interleaved > max_decoded_samples as u64 {
                return Err(Mp3Error::DecodedTooLarge {
                    samples: usize::try_from(interleaved).unwrap_or(usize::MAX),
                    max_samples: max_decoded_samples,
                });
            }
            start_skip_interleaved = start_skip_per_ch.saturating_mul(channel_count);
            trim_end_interleaved = Some(start_skip_interleaved.saturating_add(interleaved));
            expected_interleaved =
                Some(
                    usize::try_from(interleaved).map_err(|_| Mp3Error::DecodedTooLarge {
                        samples: usize::MAX,
                        max_samples: max_decoded_samples,
                    })?,
                );
        }

        let id3v2_end = nanomp3::id3v2_len(bytes).min(bytes.len());
        let stripped_end = id3v2_end
            .saturating_add(nanomp3::strip_tags(bytes).len())
            .min(bytes.len());
        let audio_start = if vbr_tag.is_some() {
            first.offset.saturating_add(first.data.len())
        } else {
            first.offset
        };
        let mut remaining = bytes.get(audio_start..stripped_end).unwrap_or(&[]);

        let initial_cap = expected_interleaved
            .unwrap_or(first.samples.saturating_mul(channel_count_usize))
            .min(max_decoded_samples)
            .min(MAX_INITIAL_CAPACITY_SAMPLES);
        let mut samples = Vec::with_capacity(initial_cap);

        let mut decoder = nanomp3::Decoder::new();
        let mut frame_pcm = [0.0_f32; nanomp3::MAX_SAMPLES_PER_FRAME];
        let mut decoded_audio_frames = 0_u64;
        let mut total_decoded_samples = 0_u64;

        while !remaining.is_empty() {
            let (consumed, result) = decoder.decode(remaining, &mut frame_pcm);
            if consumed == 0 || consumed > remaining.len() {
                return Err(Mp3Error::FormatChanged);
            }
            remaining = &remaining[consumed..];

            let info = match result {
                Ok(info) => info,
                Err(nanomp3::DecodeError::ReservoirUnavailable(info)) => {
                    if info.layer != 3
                        || info.sample_rate != REQUIRED_SAMPLE_RATE_HZ
                        || map_channels(info.channels) != channels
                    {
                        return Err(Mp3Error::FormatChanged);
                    }
                    return Err(Mp3Error::ReservoirUnavailable);
                }
                Err(_) => {
                    return Err(Mp3Error::FormatChanged);
                }
            };

            if info.layer != 3
                || info.sample_rate != REQUIRED_SAMPLE_RATE_HZ
                || map_channels(info.channels) != channels
            {
                return Err(Mp3Error::FormatChanged);
            }

            let frame_interleaved = info
                .samples_produced
                .checked_mul(channel_count_usize)
                .ok_or(Mp3Error::DecodedTooLarge {
                    samples: usize::MAX,
                    max_samples: max_decoded_samples,
                })?;
            if frame_interleaved > frame_pcm.len() {
                return Err(Mp3Error::FormatChanged);
            }

            let frame_start_sample = total_decoded_samples;
            let frame_end_sample = total_decoded_samples
                .checked_add(frame_interleaved as u64)
                .ok_or(Mp3Error::DecodedTooLarge {
                    samples: usize::MAX,
                    max_samples: max_decoded_samples,
                })?;
            if frame_end_sample > max_decoded_samples as u64 {
                return Err(Mp3Error::DecodedTooLarge {
                    samples: usize::try_from(frame_end_sample).unwrap_or(usize::MAX),
                    max_samples: max_decoded_samples,
                });
            }

            let decoded_slice = &frame_pcm[..frame_interleaved];
            if !decoded_slice.iter().all(|s| s.is_finite()) {
                return Err(Mp3Error::NonFiniteSample);
            }

            // Emit only the gapless-trimmed PCM window while still decoding and
            // validating every physical audio frame through end-of-stream.
            let emit_start_global = frame_start_sample.max(start_skip_interleaved);
            let emit_end_global = match trim_end_interleaved {
                Some(trim_end) => frame_end_sample.min(trim_end),
                None => frame_end_sample,
            };
            if emit_start_global < emit_end_global {
                let local_start = (emit_start_global - frame_start_sample) as usize;
                let local_end = (emit_end_global - frame_start_sample) as usize;
                samples.extend_from_slice(&decoded_slice[local_start..local_end]);
            }

            total_decoded_samples = frame_end_sample;
            decoded_audio_frames = decoded_audio_frames.saturating_add(1);
        }

        if let Some(declared) = declared_frames
            && decoded_audio_frames != u64::from(declared)
        {
            return Err(Mp3Error::FrameCountMismatch {
                decoded: decoded_audio_frames,
                declared,
            });
        }

        if let Some(expected) = expected_interleaved
            && samples.len() != expected
        {
            return Err(Mp3Error::SampleCountMismatch {
                decoded: samples.len(),
                expected,
            });
        }

        if samples.is_empty() {
            return Err(Mp3Error::EmptyAudio);
        }
        let aligned_len = samples.len() - (samples.len() % channel_count_usize);
        samples.truncate(aligned_len);
        if samples.is_empty() {
            return Err(Mp3Error::EmptyAudio);
        }

        Ok(Self {
            samples: samples.into(),
            channels,
            sample_rate: REQUIRED_SAMPLE_RATE,
            gapless,
        })
    }

    /// Interleaved `f32` PCM samples.
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "public Mp3Clip inspection API for upcoming 48 kHz audio callers"
        )
    )]
    pub fn samples(&self) -> &[f32] {
        &self.samples
    }

    /// Channel count (`1` for mono, `2` for stereo).
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "public Mp3Clip inspection API for upcoming 48 kHz audio callers"
        )
    )]
    pub fn channels(&self) -> u16 {
        self.channels.get()
    }

    /// Sample rate in Hz (always `48_000`).
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "public Mp3Clip inspection API for upcoming 48 kHz audio callers"
        )
    )]
    pub fn sample_rate_hz(&self) -> u32 {
        self.sample_rate.get()
    }

    /// Total frames (samples per channel) after gapless trimming.
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "public Mp3Clip inspection API for upcoming 48 kHz audio callers"
        )
    )]
    pub fn frame_count(&self) -> usize {
        self.samples.len() / usize::from(self.channels.get())
    }

    /// Total playback duration.
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "public Mp3Clip inspection API for upcoming 48 kHz audio callers"
        )
    )]
    pub fn duration(&self) -> Duration {
        Duration::from_secs_f64(self.frame_count() as f64 / f64::from(self.sample_rate.get()))
    }

    /// Parsed Xing/Info/LAME gapless metadata, when present in the source stream.
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "public Mp3Clip inspection API for upcoming 48 kHz audio callers"
        )
    )]
    pub fn gapless(&self) -> Option<GaplessInfo> {
        self.gapless
    }
}

/// Inspect the first valid MPEG Layer III frame for Xing/Info/LAME gapless tags.
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "public gapless tag inspection helper for upcoming 48 kHz audio callers"
    )
)]
pub fn parse_gapless_tag(bytes: &[u8]) -> Option<GaplessInfo> {
    let first = nanomp3::frames(bytes).next()?;
    if first.layer != 3 {
        return None;
    }
    let tag = nanomp3::VbrTag::parse(first.data)?;
    let (encoder_delay, encoder_padding) = tag.encoder_delay_padding?;
    Some(GaplessInfo {
        frame_count: tag.frames,
        encoder_delay,
        encoder_padding,
    })
}

fn map_channels(channels: nanomp3::Channels) -> ChannelCount {
    match channels {
        nanomp3::Channels::Mono => MONO_CHANNELS,
        nanomp3::Channels::Stereo => STEREO_CHANNELS,
    }
}

/// Streaming playback cursor over an [`Mp3Clip`]'s decoded `Arc<[f32]>` buffer.
#[derive(Clone, Debug)]
pub struct Mp3Decoder {
    samples: Arc<[f32]>,
    channels: ChannelCount,
    sample_rate: SampleRate,
    index: usize,
}

impl Decodable for Mp3Clip {
    type Decoder = Mp3Decoder;

    fn decoder(&self) -> Self::Decoder {
        Mp3Decoder {
            samples: Arc::clone(&self.samples),
            channels: self.channels,
            sample_rate: self.sample_rate,
            index: 0,
        }
    }
}

impl Iterator for Mp3Decoder {
    type Item = f32;

    fn next(&mut self) -> Option<Self::Item> {
        let sample = *self.samples.get(self.index)?;
        self.index += 1;
        Some(sample)
    }
}

impl Source for Mp3Decoder {
    fn current_span_len(&self) -> Option<usize> {
        None
    }

    fn channels(&self) -> ChannelCount {
        self.channels
    }

    fn sample_rate(&self) -> SampleRate {
        self.sample_rate
    }

    fn total_duration(&self) -> Option<Duration> {
        let frames = self.samples.len() / usize::from(self.channels.get());
        Some(Duration::from_secs_f64(
            frames as f64 / f64::from(self.sample_rate.get()),
        ))
    }
}

/// Bevy [`AssetLoader`] for 48 kHz `.mp3` files backed by `nanomp3`.
#[derive(Default, TypePath)]
pub struct Mp3Loader;

async fn read_bounded(reader: &mut dyn Reader, max_bytes: usize) -> Result<Vec<u8>, Mp3Error> {
    let mut bytes = Vec::new();
    let mut chunk = [0_u8; READ_CHUNK_BYTES];
    loop {
        let n = reader.read(&mut chunk).await?;
        if n == 0 {
            break;
        }
        let next_len = bytes.len().checked_add(n).ok_or(Mp3Error::InputTooLarge {
            bytes: usize::MAX,
            max_bytes,
        })?;
        if next_len > max_bytes {
            return Err(Mp3Error::InputTooLarge {
                bytes: next_len,
                max_bytes,
            });
        }
        bytes.extend_from_slice(&chunk[..n]);
    }
    Ok(bytes)
}

impl AssetLoader for Mp3Loader {
    type Asset = Mp3Clip;
    type Settings = ();
    type Error = Mp3Error;

    async fn load(
        &self,
        reader: &mut dyn Reader,
        _settings: &Self::Settings,
        _load_context: &mut LoadContext<'_>,
    ) -> Result<Self::Asset, Self::Error> {
        let bytes = read_bounded(reader, MAX_MP3_INPUT_BYTES).await?;
        Mp3Clip::decode(&bytes)
    }

    fn extensions(&self) -> &[&str] {
        &["mp3"]
    }
}

/// Register [`Mp3Clip`] as a Bevy audio source and [`Mp3Loader`] for `.mp3` assets.
pub fn register(app: &mut App) {
    app.add_audio_source::<Mp3Clip>()
        .init_asset_loader::<Mp3Loader>();
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Build a valid MPEG-1 Layer III (128 kbps, no CRC, no padding) frame.
    /// At 48 kHz a 128 kbps frame is 384 bytes (1152 samples/channel);
    /// at 44.1 kHz it is 417 bytes.
    fn mpeg1_l3_frame(sample_rate_hz: u32, stereo: bool) -> Vec<u8> {
        let (sr_bits, frame_bytes) = match sample_rate_hz {
            44_100 => (0b00_u8, 417_usize),
            48_000 => (0b01_u8, 384_usize),
            32_000 => (0b10_u8, 576_usize),
            other => panic!("unsupported test sample rate {other}"),
        };
        let channel_byte = if stereo { 0x00_u8 } else { 0xC0_u8 };
        let mut frame = vec![0_u8; frame_bytes];
        // 0xFF 0xFB = sync (11 bits) + MPEG-1 (11) + Layer III (01) + no CRC (1)
        frame[0] = 0xFF;
        frame[1] = 0xFB;
        // Bitrate index 9 (128 kbps) << 4 | sample rate index << 2
        frame[2] = (9 << 4) | (sr_bits << 2);
        frame[3] = channel_byte;
        frame
    }

    /// Build a valid MPEG-1 Layer III (128 kbps, no CRC, no padding) frame with
    /// an explicit 9-bit `main_data_begin` bit-reservoir back-pointer.
    fn mpeg1_l3_frame_with_main_data_begin(
        sample_rate_hz: u32,
        stereo: bool,
        main_data_begin: u16,
    ) -> Vec<u8> {
        assert!(
            main_data_begin <= 0x1FF,
            "MPEG-1 Layer III main_data_begin is 9 bits (0..=511)"
        );
        let mut frame = mpeg1_l3_frame(sample_rate_hz, stereo);
        // Side info starts at byte 4 (no CRC); first 9 bits are `main_data_begin`.
        frame[4] = (main_data_begin >> 1) as u8;
        frame[5] = ((main_data_begin & 1) << 7) as u8;
        frame
    }

    /// Build a Xing or Info VBR header frame with LAME `ENC_DELAY` / `ENC_PADDING`.
    fn xing_lame_frame(
        tag_id: &[u8; 4],
        stereo: bool,
        audio_frames: u32,
        enc_delay: u16,
        enc_padding: u16,
    ) -> Vec<u8> {
        let mut frame = mpeg1_l3_frame(48_000, stereo);
        // MPEG-1 Layer III side-info length: 32 bytes for stereo, 17 bytes for mono.
        let side_info_len = if stereo { 32 } else { 17 };
        let xing_off = 4 + side_info_len;
        frame[xing_off..xing_off + 4].copy_from_slice(tag_id);
        // Flags: FRAMES_FLAG (0x01)
        frame[xing_off + 7] = 0x01;
        frame[xing_off + 8..xing_off + 12].copy_from_slice(&audio_frames.to_be_bytes());
        // LAME extension starts immediately after the 4-byte frame count.
        let lame_off = xing_off + 12;
        frame[lame_off..lame_off + 9].copy_from_slice(b"LAME3.100");
        // 12-bit ENC_DELAY + 12-bit ENC_PADDING packed at offset +21..+24.
        frame[lame_off + 21] = ((enc_delay >> 4) & 0xFF) as u8;
        frame[lame_off + 22] = (((enc_delay & 0x0F) << 4) | ((enc_padding >> 8) & 0x0F)) as u8;
        frame[lame_off + 23] = (enc_padding & 0xFF) as u8;
        frame
    }

    fn build_mp3(sample_rate_hz: u32, stereo: bool, frame_count: usize) -> Vec<u8> {
        let frame = mpeg1_l3_frame(sample_rate_hz, stereo);
        let mut stream = Vec::with_capacity(frame.len() * frame_count);
        for _ in 0..frame_count {
            stream.extend_from_slice(&frame);
        }
        stream
    }

    #[test]
    fn decodes_valid_48khz_mono_and_stereo_mp3_frames() {
        for (stereo, expected_ch) in [(false, 1_u16), (true, 2_u16)] {
            let bytes = build_mp3(48_000, stereo, 4);
            let clip = Mp3Clip::decode(&bytes).expect("valid 48 kHz MP3 must decode");
            assert_eq!(clip.sample_rate_hz(), 48_000);
            assert_eq!(clip.channels(), expected_ch);
            assert_eq!(clip.frame_count(), 4 * 1152);
            assert_eq!(clip.samples().len(), 4 * 1152 * usize::from(expected_ch));
            assert_eq!(clip.gapless(), None);
            assert!(clip.samples().iter().all(|s| s.is_finite()));

            let decoder = clip.decoder();
            assert_eq!(decoder.sample_rate().get(), 48_000);
            assert_eq!(decoder.channels().get(), expected_ch);
            assert_eq!(decoder.total_duration(), Some(clip.duration()));
            assert_eq!(decoder.count(), clip.samples().len());
        }
    }

    #[test]
    fn parses_xing_and_info_lame_gapless_tags_and_trims_delay_and_padding() {
        for (tag_id, stereo, enc_delay, enc_padding) in [
            (b"Xing", true, 576_u16, 1200_u16),
            (b"Info", false, 576_u16, 1728_u16),
            // Padding smaller than the 529-sample decoder delay trims 0 from the tail.
            (b"Xing", true, 576_u16, 100_u16),
        ] {
            let audio_frames = 5_u32;
            let mut stream = xing_lame_frame(tag_id, stereo, audio_frames, enc_delay, enc_padding);
            let audio = mpeg1_l3_frame(48_000, stereo);
            for _ in 0..audio_frames {
                stream.extend_from_slice(&audio);
            }

            let parsed = parse_gapless_tag(&stream).expect("LAME tag must parse");
            assert_eq!(
                parsed,
                GaplessInfo {
                    frame_count: Some(audio_frames),
                    encoder_delay: enc_delay,
                    encoder_padding: enc_padding,
                }
            );

            let clip = Mp3Clip::decode(&stream).expect("gapless 48 kHz MP3 must decode");
            assert_eq!(clip.gapless(), Some(parsed));
            assert_eq!(clip.sample_rate_hz(), 48_000);
            let expected_start_skip =
                usize::from(enc_delay) + usize::from(MP3_DECODER_DELAY_SAMPLES);
            let expected_end_trim =
                usize::from(enc_padding).saturating_sub(usize::from(MP3_DECODER_DELAY_SAMPLES));
            let expected_frames =
                audio_frames as usize * 1152 - expected_start_skip - expected_end_trim;
            assert_eq!(
                clip.frame_count(),
                expected_frames,
                "gapless trim mismatch for tag={tag_id:?} delay={enc_delay} padding={enc_padding}"
            );
            let expected_ch = if stereo { 2 } else { 1 };
            assert_eq!(clip.samples().len(), expected_frames * expected_ch);
        }
    }

    #[test]
    fn rejects_non_48khz_and_midstream_format_changes() {
        let mp3_44k = build_mp3(44_100, true, 4);
        assert!(matches!(
            Mp3Clip::decode(&mp3_44k),
            Err(Mp3Error::UnsupportedSampleRate {
                found_hz: 44_100,
                expected_hz: 48_000,
            })
        ));

        let mp3_32k = build_mp3(32_000, false, 4);
        assert!(matches!(
            Mp3Clip::decode(&mp3_32k),
            Err(Mp3Error::UnsupportedSampleRate {
                found_hz: 32_000,
                expected_hz: 48_000,
            })
        ));

        // Mid-stream channel switch (mono -> stereo) is rejected cleanly.
        let mut mixed = build_mp3(48_000, false, 2);
        mixed.extend_from_slice(&build_mp3(48_000, true, 2));
        assert!(matches!(
            Mp3Clip::decode(&mixed),
            Err(Mp3Error::FormatChanged)
        ));

        // Mid-stream sample rate switch (48 kHz -> 44.1 kHz) after sync lock
        // (> MAX_FRAME_SYNC_MATCHES = 10 frames) is rejected cleanly.
        let mut rate_switch = build_mp3(48_000, true, 12);
        rate_switch.extend_from_slice(&build_mp3(44_100, true, 4));
        assert!(matches!(
            Mp3Clip::decode(&rate_switch),
            Err(Mp3Error::FormatChanged)
        ));
    }

    #[test]
    fn rejects_malformed_truncated_and_oversized_inputs_without_panicking() {
        assert!(matches!(Mp3Clip::decode(&[]), Err(Mp3Error::EmptyInput)));
        assert!(matches!(
            Mp3Clip::decode(b"not an mp3 at all 0123456789abcdef"),
            Err(Mp3Error::NoValidFrames)
        ));
        assert!(matches!(
            Mp3Clip::decode(&[0xFF, 0xFB, 0x94]),
            Err(Mp3Error::NoValidFrames)
        ));

        // Truncated single frame (incomplete payload).
        let valid_frame = mpeg1_l3_frame(48_000, true);
        assert!(matches!(
            Mp3Clip::decode(&valid_frame[..100]),
            Err(Mp3Error::NoValidFrames)
        ));

        // Valid frames followed by a truncated trailing frame.
        let mut truncated_tail = build_mp3(48_000, true, 2);
        truncated_tail.extend_from_slice(&valid_frame[..40]);
        assert!(matches!(
            Mp3Clip::decode(&truncated_tail),
            Err(Mp3Error::FormatChanged)
        ));

        // Encoded input byte ceiling rejects oversized buffers immediately.
        let bytes = build_mp3(48_000, true, 4);
        assert!(matches!(
            Mp3Clip::decode_with_limits(&bytes, bytes.len() - 1, MAX_DECODED_SAMPLES),
            Err(Mp3Error::InputTooLarge { .. })
        ));

        // Decoded PCM ceiling rejects streaming expansion (OOM bomb guard).
        let stereo_4_frames = build_mp3(48_000, true, 4);
        assert!(matches!(
            Mp3Clip::decode_with_limits(&stereo_4_frames, MAX_MP3_INPUT_BYTES, 4096),
            Err(Mp3Error::DecodedTooLarge { .. })
        ));

        // Crafted Xing/LAME header claiming a massive frame count is rejected upfront.
        let mut bomb = xing_lame_frame(b"Xing", true, 1_000_000, 576, 1200);
        bomb.extend_from_slice(&valid_frame);
        assert!(matches!(
            Mp3Clip::decode(&bomb),
            Err(Mp3Error::DecodedTooLarge { .. })
        ));

        // Tag-only stream with zero audio frames returns EmptyAudio.
        let tag_only = xing_lame_frame(b"Xing", true, 0, 576, 1200);
        assert!(matches!(
            Mp3Clip::decode(&tag_only),
            Err(Mp3Error::EmptyAudio | Mp3Error::NoValidFrames)
        ));
    }

    #[test]
    fn rejects_reservoir_unavailable_frames_including_with_valid_declared_frame_count() {
        for stereo in [false, true] {
            let good_frame = mpeg1_l3_frame(48_000, stereo);
            let leading_reservoir_frame = mpeg1_l3_frame_with_main_data_begin(48_000, stereo, 16);
            // A 48 kHz 128 kbps frame holds at most 363 bytes of main data (mono) or
            // 348 bytes (stereo), so after 1 frame a 511-byte back-pointer exceeds
            // the available reservoir and triggers ReservoirUnavailable mid-stream.
            let midstream_reservoir_frame =
                mpeg1_l3_frame_with_main_data_begin(48_000, stereo, 511);

            // Xing declares 5 audio frames, and 5 decodable frames follow, plus 1 extra
            // leading undecodable ReservoirUnavailable frame (6 physical frames total).
            // Must reject with ReservoirUnavailable rather than silently skipping it.
            let mut xing_leading_extra = xing_lame_frame(b"Xing", stereo, 5, 576, 1200);
            xing_leading_extra.extend_from_slice(&leading_reservoir_frame);
            for _ in 0..5 {
                xing_leading_extra.extend_from_slice(&good_frame);
            }
            assert!(
                matches!(
                    Mp3Clip::decode(&xing_leading_extra),
                    Err(Mp3Error::ReservoirUnavailable)
                ),
                "leading ReservoirUnavailable frame must not bypass declared frame count for stereo={stereo}"
            );

            // Info declares 5 audio frames, with 1 extra mid-stream ReservoirUnavailable
            // frame inserted after the first normal frame (6 physical frames total).
            let mut info_midstream_extra = xing_lame_frame(b"Info", stereo, 5, 576, 1200);
            info_midstream_extra.extend_from_slice(&good_frame);
            info_midstream_extra.extend_from_slice(&midstream_reservoir_frame);
            for _ in 0..4 {
                info_midstream_extra.extend_from_slice(&good_frame);
            }
            assert!(
                matches!(
                    Mp3Clip::decode(&info_midstream_extra),
                    Err(Mp3Error::ReservoirUnavailable)
                ),
                "mid-stream ReservoirUnavailable frame must be rejected for stereo={stereo}"
            );

            // Non-Xing stream starting with a ReservoirUnavailable frame must also be rejected.
            let mut plain_leading = Vec::new();
            plain_leading.extend_from_slice(&leading_reservoir_frame);
            for _ in 0..3 {
                plain_leading.extend_from_slice(&good_frame);
            }
            assert!(
                matches!(
                    Mp3Clip::decode(&plain_leading),
                    Err(Mp3Error::ReservoirUnavailable)
                ),
                "plain stream starting with ReservoirUnavailable must fail for stereo={stereo}"
            );
        }
    }

    #[test]
    fn rejects_xing_declared_frame_count_truncation_and_overrun_for_mono_and_stereo() {
        for stereo in [false, true] {
            let audio = mpeg1_l3_frame(48_000, stereo);

            // Xing declares 5 audio frames, but only 3 complete frames follow.
            let mut truncated = xing_lame_frame(b"Xing", stereo, 5, 576, 1200);
            for _ in 0..3 {
                truncated.extend_from_slice(&audio);
            }
            assert!(
                matches!(
                    Mp3Clip::decode(&truncated),
                    Err(Mp3Error::FrameCountMismatch {
                        decoded: 3,
                        declared: 5,
                    })
                ),
                "truncated Xing stream must fail for stereo={stereo}"
            );

            // Info declares 5 audio frames, but 6 frames follow.
            let mut extra = xing_lame_frame(b"Info", stereo, 5, 576, 1200);
            for _ in 0..6 {
                extra.extend_from_slice(&audio);
            }
            assert!(
                matches!(
                    Mp3Clip::decode(&extra),
                    Err(Mp3Error::FrameCountMismatch {
                        decoded: 6,
                        declared: 5,
                    })
                ),
                "overrun Info stream must fail for stereo={stereo}"
            );
        }
    }

    #[test]
    fn validates_trailing_frames_beyond_large_gapless_padding() {
        // 5-frame tag with padding = 1728 (end_trim = 1728 - 529 = 1199 > 1152),
        // so the entire 5th physical frame lies outside the emitted trimmed PCM range.
        for stereo in [false, true] {
            let good_frame = mpeg1_l3_frame(48_000, stereo);
            let flipped_channel_frame = mpeg1_l3_frame(48_000, !stereo);
            let wrong_rate_frame = mpeg1_l3_frame(44_100, stereo);

            // Missing 5th physical frame (4 frames present) must be rejected even though
            // all trimmed output samples are already satisfied by frames 1..=4.
            let mut missing_fifth = xing_lame_frame(b"Xing", stereo, 5, 576, 1728);
            for _ in 0..4 {
                missing_fifth.extend_from_slice(&good_frame);
            }
            assert!(
                matches!(
                    Mp3Clip::decode(&missing_fifth),
                    Err(Mp3Error::FrameCountMismatch {
                        decoded: 4,
                        declared: 5,
                    })
                ),
                "missing trimmed 5th frame must fail for stereo={stereo}"
            );

            // Channel count change in the trimmed 5th physical frame must be rejected.
            let mut channel_change_fifth = xing_lame_frame(b"Xing", stereo, 5, 576, 1728);
            for _ in 0..4 {
                channel_change_fifth.extend_from_slice(&good_frame);
            }
            channel_change_fifth.extend_from_slice(&flipped_channel_frame);
            assert!(
                matches!(
                    Mp3Clip::decode(&channel_change_fifth),
                    Err(Mp3Error::FormatChanged)
                ),
                "channel switch in trimmed 5th frame must fail for stereo={stereo}"
            );

            // Sample rate mismatch in the trimmed 5th physical frame is rejected
            // during initial frame-sync verification (stream shorter than
            // MAX_FRAME_SYNC_MATCHES = 10).
            let mut rate_change_fifth = xing_lame_frame(b"Xing", stereo, 5, 576, 1728);
            for _ in 0..4 {
                rate_change_fifth.extend_from_slice(&good_frame);
            }
            rate_change_fifth.extend_from_slice(&wrong_rate_frame);
            assert!(
                matches!(
                    Mp3Clip::decode(&rate_change_fifth),
                    Err(Mp3Error::NoValidFrames | Mp3Error::FormatChanged)
                ),
                "sample-rate switch in trimmed 5th frame must fail for stereo={stereo}"
            );

            // Sample rate mismatch in a trimmed trailing frame AFTER sync lock
            // (> MAX_FRAME_SYNC_MATCHES = 10 frames) must also be caught as FormatChanged
            // even though padding = 1728 trims the entire 12th frame out of emitted PCM.
            let mut rate_change_twelfth = xing_lame_frame(b"Xing", stereo, 12, 576, 1728);
            for _ in 0..11 {
                rate_change_twelfth.extend_from_slice(&good_frame);
            }
            rate_change_twelfth.extend_from_slice(&wrong_rate_frame);
            assert!(
                matches!(
                    Mp3Clip::decode(&rate_change_twelfth),
                    Err(Mp3Error::FormatChanged)
                ),
                "post-sync-lock sample-rate switch in trimmed 12th frame must fail for stereo={stereo}"
            );

            // Total decoded samples bound still applies across all 5 physical frames
            // even when gapless trimming shrinks the emitted buffer below the ceiling.
            let mut valid_five = xing_lame_frame(b"Xing", stereo, 5, 576, 1728);
            for _ in 0..5 {
                valid_five.extend_from_slice(&good_frame);
            }
            let ch = if stereo { 2_usize } else { 1_usize };
            let trimmed_samples = (5 * 1152 - (576 + 529) - (1728 - 529)) * ch;
            let total_samples = 5 * 1152 * ch;
            let tight_limit = trimmed_samples + 100;
            assert!(tight_limit < total_samples);
            assert!(
                matches!(
                    Mp3Clip::decode_with_limits(&valid_five, MAX_MP3_INPUT_BYTES, tight_limit),
                    Err(Mp3Error::DecodedTooLarge { .. })
                ),
                "total decoded sample ceiling must enforce physical frame total for stereo={stereo}"
            );
        }
    }

    #[test]
    fn registers_mp3_clip_asset_and_loader_in_bevy_app() {
        let mut app = App::new();
        app.add_plugins((
            MinimalPlugins,
            AssetPlugin::default(),
            bevy::audio::AudioPlugin::default(),
        ));
        register(&mut app);
        assert!(app.world().contains_resource::<Assets<Mp3Clip>>());
        assert_eq!(Mp3Loader.extensions(), &["mp3"]);

        let bytes = build_mp3(48_000, true, 3);
        let clip = Mp3Clip::decode(&bytes).expect("decode 48 kHz clip");
        let handle = app
            .world_mut()
            .resource_mut::<Assets<Mp3Clip>>()
            .add(clip.clone());
        let stored = app
            .world()
            .resource::<Assets<Mp3Clip>>()
            .get(&handle)
            .expect("stored clip");
        assert_eq!(stored.sample_rate_hz(), 48_000);
        assert_eq!(stored.channels(), 2);
        assert_eq!(stored.frame_count(), 3 * 1152);

        // Verify bounded async reader helper used by Mp3Loader::load.
        let mut ok_reader = bevy::asset::io::VecReader::new(bytes.clone());
        let read_ok = bevy::tasks::block_on(read_bounded(&mut ok_reader, bytes.len()))
            .expect("within-limit async read must succeed");
        assert_eq!(read_ok, bytes);

        let mut huge_reader = bevy::asset::io::VecReader::new(bytes.clone());
        let read_err = bevy::tasks::block_on(read_bounded(&mut huge_reader, bytes.len() - 1));
        assert!(matches!(read_err, Err(Mp3Error::InputTooLarge { .. })));
    }
}
