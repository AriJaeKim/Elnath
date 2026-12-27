//! Gapless 48 kHz stereo vertical stem mixer with single-cursor synchronization,
//! click-free per-sample gain ramping, and a fixed-latency (`22` frames / `0.458 ms`)
//! post-gain 4x ITU-R BS.1770-4 `-1.5 dBTP` true-peak soft limiter.
//!
//! Strictly presentation-only: reads no simulation state or wall clock, never
//! writes to `Journal`, and performs zero heap allocations during `mix_frame()`
//! and `Iterator::next()`.

use crate::mp3::Mp3Clip;
use bevy::{
    audio::{ChannelCount, SampleRate, Source},
    prelude::*,
};
use std::{
    f64::consts::{FRAC_PI_2, PI},
    fmt,
    sync::{
        Arc,
        atomic::{AtomicU8, AtomicU32, Ordering},
    },
    time::Duration,
};

/// Native playback sample rate in Hz (matches `sound::SFX_RATE_HZ`).
pub const MUSIC_RATE_HZ: u32 = crate::sound::SFX_RATE_HZ;
/// Stereo interleaved output channel count.
pub const MUSIC_CHANNELS: u16 = 2;
/// Maximum simultaneously mixed vertical stems.
pub const MAX_STEMS: usize = 4;

/// Headroom ceiling in dBTP (`-1.5 dBTP`).
#[cfg_attr(not(test), expect(dead_code, reason = "tests only"))]
pub const HEADROOM_DBTP: f32 = -1.5;
/// Linear amplitude corresponding to `-1.5 dBTP` (`10^(-1.5 / 20)`).
pub const HEADROOM_LINEAR: f32 = 0.841_395_14;
/// Linear threshold above which C1 soft-limiting engages smoothly toward [`HEADROOM_LINEAR`].
pub const LIMITER_KNEE_LINEAR: f32 = 0.65;

/// Oversampling factor for ITU-R BS.1770-4 true-peak detection (`4x` = `192 kHz` at `48 kHz`).
pub const TRUE_PEAK_OVERSAMPLE_FACTOR: usize = 4;
/// Taps per polyphase branch of the 48-tap ITU-R BS.1770-4 Annex 2 FIR interpolator.
pub const TRUE_PEAK_TAPS_PER_PHASE: usize = 12;
/// Largest phase L1 norm is 2.02283. A full window at or below this
/// magnitude reconstructs below 0.607, safely inside the 0.65 knee.
const QUIET_SAMPLE_MAX: f32 = 0.30;

/// Standardized 48-tap (4 polyphase branches x 12 taps) ITU-R BS.1770-4 Annex 2 Table 3
/// 4x oversampling FIR filter coefficients for 48 kHz -> 192 kHz true-peak reconstruction.
const ITU_BS1770_4X_POLYPHASE_COEFFS: [[f32; TRUE_PEAK_TAPS_PER_PHASE];
    TRUE_PEAK_OVERSAMPLE_FACTOR] = [
    [
        0.001_708_984_4,
        0.010_986_328,
        -0.019_653_32,
        0.033_203_125,
        -0.059_448_242,
        0.137_329_1,
        0.972_167_97,
        -0.102_294_92,
        0.047_607_422,
        -0.026_611_328,
        0.014_892_578,
        -0.008_300_781,
    ],
    [
        -0.029_174_805,
        0.029_296_875,
        -0.051_757_813,
        0.089_111_33,
        -0.166_503_9,
        0.465_087_9,
        0.779_785_16,
        -0.200_317_38,
        0.101_562_5,
        -0.058_227_54,
        0.033_081_055,
        -0.018_920_898,
    ],
    [
        -0.018_920_898,
        0.033_081_055,
        -0.058_227_54,
        0.101_562_5,
        -0.200_317_38,
        0.779_785_16,
        0.465_087_9,
        -0.166_503_9,
        0.089_111_33,
        -0.051_757_813,
        0.029_296_875,
        -0.029_174_805,
    ],
    [
        -0.008_300_781,
        0.014_892_578,
        -0.026_611_328,
        0.047_607_422,
        -0.102_294_92,
        0.972_167_97,
        0.137_329_1,
        -0.059_448_242,
        0.033_203_125,
        -0.019_653_32,
        0.010_986_328,
        0.001_708_984_4,
    ],
];

/// Moving-average smoothing window (frames) applied to the lookahead gain envelope.
const TRUE_PEAK_SMOOTH_WINDOW_SAMPLES: usize = 12;
/// Sliding minimum-gain hold window covering the full 12-tap FIR support plus gain smoothing.
const TRUE_PEAK_MIN_GAIN_WINDOW_SAMPLES: usize =
    TRUE_PEAK_TAPS_PER_PHASE + TRUE_PEAK_SMOOTH_WINDOW_SAMPLES;
/// Fixed post-gain lookahead delay in stereo frames (`22` frames at `48 kHz`) buffered
/// inside [`MusicBusSource`] so both static and mid-window dynamic gain ramps are
/// evaluated by the 4x ITU-R BS.1770-4 true-peak detector before output.
pub const TRUE_PEAK_LOOKAHEAD_SAMPLES: usize =
    (TRUE_PEAK_TAPS_PER_PHASE - 1) + (TRUE_PEAK_SMOOTH_WINDOW_SAMPLES - 1);
/// Fixed post-gain lookahead latency in milliseconds (`22 / 48_000 s` ≈ `0.458 ms`).
#[cfg_attr(not(test), expect(dead_code, reason = "tests only"))]
pub const TRUE_PEAK_LOOKAHEAD_MS: f32 =
    (TRUE_PEAK_LOOKAHEAD_SAMPLES as f32) * 1_000.0 / (MUSIC_RATE_HZ as f32);
/// Exponential gain-envelope release factor per 48 kHz stereo frame (~42 ms time constant).
const TRUE_PEAK_RELEASE_COEFF: f32 = 0.999_5;
/// Small ceiling margin inside `-1.5 dBTP` so finite-precision gain transitions and
/// abrupt stream truncation edges never exceed [`HEADROOM_LINEAR`] after 4x ITU-R BS.1770-4
/// reconstruction (`-1.587 dBTP`, within 0.09 dB of `-1.5 dBTP`).
const TRUE_PEAK_CEILING_SAFETY: f32 = 0.990;

/// Default gain ramp duration in milliseconds (`25 ms` = `1_200` stereo frames at 48 kHz).
pub const DEFAULT_RAMP_MS: u32 = 25;
/// Minimum stereo frames for a full `0.0 -> 1.0` linear gain transition at 48 kHz (`25 ms`).
pub const MIN_FULL_RAMP_SAMPLES: u32 = (MUSIC_RATE_HZ / 1_000) * DEFAULT_RAMP_MS;
/// Hard upper bound on gain change per stereo sample to guarantee click-free transitions.
pub const MAX_GAIN_STEP_PER_SAMPLE: f32 = 1.0 / (MIN_FULL_RAMP_SAMPLES as f32);

const STEREO_CHANNELS: ChannelCount = match ChannelCount::new(MUSIC_CHANNELS) {
    Some(count) => count,
    None => unreachable!(),
};

const MUSIC_SAMPLE_RATE: SampleRate = match SampleRate::new(MUSIC_RATE_HZ) {
    Some(rate) => rate,
    None => unreachable!(),
};

/// Vertical music stem slots mixed synchronously by [`MusicBusSource`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(usize)]
pub enum StemKind {
    Pad = 0,
    Pluck = 1,
    Melody = 2,
    Percussion = 3,
}

impl StemKind {
    /// All stem slots in canonical array order.
    pub const ALL: [Self; MAX_STEMS] = [Self::Pad, Self::Pluck, Self::Melody, Self::Percussion];

    /// Array index in `0..MAX_STEMS`.
    #[inline]
    pub const fn index(self) -> usize {
        self as usize
    }
}

/// Interpolation profile for click-free per-sample gain transitions.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum RampCurve {
    /// Constant-slope linear ramp bounded by [`MAX_GAIN_STEP_PER_SAMPLE`].
    Linear = 0,
    /// S-curve raised-cosine ramp whose peak slope is bounded by [`MAX_GAIN_STEP_PER_SAMPLE`].
    #[default]
    Cosine = 1,
}

impl RampCurve {
    #[inline]
    fn from_u8(raw: u8) -> Self {
        match raw {
            0 => Self::Linear,
            _ => Self::Cosine,
        }
    }
}

/// Typed validation errors returned when constructing stems or a [`MusicBusSource`].
#[derive(Clone, Debug, PartialEq)]
pub enum MusicBusError {
    /// Stem buffer contained zero stereo frames.
    EmptyStem,
    /// Stereo interleaved buffer did not contain an even number of samples.
    OddStereoSampleCount { samples: usize },
    /// Stem buffer contained a `NaN` or infinite PCM sample.
    NonFiniteSample { index: usize },
    /// Input clip sample rate did not match `48_000 Hz`.
    #[cfg_attr(not(test), expect(dead_code, reason = "tests only"))]
    UnsupportedSampleRate { found_hz: u32, expected_hz: u32 },
    /// Input clip channel count was neither mono (`1`) nor stereo (`2`).
    #[cfg_attr(not(test), expect(dead_code, reason = "tests only"))]
    UnsupportedChannelCount { channels: u16 },
    /// Loaded stems did not share an identical frame count for 0-drift looping.
    FrameCountMismatch {
        stem: StemKind,
        found_frames: usize,
        expected_frames: usize,
    },
    /// Attempted to construct a [`MusicBusSource`] with no loaded stems.
    NoStemsLoaded,
}

impl fmt::Display for MusicBusError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyStem => f.write_str("music stem contains zero audio frames"),
            Self::OddStereoSampleCount { samples } => {
                write!(f, "stereo stem sample count {samples} is not even")
            }
            Self::NonFiniteSample { index } => {
                write!(
                    f,
                    "music stem contains non-finite PCM sample at index {index}"
                )
            }
            Self::UnsupportedSampleRate {
                found_hz,
                expected_hz,
            } => write!(
                f,
                "unsupported music stem sample rate {found_hz} Hz; expected {expected_hz} Hz"
            ),
            Self::UnsupportedChannelCount { channels } => write!(
                f,
                "unsupported music stem channel count {channels}; expected 1 or 2"
            ),
            Self::FrameCountMismatch {
                stem,
                found_frames,
                expected_frames,
            } => write!(
                f,
                "stem {stem:?} has {found_frames} frames, expected {expected_frames} frames"
            ),
            Self::NoStemsLoaded => {
                f.write_str("music bus requires at least one loaded stem buffer")
            }
        }
    }
}

impl std::error::Error for MusicBusError {}

/// Validated 48 kHz stereo interleaved PCM stem buffer backed by `Arc<[f32]>`.
#[derive(Clone, Debug)]
pub struct StemBuffer {
    samples: Arc<[f32]>,
    frame_count: usize,
}

impl StemBuffer {
    /// Wrap a pre-interleaved 48 kHz stereo `Arc<[f32]>` buffer after validation.
    pub fn from_stereo_interleaved(samples: Arc<[f32]>) -> Result<Self, MusicBusError> {
        if samples.is_empty() {
            return Err(MusicBusError::EmptyStem);
        }
        if !samples.len().is_multiple_of(usize::from(MUSIC_CHANNELS)) {
            return Err(MusicBusError::OddStereoSampleCount {
                samples: samples.len(),
            });
        }
        if let Some((index, _)) = samples.iter().enumerate().find(|(_, s)| !s.is_finite()) {
            return Err(MusicBusError::NonFiniteSample { index });
        }
        let frame_count = samples.len() / usize::from(MUSIC_CHANNELS);
        Ok(Self {
            samples,
            frame_count,
        })
    }

    /// Upmix a 48 kHz mono PCM slice into a validated stereo [`StemBuffer`].
    #[cfg_attr(not(test), expect(dead_code, reason = "tests only"))]
    pub fn from_mono(mono: &[f32]) -> Result<Self, MusicBusError> {
        if mono.is_empty() {
            return Err(MusicBusError::EmptyStem);
        }
        if let Some((index, _)) = mono.iter().enumerate().find(|(_, s)| !s.is_finite()) {
            return Err(MusicBusError::NonFiniteSample { index });
        }
        let mut stereo = Vec::with_capacity(mono.len().saturating_mul(2));
        for &sample in mono {
            stereo.push(sample);
            stereo.push(sample);
        }
        Self::from_stereo_interleaved(Arc::from(stereo))
    }

    /// Build a validated 48 kHz stereo [`StemBuffer`] from a decoded [`Mp3Clip`].
    ///
    /// Stereo clips are preserved channel-for-channel; mono clips are center-upmixed
    /// to dual-mono stereo so every stem on the bus shares stereo framing.
    #[cfg_attr(not(test), expect(dead_code, reason = "tests only"))]
    pub fn from_mp3_clip(clip: &Mp3Clip) -> Result<Self, MusicBusError> {
        let rate_hz = clip.sample_rate_hz();
        if rate_hz != MUSIC_RATE_HZ {
            return Err(MusicBusError::UnsupportedSampleRate {
                found_hz: rate_hz,
                expected_hz: MUSIC_RATE_HZ,
            });
        }
        match clip.channels() {
            1 => Self::from_mono(clip.samples()),
            2 => Self::from_stereo_interleaved(Arc::from(clip.samples())),
            channels => Err(MusicBusError::UnsupportedChannelCount { channels }),
        }
    }

    /// Number of stereo frames (samples per channel).
    #[inline]
    pub fn frame_count(&self) -> usize {
        self.frame_count
    }

    /// Interleaved stereo `f32` samples (`[L0, R0, L1, R1, ...]`).
    #[inline]
    #[cfg_attr(not(test), expect(dead_code, reason = "tests only"))]
    pub fn samples(&self) -> &[f32] {
        &self.samples
    }

    /// Fetch `[left, right]` at `frame_cursor`, returning `[0.0, 0.0]` if out of bounds
    /// or sanitizing any unexpected non-finite value.
    #[inline]
    fn frame_at(&self, frame_cursor: usize) -> [f32; 2] {
        let base = frame_cursor.saturating_mul(2);
        let left = self.samples.get(base).copied().unwrap_or(0.0);
        let right = self.samples.get(base + 1).copied().unwrap_or(0.0);
        [sanitize_sample(left), sanitize_sample(right)]
    }
}

/// Sanitize a single PCM sample, clamping out `NaN`/`Inf` to `0.0`.
#[inline]
fn sanitize_sample(sample: f32) -> f32 {
    if sample.is_finite() { sample } else { 0.0 }
}

/// Sanitize a gain target into finite `[0.0, 1.0]`.
#[inline]
pub fn sanitize_gain(gain: f32) -> f32 {
    if gain.is_finite() {
        gain.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

/// Smooth C1 soft-limiter transfer curve enforcing the `-1.5 dBTP` ([`HEADROOM_LINEAR`]) ceiling.
///
/// - Signals with `|x| <= LIMITER_KNEE_LINEAR` pass through unmodified (unity gain).
/// - Signals above the knee compress smoothly via `tanh`, remaining strictly within
///   `[-HEADROOM_LINEAR, HEADROOM_LINEAR]` with derivative `<= 1.0` everywhere.
/// - Non-finite inputs (`NaN` / `Inf`) safely output `0.0`.
#[inline]
pub fn soft_limit_headroom(sample: f32) -> f32 {
    if !sample.is_finite() {
        return 0.0;
    }
    let abs = sample.abs();
    if abs <= LIMITER_KNEE_LINEAR {
        return sample;
    }
    let headroom = HEADROOM_LINEAR - LIMITER_KNEE_LINEAR;
    let excess = abs - LIMITER_KNEE_LINEAR;
    let compressed = LIMITER_KNEE_LINEAR + headroom * (excess / headroom).tanh();
    compressed
        .min(HEADROOM_LINEAR)
        .copysign(sample)
        .clamp(-HEADROOM_LINEAR, HEADROOM_LINEAR)
}

/// Preallocated, stack-only 4x oversampled ITU-R BS.1770-4 true-peak detector.
///
/// Uses the standardized 48-tap (4 polyphase branches x 12 taps) FIR interpolator
/// with zero heap allocations.
#[derive(Clone, Copy, Debug)]
pub struct TruePeakDetector4x {
    history: [f32; 2 * TRUE_PEAK_TAPS_PER_PHASE],
    write_pos: usize,
    #[cfg(test)]
    fir_windows: usize,
}

impl Default for TruePeakDetector4x {
    fn default() -> Self {
        Self::new()
    }
}

impl TruePeakDetector4x {
    /// Construct a zeroed 4x ITU-R BS.1770-4 polyphase FIR detector.
    #[inline]
    pub const fn new() -> Self {
        Self {
            history: [0.0; 2 * TRUE_PEAK_TAPS_PER_PHASE],
            write_pos: 0,
            #[cfg(test)]
            fir_windows: 0,
        }
    }

    /// Store both copies so every newest-first window is contiguous.
    #[inline]
    fn push_sanitized(&mut self, s: f32) {
        self.write_pos = if self.write_pos == 0 {
            TRUE_PEAK_TAPS_PER_PHASE - 1
        } else {
            self.write_pos - 1
        };
        self.history[self.write_pos] = s;
        self.history[self.write_pos + TRUE_PEAK_TAPS_PER_PHASE] = s;
    }

    /// Push one 48 kHz PCM sample and return the maximum of `|sample|` and all four
    /// 4x-oversampled ITU-R BS.1770-4 polyphase outputs.
    #[inline]
    pub fn push_and_peak(&mut self, sample: f32) -> f32 {
        let s = sanitize_sample(sample);
        self.push_sanitized(s);
        #[cfg(test)]
        {
            self.fir_windows += 1;
        }
        let window = &self.history[self.write_pos..self.write_pos + TRUE_PEAK_TAPS_PER_PHASE];
        let mut peak = s.abs();
        for phase in &ITU_BS1770_4X_POLYPHASE_COEFFS {
            let mut acc = 0.0_f32;
            for (&coeff, &value) in phase.iter().zip(window) {
                acc += coeff * value;
            }
            peak = peak.max(acc.abs());
        }
        peak
    }
}

/// Measure the maximum sample peak and 4x ITU-R BS.1770-4 reconstructed true peak
/// across a mono PCM slice (including filter tail flush).
#[cfg_attr(not(test), expect(dead_code, reason = "tests only"))]
pub fn measure_true_peak_4x(samples: &[f32]) -> f32 {
    let mut detector = TruePeakDetector4x::new();
    let mut max_peak = 0.0_f32;
    for &sample in samples {
        max_peak = max_peak.max(detector.push_and_peak(sample));
    }
    for _ in 0..TRUE_PEAK_TAPS_PER_PHASE {
        max_peak = max_peak.max(detector.push_and_peak(0.0));
    }
    max_peak
}

/// Stack-resident, zero-allocation per-channel 4x ITU-R BS.1770-4 true-peak soft limiter
/// with a fixed-size post-gain lookahead sample delay line (`TRUE_PEAK_LOOKAHEAD_SAMPLES` = 22
/// frames, `0.458 ms` at `48 kHz`).
#[derive(Clone, Copy, Debug)]
struct TruePeakLimiter {
    detector: TruePeakDetector4x,
    quiet_run: usize,
    delay_ring: [f32; TRUE_PEAK_LOOKAHEAD_SAMPLES],
    delay_pos: usize,
    g_req_ring: [f32; TRUE_PEAK_MIN_GAIN_WINDOW_SAMPLES],
    g_req_pos: usize,
    g_min_ring: [f32; TRUE_PEAK_SMOOTH_WINDOW_SAMPLES],
    g_min_pos: usize,
    g_env: f32,
}

impl TruePeakLimiter {
    #[inline]
    const fn new() -> Self {
        Self {
            detector: TruePeakDetector4x::new(),
            quiet_run: 0,
            delay_ring: [0.0; TRUE_PEAK_LOOKAHEAD_SAMPLES],
            delay_pos: 0,
            g_req_ring: [1.0; TRUE_PEAK_MIN_GAIN_WINDOW_SAMPLES],
            g_req_pos: 0,
            g_min_ring: [1.0; TRUE_PEAK_SMOOTH_WINDOW_SAMPLES],
            g_min_pos: 0,
            g_env: 1.0,
        }
    }

    /// Push one post-gain mixed sample into the stack delay line and 4x polyphase FIR
    /// true-peak detector, returning the time-aligned limited output sample delayed by
    /// [`TRUE_PEAK_LOOKAHEAD_SAMPLES`] frames.
    #[inline]
    fn process_sample(&mut self, mixed_sample: f32) -> f32 {
        let s = sanitize_sample(mixed_sample);
        let delayed = self.delay_ring[self.delay_pos];
        self.delay_ring[self.delay_pos] = s;
        self.delay_pos += 1;
        if self.delay_pos == TRUE_PEAK_LOOKAHEAD_SAMPLES {
            self.delay_pos = 0;
        }

        self.quiet_run = if s.abs() <= QUIET_SAMPLE_MAX {
            (self.quiet_run + 1).min(TRUE_PEAK_TAPS_PER_PHASE)
        } else {
            0
        };
        // Only the requested gain is known. A previous transient can still
        // be in the delay, hold or release, and the next tap needs this sample.
        let g_req = if self.quiet_run == TRUE_PEAK_TAPS_PER_PHASE {
            self.detector.push_sanitized(s);
            1.0
        } else {
            let peak = self.detector.push_and_peak(s);
            if peak <= LIMITER_KNEE_LINEAR {
                1.0
            } else {
                let limited = soft_limit_headroom(peak) * TRUE_PEAK_CEILING_SAFETY;
                (limited / peak).clamp(0.0, 1.0)
            }
        };

        self.g_req_ring[self.g_req_pos] = g_req;
        self.g_req_pos += 1;
        if self.g_req_pos == TRUE_PEAK_MIN_GAIN_WINDOW_SAMPLES {
            self.g_req_pos = 0;
        }

        let mut g_win_min = 1.0_f32;
        for &g in &self.g_req_ring {
            if g < g_win_min {
                g_win_min = g;
            }
        }

        if g_win_min < self.g_env {
            self.g_env = g_win_min;
        } else {
            let released = self.g_env + (1.0 - self.g_env) * (1.0 - TRUE_PEAK_RELEASE_COEFF);
            self.g_env = g_win_min.min(released);
        }

        self.g_min_ring[self.g_min_pos] = self.g_env;
        self.g_min_pos += 1;
        if self.g_min_pos == TRUE_PEAK_SMOOTH_WINDOW_SAMPLES {
            self.g_min_pos = 0;
        }

        let mut sum = 0.0_f32;
        for &g in &self.g_min_ring {
            sum += g;
        }
        let lim_gain = (sum / TRUE_PEAK_SMOOTH_WINDOW_SAMPLES as f32).clamp(0.0, 1.0);
        (delayed * lim_gain).clamp(-HEADROOM_LINEAR, HEADROOM_LINEAR)
    }
}

/// Lock-free atomic target state shared between gameplay/director code and the audio thread.
#[derive(Debug)]
struct SharedTargets {
    stems: [AtomicU32; MAX_STEMS],
    master: AtomicU32,
    ramp_curve: AtomicU8,
    ramp_samples: AtomicU32,
}

impl SharedTargets {
    fn new(initial_stems: [f32; MAX_STEMS], initial_master: f32, curve: RampCurve) -> Self {
        Self {
            stems: [
                AtomicU32::new(sanitize_gain(initial_stems[0]).to_bits()),
                AtomicU32::new(sanitize_gain(initial_stems[1]).to_bits()),
                AtomicU32::new(sanitize_gain(initial_stems[2]).to_bits()),
                AtomicU32::new(sanitize_gain(initial_stems[3]).to_bits()),
            ],
            master: AtomicU32::new(sanitize_gain(initial_master).to_bits()),
            ramp_curve: AtomicU8::new(curve as u8),
            ramp_samples: AtomicU32::new(MIN_FULL_RAMP_SAMPLES),
        }
    }
}

/// Wait-free, zero-allocation control handle for adjusting [`MusicBusSource`] stem gains
/// and ramp parameters from any thread.
#[derive(Resource, Clone, Debug)]
pub struct MusicBusControls {
    shared: Arc<SharedTargets>,
}

impl MusicBusControls {
    /// Set target gain (`[0.0, 1.0]`) for a single vertical stem.
    #[inline]
    pub fn set_stem_target(&self, stem: StemKind, gain: f32) {
        self.shared.stems[stem.index()].store(sanitize_gain(gain).to_bits(), Ordering::Relaxed);
    }

    /// Set target gains (`[0.0, 1.0]`) for all four vertical stems at once.
    #[inline]
    pub fn set_all_targets(&self, gains: [f32; MAX_STEMS]) {
        for stem in StemKind::ALL {
            self.set_stem_target(stem, gains[stem.index()]);
        }
    }

    /// Read the currently configured target gain for `stem`.
    #[inline]
    #[cfg_attr(not(test), expect(dead_code, reason = "tests only"))]
    pub fn stem_target(&self, stem: StemKind) -> f32 {
        f32::from_bits(self.shared.stems[stem.index()].load(Ordering::Relaxed))
    }

    /// Read all four configured stem target gains.
    #[inline]
    #[cfg_attr(not(test), expect(dead_code, reason = "tests only"))]
    pub fn all_targets(&self) -> [f32; MAX_STEMS] {
        [
            self.stem_target(StemKind::Pad),
            self.stem_target(StemKind::Pluck),
            self.stem_target(StemKind::Melody),
            self.stem_target(StemKind::Percussion),
        ]
    }

    /// Set the master bus gain target (`[0.0, 1.0]`).
    #[inline]
    #[cfg_attr(not(test), expect(dead_code, reason = "tests only"))]
    pub fn set_master_gain(&self, gain: f32) {
        self.shared
            .master
            .store(sanitize_gain(gain).to_bits(), Ordering::Relaxed);
    }

    /// Read the master bus gain target.
    #[inline]
    #[cfg_attr(not(test), expect(dead_code, reason = "tests only"))]
    pub fn master_gain(&self) -> f32 {
        f32::from_bits(self.shared.master.load(Ordering::Relaxed))
    }

    /// Select linear or cosine gain ramping.
    #[inline]
    #[cfg_attr(not(test), expect(dead_code, reason = "tests only"))]
    pub fn set_ramp_curve(&self, curve: RampCurve) {
        self.shared.ramp_curve.store(curve as u8, Ordering::Relaxed);
    }

    /// Read the active gain ramp curve.
    #[inline]
    #[cfg_attr(not(test), expect(dead_code, reason = "tests only"))]
    pub fn ramp_curve(&self) -> RampCurve {
        RampCurve::from_u8(self.shared.ramp_curve.load(Ordering::Relaxed))
    }

    /// Set full-scale ramp duration in milliseconds (clamped to at least [`DEFAULT_RAMP_MS`]).
    #[inline]
    #[cfg_attr(not(test), expect(dead_code, reason = "tests only"))]
    pub fn set_ramp_duration_ms(&self, duration_ms: u32) {
        let clamped_ms = duration_ms.max(DEFAULT_RAMP_MS);
        let samples = clamped_ms
            .saturating_mul(MUSIC_RATE_HZ / 1_000)
            .max(MIN_FULL_RAMP_SAMPLES);
        self.shared.ramp_samples.store(samples, Ordering::Relaxed);
    }

    /// Read full-scale ramp duration in stereo frames.
    #[inline]
    #[cfg_attr(not(test), expect(dead_code, reason = "tests only"))]
    pub fn ramp_samples(&self) -> u32 {
        self.shared
            .ramp_samples
            .load(Ordering::Relaxed)
            .max(MIN_FULL_RAMP_SAMPLES)
    }
}

/// Per-channel smooth gain ramper enforcing `|dg| <= MAX_GAIN_STEP_PER_SAMPLE`.
#[derive(Clone, Copy, Debug)]
struct GainRamper {
    current: f32,
    start: f32,
    target: f32,
    curve: RampCurve,
    step_index: u32,
    total_steps: u32,
}

impl GainRamper {
    #[inline]
    fn new(initial: f32) -> Self {
        let clamped = sanitize_gain(initial);
        Self {
            current: clamped,
            start: clamped,
            target: clamped,
            curve: RampCurve::Cosine,
            step_index: 0,
            total_steps: 0,
        }
    }

    /// Advance the gain by one stereo sample toward `desired_target`, guaranteeing
    /// `|gain_next - gain_prev| <= MAX_GAIN_STEP_PER_SAMPLE` on every frame through
    /// convergence, including mid-ramp target or curve changes.
    #[inline]
    fn step(&mut self, desired_target: f32, curve: RampCurve, full_ramp_samples: u32) -> f32 {
        let target = sanitize_gain(desired_target);
        // Even a sub-epsilon change can be the final request for exact silence.
        // retarget snaps tiny deltas without starting another ramp.
        if target != self.target {
            self.retarget(target, curve, full_ramp_samples);
        } else if curve != self.curve {
            if (self.target - self.current).abs() > f32::EPSILON {
                self.retarget(self.target, curve, full_ramp_samples);
            } else {
                self.curve = curve;
            }
        }

        let prev = self.current;
        if (self.target - prev).abs() <= f32::EPSILON {
            self.current = self.target;
            self.start = self.target;
            self.step_index = 0;
            self.total_steps = 0;
            return self.current;
        }

        let proposed = if self.total_steps == 0 || self.step_index >= self.total_steps {
            self.target
        } else {
            self.step_index += 1;
            if self.step_index >= self.total_steps {
                self.target
            } else {
                let t = f64::from(self.step_index) / f64::from(self.total_steps);
                let weight = match self.curve {
                    RampCurve::Linear => t,
                    RampCurve::Cosine => 0.5 * (1.0 - (PI * t).cos()),
                };
                (f64::from(self.start) + f64::from(self.target - self.start) * weight) as f32
            }
        };

        // Hard safety clamp on per-sample delta so neither curve changes nor IEEE-754 rounding
        // can ever exceed MAX_GAIN_STEP_PER_SAMPLE.
        let mut next = if (proposed - prev).abs() <= MAX_GAIN_STEP_PER_SAMPLE {
            sanitize_gain(proposed)
        } else {
            let delta =
                (proposed - prev).clamp(-MAX_GAIN_STEP_PER_SAMPLE, MAX_GAIN_STEP_PER_SAMPLE);
            sanitize_gain(prev + delta)
        };
        if (next - prev).abs() > MAX_GAIN_STEP_PER_SAMPLE {
            next = if next > prev {
                next.next_down()
            } else {
                next.next_up()
            };
        }
        self.current = next;
        if (self.target - self.current).abs() <= f32::EPSILON
            && (self.target - prev).abs() <= MAX_GAIN_STEP_PER_SAMPLE
        {
            self.current = self.target;
            self.start = self.target;
            self.step_index = 0;
            self.total_steps = 0;
        }
        self.current
    }

    #[inline]
    fn retarget(&mut self, new_target: f32, curve: RampCurve, full_ramp_samples: u32) {
        self.curve = curve;
        let delta = f64::from((new_target - self.current).abs());
        if delta <= f64::from(f32::EPSILON) {
            self.current = new_target;
            self.start = new_target;
            self.target = new_target;
            self.step_index = 0;
            self.total_steps = 0;
            return;
        }
        // Peak derivative of 0.5 * (1 - cos(pi * t)) is pi / 2 at t = 0.5.
        let slope_factor = match curve {
            RampCurve::Linear => 1.0_f64,
            RampCurve::Cosine => FRAC_PI_2,
        };
        let min_steps_for_slope =
            (delta * slope_factor / f64::from(MAX_GAIN_STEP_PER_SAMPLE)).ceil() as u32;
        let scaled_steps =
            (delta * f64::from(full_ramp_samples.max(MIN_FULL_RAMP_SAMPLES)) * slope_factor).ceil()
                as u32;
        self.start = self.current;
        self.target = new_target;
        self.step_index = 0;
        self.total_steps = scaled_steps.max(min_steps_for_slope).max(1);
    }

    #[inline]
    #[cfg_attr(not(test), expect(dead_code, reason = "tests only"))]
    fn current(&self) -> f32 {
        self.current
    }
}

/// Gapless 48 kHz stereo vertical stem mixer implementing `Iterator<Item = f32>`
/// and `bevy::audio::Source`.
///
/// Up to [`MAX_STEMS`] (`4`) aligned `Arc<[f32]>` stems are sampled from a single
/// shared `frame_cursor`, guaranteeing exact `0`-sample inter-stem drift across
/// arbitrary loop wraps.
///
/// A clone keeps its own cursor and shares the control targets.
#[derive(Asset, TypePath, Clone, Debug)]
pub struct MusicBusSource {
    stems: [Option<StemBuffer>; MAX_STEMS],
    loop_frames: usize,
    frame_cursor: usize,
    loop_wraps: u64,
    total_frames_rendered: u64,
    looping: bool,
    drain_frames_emitted: usize,
    pending_right: Option<f32>,
    stem_rampers: [GainRamper; MAX_STEMS],
    master_ramper: GainRamper,
    limiters: [TruePeakLimiter; 2],
    shared: Arc<SharedTargets>,
}

impl MusicBusSource {
    /// Construct a gapless looping [`MusicBusSource`] from up to 4 aligned stems.
    ///
    /// All present stems must have an identical frame count; otherwise
    /// [`MusicBusError::FrameCountMismatch`] is returned.
    pub fn new(
        stems: [Option<StemBuffer>; MAX_STEMS],
        initial_gains: [f32; MAX_STEMS],
        initial_master_gain: f32,
    ) -> Result<Self, MusicBusError> {
        let mut expected_frames: Option<usize> = None;
        for stem_kind in StemKind::ALL {
            if let Some(buf) = &stems[stem_kind.index()] {
                let frames = buf.frame_count();
                if frames == 0 {
                    return Err(MusicBusError::EmptyStem);
                }
                match expected_frames {
                    None => expected_frames = Some(frames),
                    Some(expected) if expected != frames => {
                        return Err(MusicBusError::FrameCountMismatch {
                            stem: stem_kind,
                            found_frames: frames,
                            expected_frames: expected,
                        });
                    }
                    Some(_) => {}
                }
            }
        }
        let loop_frames = expected_frames.ok_or(MusicBusError::NoStemsLoaded)?;
        let shared = Arc::new(SharedTargets::new(
            initial_gains,
            initial_master_gain,
            RampCurve::Cosine,
        ));
        let stem_rampers = [
            GainRamper::new(initial_gains[0]),
            GainRamper::new(initial_gains[1]),
            GainRamper::new(initial_gains[2]),
            GainRamper::new(initial_gains[3]),
        ];
        Ok(Self {
            stems,
            loop_frames,
            frame_cursor: 0,
            loop_wraps: 0,
            total_frames_rendered: 0,
            looping: true,
            drain_frames_emitted: 0,
            pending_right: None,
            stem_rampers,
            master_ramper: GainRamper::new(initial_master_gain),
            limiters: [TruePeakLimiter::new(), TruePeakLimiter::new()],
            shared,
        })
    }

    /// Obtain a lock-free [`MusicBusControls`] handle sharing this bus's targets.
    pub fn controls(&self) -> MusicBusControls {
        MusicBusControls {
            shared: Arc::clone(&self.shared),
        }
    }

    /// Enable or disable gapless looping (enabled by default).
    #[cfg_attr(not(test), expect(dead_code, reason = "tests only"))]
    pub fn set_looping(&mut self, looping: bool) {
        self.looping = looping;
        if looping && self.frame_cursor >= self.loop_frames {
            self.frame_cursor = 0;
            self.drain_frames_emitted = 0;
        }
    }

    /// Set a single stem's target gain (`[0.0, 1.0]`).
    #[inline]
    #[cfg_attr(not(test), expect(dead_code, reason = "tests only"))]
    pub fn set_stem_target(&self, stem: StemKind, gain: f32) {
        self.shared.stems[stem.index()].store(sanitize_gain(gain).to_bits(), Ordering::Relaxed);
    }

    /// Set all four stems' target gains (`[0.0, 1.0]`).
    #[inline]
    #[cfg_attr(not(test), expect(dead_code, reason = "tests only"))]
    pub fn set_all_targets(&self, gains: [f32; MAX_STEMS]) {
        for stem in StemKind::ALL {
            self.set_stem_target(stem, gains[stem.index()]);
        }
    }

    /// Set master output gain (`[0.0, 1.0]`).
    #[inline]
    #[cfg_attr(not(test), expect(dead_code, reason = "tests only"))]
    pub fn set_master_gain(&self, gain: f32) {
        self.shared
            .master
            .store(sanitize_gain(gain).to_bits(), Ordering::Relaxed);
    }

    /// Select the gain ramp interpolation curve.
    #[inline]
    #[cfg_attr(not(test), expect(dead_code, reason = "tests only"))]
    pub fn set_ramp_curve(&self, curve: RampCurve) {
        self.shared.ramp_curve.store(curve as u8, Ordering::Relaxed);
    }

    /// Set the full-scale ramp duration in milliseconds (clamped to `>= DEFAULT_RAMP_MS`).
    #[inline]
    pub fn set_ramp_duration_ms(&self, duration_ms: u32) {
        let clamped_ms = duration_ms.max(DEFAULT_RAMP_MS);
        let samples = clamped_ms
            .saturating_mul(MUSIC_RATE_HZ / 1_000)
            .max(MIN_FULL_RAMP_SAMPLES);
        self.shared.ramp_samples.store(samples, Ordering::Relaxed);
    }

    /// Length of one loop cycle in stereo frames.
    #[inline]
    #[cfg_attr(not(test), expect(dead_code, reason = "tests only"))]
    pub fn loop_frames(&self) -> usize {
        self.loop_frames
    }

    /// Duration of one loop cycle at `48_000 Hz`.
    #[inline]
    #[cfg_attr(not(test), expect(dead_code, reason = "tests only"))]
    pub fn loop_duration(&self) -> Duration {
        Duration::from_secs_f64(self.loop_frames as f64 / f64::from(MUSIC_RATE_HZ))
    }

    /// Shared stereo frame cursor in `0..loop_frames` used identically by every stem.
    #[inline]
    #[cfg_attr(not(test), expect(dead_code, reason = "tests only"))]
    pub fn frame_cursor(&self) -> usize {
        self.frame_cursor
    }

    /// Number of completed gapless loop wraps since creation.
    #[inline]
    #[cfg_attr(not(test), expect(dead_code, reason = "tests only"))]
    pub fn loop_wraps(&self) -> u64 {
        self.loop_wraps
    }

    /// Total stereo frames mixed since creation.
    #[inline]
    #[cfg_attr(not(test), expect(dead_code, reason = "tests only"))]
    pub fn total_frames_rendered(&self) -> u64 {
        self.total_frames_rendered
    }

    /// Current smoothed gain for `stem`.
    #[inline]
    #[cfg_attr(not(test), expect(dead_code, reason = "tests only"))]
    pub fn current_stem_gain(&self, stem: StemKind) -> f32 {
        self.stem_rampers[stem.index()].current()
    }

    /// Current smoothed master gain.
    #[inline]
    #[cfg_attr(not(test), expect(dead_code, reason = "tests only"))]
    pub fn current_master_gain(&self) -> f32 {
        self.master_ramper.current()
    }

    /// Fixed post-gain lookahead latency in stereo frames (`22` frames at `48 kHz`).
    #[inline]
    #[cfg_attr(not(test), expect(dead_code, reason = "tests only"))]
    pub const fn lookahead_frames(&self) -> usize {
        TRUE_PEAK_LOOKAHEAD_SAMPLES
    }

    /// Fixed post-gain lookahead latency duration (`22 / 48_000 s` ≈ `0.458 ms`).
    #[inline]
    #[cfg_attr(not(test), expect(dead_code, reason = "tests only"))]
    pub fn lookahead_latency(&self) -> Duration {
        Duration::from_secs_f64(TRUE_PEAK_LOOKAHEAD_SAMPLES as f64 / f64::from(MUSIC_RATE_HZ))
    }

    /// Mix raw stereo samples at `cursor` using the current post-ramp stem and master gains.
    #[inline]
    fn mix_raw_at_cursor(
        &self,
        cursor: usize,
        stem_gains: [f32; MAX_STEMS],
        master_gain: f32,
    ) -> [f32; 2] {
        let mut sum_l = 0.0_f32;
        let mut sum_r = 0.0_f32;
        for idx in 0..MAX_STEMS {
            let gain = stem_gains[idx];
            if gain <= 0.0 {
                continue;
            }
            if let Some(stem) = &self.stems[idx] {
                let [l, r] = stem.frame_at(cursor);
                sum_l += l * gain;
                sum_r += r * gain;
            }
        }
        [
            sanitize_sample(sum_l * master_gain),
            sanitize_sample(sum_r * master_gain),
        ]
    }

    /// Mix one stereo frame (`[left, right]`) from the single shared cursor, advance
    /// the cursor gaplessly, and pass the post-gain mixed stereo frame through the
    /// fixed-latency (`22` frames / `0.458 ms`) 4x oversampled ITU-R BS.1770-4
    /// true-peak soft limiter to enforce `-1.5 dBTP` ([`HEADROOM_LINEAR`]).
    ///
    /// Performs zero heap allocations. In one-shot mode (`looping == false`), drains
    /// the [`TRUE_PEAK_LOOKAHEAD_SAMPLES`] delay line cleanly after the final stem
    /// frame before returning `None`.
    #[inline]
    pub fn mix_frame(&mut self) -> Option<[f32; 2]> {
        if !self.looping && self.frame_cursor >= self.loop_frames {
            if self.drain_frames_emitted >= TRUE_PEAK_LOOKAHEAD_SAMPLES {
                return None;
            }
            self.drain_frames_emitted += 1;
            self.total_frames_rendered = self.total_frames_rendered.saturating_add(1);
            let out_l = self.limiters[0].process_sample(0.0);
            let out_r = self.limiters[1].process_sample(0.0);
            return Some([out_l, out_r]);
        }

        let curve = RampCurve::from_u8(self.shared.ramp_curve.load(Ordering::Relaxed));
        let full_ramp_samples = self
            .shared
            .ramp_samples
            .load(Ordering::Relaxed)
            .max(MIN_FULL_RAMP_SAMPLES);
        let master_target =
            sanitize_gain(f32::from_bits(self.shared.master.load(Ordering::Relaxed)));
        let master_gain = self
            .master_ramper
            .step(master_target, curve, full_ramp_samples);

        let mut stem_gains = [0.0_f32; MAX_STEMS];
        for idx in 0..MAX_STEMS {
            let target = sanitize_gain(f32::from_bits(
                self.shared.stems[idx].load(Ordering::Relaxed),
            ));
            stem_gains[idx] = self.stem_rampers[idx].step(target, curve, full_ramp_samples);
        }

        let cursor = self.frame_cursor;
        let [cur_l, cur_r] = self.mix_raw_at_cursor(cursor, stem_gains, master_gain);
        let out_l = self.limiters[0].process_sample(cur_l);
        let out_r = self.limiters[1].process_sample(cur_r);

        self.total_frames_rendered = self.total_frames_rendered.saturating_add(1);
        let next_cursor = cursor + 1;
        if next_cursor >= self.loop_frames {
            if self.looping {
                self.frame_cursor = 0;
                self.loop_wraps = self.loop_wraps.saturating_add(1);
            } else {
                self.frame_cursor = self.loop_frames;
            }
        } else {
            self.frame_cursor = next_cursor;
        }

        Some([out_l, out_r])
    }
}

impl Decodable for MusicBusSource {
    type Decoder = Self;
    fn decoder(&self) -> Self {
        self.clone()
    }
}

impl Iterator for MusicBusSource {
    type Item = f32;

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        if let Some(right) = self.pending_right.take() {
            return Some(right);
        }
        let [left, right] = self.mix_frame()?;
        self.pending_right = Some(right);
        Some(left)
    }
}

impl Source for MusicBusSource {
    fn current_span_len(&self) -> Option<usize> {
        None
    }

    fn channels(&self) -> ChannelCount {
        STEREO_CHANNELS
    }

    fn sample_rate(&self) -> SampleRate {
        MUSIC_SAMPLE_RATE
    }

    fn total_duration(&self) -> Option<Duration> {
        if self.looping {
            None
        } else {
            let total_frames = self.loop_frames.saturating_add(TRUE_PEAK_LOOKAHEAD_SAMPLES);
            Some(Duration::from_secs_f64(
                total_frames as f64 / f64::from(MUSIC_RATE_HZ),
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::heap;

    /// Pre-optimization mono reference. Always walk the wrapping ring and
    /// evaluate all phases, including during silence and release.
    #[derive(Default)]
    struct ReferencePeak {
        history: [f32; TRUE_PEAK_TAPS_PER_PHASE],
        pos: usize,
    }

    impl ReferencePeak {
        fn push(&mut self, sample: f32) -> f32 {
            let s = sanitize_sample(sample);
            self.pos = (self.pos + self.history.len() - 1) % self.history.len();
            self.history[self.pos] = s;
            let mut peak = s.abs();
            for phase in ITU_BS1770_4X_POLYPHASE_COEFFS {
                let mut idx = self.pos;
                let mut acc = 0.0_f32;
                for coeff in phase {
                    acc += coeff * self.history[idx];
                    idx += 1;
                    if idx == self.history.len() {
                        idx = 0;
                    }
                }
                peak = peak.max(acc.abs());
            }
            peak
        }
    }

    // Reuse only the state layout. Keep this independent of process_sample.
    fn reference_output(state: &mut TruePeakLimiter, sample: f32, peak: f32) -> f32 {
        let delayed = state.delay_ring[state.delay_pos];
        state.delay_ring[state.delay_pos] = sanitize_sample(sample);
        state.delay_pos = (state.delay_pos + 1) % state.delay_ring.len();
        state.g_req_ring[state.g_req_pos] = if peak <= LIMITER_KNEE_LINEAR {
            1.0
        } else {
            (soft_limit_headroom(peak) * TRUE_PEAK_CEILING_SAFETY / peak).clamp(0.0, 1.0)
        };
        state.g_req_pos = (state.g_req_pos + 1) % state.g_req_ring.len();
        let min = state.g_req_ring.iter().copied().fold(1.0, f32::min);
        let released = state.g_env + (1.0 - state.g_env) * (1.0 - TRUE_PEAK_RELEASE_COEFF);
        state.g_env = min.min(released);
        state.g_min_ring[state.g_min_pos] = state.g_env;
        state.g_min_pos = (state.g_min_pos + 1) % state.g_min_ring.len();
        let sum = state.g_min_ring.iter().fold(0.0, |a, g| a + g);
        let gain = (sum / state.g_min_ring.len() as f32).clamp(0.0, 1.0);
        (delayed * gain).clamp(-HEADROOM_LINEAR, HEADROOM_LINEAR)
    }

    #[test]
    fn mirrored_peaks_and_quiet_limiter_match_wrapping_stereo_bit_for_bit() {
        assert_eq!(TRUE_PEAK_LOOKAHEAD_SAMPLES, 22);
        let mut reference = [ReferencePeak::default(), ReferencePeak::default()];
        let mut detector = [TruePeakDetector4x::new(); 2];
        let mut expected = [TruePeakLimiter::new(); 2];
        let mut actual = [TruePeakLimiter::new(); 2];
        let mut seed = 0x5eed_f00d_u32;
        for frame in 0..16_384_usize {
            for channel in 0..2 {
                let t = (frame + channel * 173) % 1024;
                let sign = if t.is_multiple_of(2) { 1.0 } else { -1.0 };
                let s = match t {
                    0..=127 => sign * QUIET_SAMPLE_MAX,
                    128 | 140 | 153 => sign * 1.75,
                    154..=255 => (t as f32 - 205.0) / 200.0,
                    256..=383 => sign * QUIET_SAMPLE_MAX.next_up(),
                    384..=511 => sign,
                    512..=767 => (t as f32 - 640.0) / 128.0,
                    768 => f32::NAN,
                    769 => f32::INFINITY,
                    770 => f32::NEG_INFINITY,
                    771 => -0.0,
                    772..=935 => {
                        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                        let amplitude = if t < 900 { QUIET_SAMPLE_MAX } else { 1.0 };
                        (seed as i32 as f32 / i32::MAX as f32) * amplitude
                    }
                    _ => 0.0,
                };
                let peak = reference[channel].push(s);
                assert_eq!(
                    detector[channel].push_and_peak(s).to_bits(),
                    peak.to_bits(),
                    "peak frame {frame} channel {channel}"
                );
                let output = reference_output(&mut expected[channel], s, peak);
                assert_eq!(
                    actual[channel].process_sample(s).to_bits(),
                    output.to_bits(),
                    "output frame {frame} channel {channel}"
                );
                assert_eq!(actual[channel].detector.history, detector[channel].history);
            }
        }
    }

    #[test]
    fn quiet_bound_skips_one_warm_stereo_second_and_resets_on_excursion() {
        for phase in ITU_BS1770_4X_POLYPHASE_COEFFS {
            let norm: f64 = phase.iter().map(|c| f64::from(c.abs())).sum();
            // Allow a full epsilon per multiply and add along the longest path.
            let rounding = (1.0 + f64::from(f32::EPSILON)).powi(2 * phase.len() as i32);
            assert!(norm * f64::from(QUIET_SAMPLE_MAX) * rounding < f64::from(LIMITER_KNEE_LINEAR));
        }
        let mut stereo = [TruePeakLimiter::new(); 2];
        for channel in &mut stereo {
            for _ in 1..TRUE_PEAK_TAPS_PER_PHASE {
                channel.process_sample(QUIET_SAMPLE_MAX);
            }
            assert_eq!(channel.detector.fir_windows, 11);
        }
        for _ in 0..MUSIC_RATE_HZ {
            stereo[0].process_sample(QUIET_SAMPLE_MAX);
            stereo[1].process_sample(-QUIET_SAMPLE_MAX);
        }
        for channel in &mut stereo {
            assert_eq!(channel.detector.fir_windows, 11);
            channel.process_sample(-QUIET_SAMPLE_MAX.next_up());
            for _ in 0..TRUE_PEAK_TAPS_PER_PHASE {
                channel.process_sample(0.0);
            }
            assert_eq!(channel.detector.fir_windows, 11 + TRUE_PEAK_TAPS_PER_PHASE);
        }
    }

    fn stereo_impulse_stem(frames: usize, impulse_frame: usize, amp: f32) -> StemBuffer {
        let mut samples = vec![0.0_f32; frames * 2];
        samples[impulse_frame * 2] = amp;
        samples[impulse_frame * 2 + 1] = amp;
        StemBuffer::from_stereo_interleaved(Arc::from(samples)).unwrap()
    }

    fn stereo_dc_stem(frames: usize, left: f32, right: f32) -> StemBuffer {
        let mut samples = Vec::with_capacity(frames * 2);
        for _ in 0..frames {
            samples.push(left);
            samples.push(right);
        }
        StemBuffer::from_stereo_interleaved(Arc::from(samples)).unwrap()
    }

    /// Build a minimal valid 48 kHz MPEG-1 Layer III (128 kbps) frame for `Mp3Clip` integration test.
    fn minimal_48khz_mp3(stereo: bool, frame_count: usize) -> Vec<u8> {
        let mut frame = vec![0_u8; 384];
        frame[0] = 0xFF;
        frame[1] = 0xFB;
        frame[2] = (9 << 4) | (0b01 << 2);
        frame[3] = if stereo { 0x00 } else { 0xC0 };
        let mut stream = Vec::with_capacity(frame.len() * frame_count);
        for _ in 0..frame_count {
            stream.extend_from_slice(&frame);
        }
        stream
    }

    #[test]
    fn invalid_targets_and_tiny_residuals_settle_to_exact_silence() {
        let stems = std::array::from_fn(|_| Some(stereo_dc_stem(17, 0.4, -0.4)));
        let tiny = f32::EPSILON / 2.;
        let mut bus = MusicBusSource::new(stems, [tiny, 0., 1., 0.], 1.).unwrap();
        let controls = bus.controls();
        controls.set_all_targets([f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 2.]);
        assert_eq!(controls.all_targets(), [0., 0., 0., 1.]);
        bus.mix_frame().unwrap();
        assert_eq!(bus.current_stem_gain(StemKind::Pad), 0.);
        for target in [tiny, f32::NAN, 3., f32::INFINITY, -0.5, f32::NEG_INFINITY] {
            controls.set_master_gain(target);
            let expected = if target == tiny {
                tiny
            } else if target == 3. {
                1.
            } else {
                0.
            };
            assert_eq!(controls.master_gain(), expected);
            for _ in 0..2 * MIN_FULL_RAMP_SAMPLES {
                let frame = bus.mix_frame().unwrap();
                assert!(
                    frame
                        .iter()
                        .all(|x| x.is_finite() && x.abs() <= HEADROOM_LINEAR)
                );
            }
            assert_eq!(bus.current_master_gain(), expected);
            if expected == 0. {
                assert_eq!(bus.mix_frame(), Some([0.; 2]));
            }
        }
        assert_eq!(
            StemKind::ALL.map(|s| bus.current_stem_gain(s)),
            controls.all_targets()
        );
    }

    #[test]
    fn music_bus_zero_sample_drift_across_twelve_loop_wraps() {
        const LOOP_FRAMES: usize = 256;
        const IMPULSE_AT: usize = 73;
        const WRAPS: usize = 12;

        // Place distinct impulses at the exact same frame in all 4 stems.
        let stems = [
            Some(stereo_impulse_stem(LOOP_FRAMES, IMPULSE_AT, 0.10)),
            Some(stereo_impulse_stem(LOOP_FRAMES, IMPULSE_AT, 0.15)),
            Some(stereo_impulse_stem(LOOP_FRAMES, IMPULSE_AT, 0.20)),
            Some(stereo_impulse_stem(LOOP_FRAMES, IMPULSE_AT, 0.12)),
        ];
        let mut bus = MusicBusSource::new(stems, [1.0, 1.0, 1.0, 1.0], 1.0).unwrap();
        assert_eq!(bus.channels().get(), 2);
        assert_eq!(bus.sample_rate().get(), 48_000);
        assert_eq!(bus.lookahead_frames(), TRUE_PEAK_LOOKAHEAD_SAMPLES);
        assert!(
            (bus.lookahead_latency().as_secs_f32() * 1_000.0 - TRUE_PEAK_LOOKAHEAD_MS).abs() < 1e-5
        );

        let expected_sum = 0.10 + 0.15 + 0.20 + 0.12;
        assert!(expected_sum < LIMITER_KNEE_LINEAR);

        // Output is shifted by the fixed post-gain lookahead delay (`TRUE_PEAK_LOOKAHEAD_SAMPLES`
        // = 22 frames / 0.458 ms at 48 kHz); cursor and impulse spacing stay locked with 0 drift.
        let total_frames = LOOP_FRAMES * WRAPS;
        let mut impulse_hits = 0_usize;
        for global_frame in 0..total_frames {
            let local = global_frame % LOOP_FRAMES;
            assert_eq!(bus.frame_cursor(), local);
            let [l, r] = bus.mix_frame().unwrap();
            let delayed_hit = global_frame >= TRUE_PEAK_LOOKAHEAD_SAMPLES
                && (global_frame - TRUE_PEAK_LOOKAHEAD_SAMPLES) % LOOP_FRAMES == IMPULSE_AT;
            if delayed_hit {
                assert!(
                    (l - expected_sum).abs() < 1e-6 && (r - expected_sum).abs() < 1e-6,
                    "drift or gain error at wrap {} frame {}: got [{l}, {r}], expected {expected_sum}",
                    global_frame / LOOP_FRAMES,
                    local
                );
                impulse_hits += 1;
            } else {
                assert_eq!(l, 0.0, "unexpected non-zero sample at frame {global_frame}");
                assert_eq!(r, 0.0, "unexpected non-zero sample at frame {global_frame}");
            }
        }

        assert_eq!(impulse_hits, WRAPS);
        assert_eq!(bus.loop_wraps(), WRAPS as u64);
        assert_eq!(bus.frame_cursor(), 0);
        assert_eq!(bus.total_frames_rendered(), total_frames as u64);
    }

    #[test]
    fn music_bus_click_free_crossfade_bounded_delta_linear_and_cosine() {
        const LOOP_FRAMES: usize = 4_800;
        for curve in [RampCurve::Linear, RampCurve::Cosine] {
            // Worst-case DC +0.5 on Pad and -0.5 on Melody: any click shows up immediately in delta.
            let stems = [
                Some(stereo_dc_stem(LOOP_FRAMES, 0.5, 0.5)),
                None,
                Some(stereo_dc_stem(LOOP_FRAMES, -0.5, -0.5)),
                None,
            ];
            let mut bus = MusicBusSource::new(stems, [1.0, 0.0, 0.0, 0.0], 1.0).unwrap();
            bus.set_ramp_curve(curve);

            // Advance past the fixed lookahead delay (`TRUE_PEAK_LOOKAHEAD_SAMPLES` = 22 frames)
            // so the steady-state +0.5 DC signal has emerged from the limiter delay line.
            for _ in 0..TRUE_PEAK_LOOKAHEAD_SAMPLES {
                let [l, r] = bus.mix_frame().unwrap();
                assert_eq!(l, 0.0);
                assert_eq!(r, 0.0);
            }
            let [mut prev_l, mut prev_r] = bus.mix_frame().unwrap();
            assert!((prev_l - 0.5).abs() < 1e-6);

            // Trigger an instantaneous target flip: Pad 1 -> 0, Melody 0 -> 1.
            bus.set_all_targets([0.0, 0.0, 1.0, 0.0]);

            // Two opposing 0.5 stems each stepping at most MAX_GAIN_STEP_PER_SAMPLE can change sum
            // by at most 2 * 0.5 * MAX_GAIN_STEP_PER_SAMPLE = MAX_GAIN_STEP_PER_SAMPLE (+ epsilon).
            let max_allowed_delta = MAX_GAIN_STEP_PER_SAMPLE + 1e-5;
            let mut max_observed_delta = 0.0_f32;
            for _ in 0..4_000 {
                let [l, r] = bus.mix_frame().unwrap();
                assert!(l.is_finite() && r.is_finite());
                let dl = (l - prev_l).abs();
                let dr = (r - prev_r).abs();
                max_observed_delta = max_observed_delta.max(dl).max(dr);
                assert!(
                    dl <= max_allowed_delta && dr <= max_allowed_delta,
                    "curve={curve:?}: click delta exceeded bound: dl={dl}, dr={dr}, max={max_allowed_delta}"
                );
                prev_l = l;
                prev_r = r;
            }
            assert!(
                max_observed_delta > 0.0,
                "crossfade must actually transition"
            );
            assert!(
                (prev_l - (-0.5)).abs() < 1e-5,
                "crossfade did not settle at target -0.5 (got {prev_l})"
            );

            // Reverse mid-ramp (target flip at sample 400) and verify delta stays bounded.
            bus.set_all_targets([1.0, 0.0, 0.0, 0.0]);
            for i in 0..2_400 {
                if i == 400 {
                    bus.set_all_targets([0.0, 0.0, 1.0, 0.0]);
                }
                let [l, r] = bus.mix_frame().unwrap();
                let dl = (l - prev_l).abs();
                let dr = (r - prev_r).abs();
                assert!(
                    dl <= max_allowed_delta && dr <= max_allowed_delta,
                    "curve={curve:?}: mid-ramp reversal click at {i}: dl={dl}, dr={dr}"
                );
                prev_l = l;
                prev_r = r;
            }
        }
    }

    #[test]
    fn music_bus_headroom_soft_limiter_enforces_minus_1_5_dbtp_and_zero_nan() {
        // Verify HEADROOM_LINEAR matches HEADROOM_DBTP (-1.5 dBTP) accurately.
        let expected_linear = 10.0_f64.powf(f64::from(HEADROOM_DBTP) / 20.0) as f32;
        assert!((HEADROOM_LINEAR - expected_linear).abs() < 1e-6);

        // Drive all 4 stems at +1.0 (sum = +4.0) and -1.0 (sum = -4.0) simultaneously.
        let stems = [
            Some(stereo_dc_stem(64, 1.0, -1.0)),
            Some(stereo_dc_stem(64, 1.0, -1.0)),
            Some(stereo_dc_stem(64, 1.0, -1.0)),
            Some(stereo_dc_stem(64, 1.0, -1.0)),
        ];
        let mut bus = MusicBusSource::new(stems, [1.0, 1.0, 1.0, 1.0], 1.0).unwrap();
        for frame in 0..128 {
            let [l, r] = bus.mix_frame().unwrap();
            assert!(l.is_finite() && r.is_finite());
            assert!(
                l.abs() <= HEADROOM_LINEAR && r.abs() <= HEADROOM_LINEAR,
                "headroom exceeded: [{l}, {r}] > {HEADROOM_LINEAR}"
            );
            if frame < TRUE_PEAK_LOOKAHEAD_SAMPLES {
                assert_eq!(l, 0.0);
                assert_eq!(r, 0.0);
            } else {
                assert!(l > LIMITER_KNEE_LINEAR && r < -LIMITER_KNEE_LINEAR);
            }
        }

        // Direct limiter edge checks: NaN, +/-Inf, extreme values, linear unity below knee.
        assert_eq!(soft_limit_headroom(f32::NAN), 0.0);
        assert_eq!(soft_limit_headroom(f32::INFINITY), 0.0);
        assert_eq!(soft_limit_headroom(f32::NEG_INFINITY), 0.0);
        assert_eq!(soft_limit_headroom(0.42), 0.42);
        assert_eq!(soft_limit_headroom(-0.65), -0.65);
        assert!(soft_limit_headroom(1_000.0) <= HEADROOM_LINEAR);
        assert!(soft_limit_headroom(-1_000.0) >= -HEADROOM_LINEAR);
    }

    #[test]
    fn music_bus_zero_heap_allocations_during_mix_and_iterator_next() {
        let stems = [
            Some(stereo_dc_stem(512, 0.25, -0.25)),
            Some(stereo_dc_stem(512, -0.10, 0.10)),
            Some(stereo_dc_stem(512, 0.15, 0.15)),
            Some(stereo_dc_stem(512, 0.05, -0.05)),
        ];
        let mut bus = MusicBusSource::new(stems, [0.8, 0.4, 0.2, 0.1], 0.95).unwrap();
        let controls = bus.controls();

        let alloc_count = heap::allocs(|| {
            controls.set_all_targets([0.2, 0.9, 0.7, 0.5]);
            controls.set_master_gain(0.85);
            let mut acc = 0.0_f32;
            for _ in 0..1_024 {
                if let Some([l, r]) = bus.mix_frame() {
                    acc += l + r;
                }
            }
            controls.set_all_targets([0.0, 0.0, 0.0, 0.0]);
            for _ in 0..2_048 {
                if let Some(sample) = bus.next() {
                    acc += sample;
                }
            }
            std::hint::black_box(acc);
        });
        assert_eq!(
            alloc_count, 0,
            "MusicBusSource hot path allocated {alloc_count} times"
        );
    }

    #[test]
    fn music_bus_rejects_mismatched_and_invalid_stems_and_loads_mp3_clip() {
        let a = stereo_dc_stem(128, 0.2, 0.2);
        let b = stereo_dc_stem(256, 0.2, 0.2);
        assert_eq!(
            MusicBusSource::new([Some(a), Some(b), None, None], [1.0; 4], 1.0).unwrap_err(),
            MusicBusError::FrameCountMismatch {
                stem: StemKind::Pluck,
                found_frames: 256,
                expected_frames: 128,
            }
        );
        assert_eq!(
            MusicBusSource::new([None, None, None, None], [1.0; 4], 1.0).unwrap_err(),
            MusicBusError::NoStemsLoaded
        );
        assert_eq!(
            StemBuffer::from_stereo_interleaved(Arc::from([0.1, 0.2, 0.3])).unwrap_err(),
            MusicBusError::OddStereoSampleCount { samples: 3 }
        );
        assert_eq!(
            StemBuffer::from_stereo_interleaved(Arc::from([0.1, f32::NAN])).unwrap_err(),
            MusicBusError::NonFiniteSample { index: 1 }
        );

        // Interop with `crate::mp3::Mp3Clip` (stereo and mono 48 kHz MP3).
        let stereo_clip = Mp3Clip::decode(&minimal_48khz_mp3(true, 2)).unwrap();
        let stereo_stem = StemBuffer::from_mp3_clip(&stereo_clip).unwrap();
        assert_eq!(stereo_stem.frame_count(), stereo_clip.frame_count());

        let mono_clip = Mp3Clip::decode(&minimal_48khz_mp3(false, 2)).unwrap();
        let mono_stem = StemBuffer::from_mp3_clip(&mono_clip).unwrap();
        assert_eq!(mono_stem.frame_count(), mono_clip.frame_count());
        assert_eq!(mono_stem.samples().len(), mono_clip.frame_count() * 2);

        let mut bus = MusicBusSource::new(
            [Some(stereo_stem), Some(mono_stem), None, None],
            [0.5; 4],
            1.0,
        )
        .unwrap();
        assert_eq!(bus.loop_frames(), stereo_clip.frame_count());
        assert_eq!(bus.total_duration(), None);
        assert!((bus.current_stem_gain(StemKind::Pad) - 0.5).abs() < 1e-6);
        assert!((bus.current_master_gain() - 1.0).abs() < 1e-6);

        let controls = bus.controls();
        controls.set_ramp_curve(RampCurve::Linear);
        assert_eq!(controls.ramp_curve(), RampCurve::Linear);
        controls.set_ramp_duration_ms(40);
        assert_eq!(controls.ramp_samples(), 40 * (MUSIC_RATE_HZ / 1_000));
        bus.set_ramp_duration_ms(25);
        assert_eq!(controls.ramp_samples(), MIN_FULL_RAMP_SAMPLES);
        bus.set_master_gain(0.75);
        assert!((controls.master_gain() - 0.75).abs() < 1e-6);
        assert!((controls.stem_target(StemKind::Pad) - 0.5).abs() < 1e-6);
        assert_eq!(controls.all_targets(), [0.5; MAX_STEMS]);

        assert!(bus.next().unwrap().is_finite());
        assert!(bus.next().unwrap().is_finite());

        // One-shot mode exposes exact total_duration (clip + lookahead delay) and drains
        // the full post-gain lookahead buffer cleanly without truncating trailing frames.
        let mut oneshot = MusicBusSource::new(
            [Some(stereo_dc_stem(4, 0.2, 0.2)), None, None, None],
            [1.0, 0.0, 0.0, 0.0],
            1.0,
        )
        .unwrap();
        oneshot.set_looping(false);
        assert_eq!(
            oneshot.loop_duration(),
            Duration::from_secs_f64(4.0 / f64::from(MUSIC_RATE_HZ))
        );
        let expected_oneshot_frames = 4 + TRUE_PEAK_LOOKAHEAD_SAMPLES;
        assert_eq!(
            oneshot.total_duration(),
            Some(Duration::from_secs_f64(
                expected_oneshot_frames as f64 / f64::from(MUSIC_RATE_HZ)
            ))
        );
        let samples: Vec<f32> = oneshot.collect();
        assert_eq!(samples.len(), expected_oneshot_frames * 2);
        assert!(
            samples[..TRUE_PEAK_LOOKAHEAD_SAMPLES * 2]
                .iter()
                .all(|&s| s == 0.0)
        );
        assert!(
            samples[TRUE_PEAK_LOOKAHEAD_SAMPLES * 2..]
                .iter()
                .all(|&s| (s - 0.2).abs() < 1e-6)
        );
    }

    #[test]
    fn music_bus_mid_ramp_curve_switch_linear_to_cosine_never_exceeds_step_cap() {
        let stem = stereo_dc_stem(64, 0.5, 0.5);
        let mut bus =
            MusicBusSource::new([Some(stem), None, None, None], [0.0; MAX_STEMS], 1.0).unwrap();
        bus.set_ramp_curve(RampCurve::Linear);
        bus.set_stem_target(StemKind::Pad, 1.0);

        let mut prev_gain = bus.current_stem_gain(StemKind::Pad);
        let mut max_step = 0.0_f32;
        let mut converged_frame = None;

        for frame in 0..4_000_usize {
            if frame == 300 {
                bus.set_ramp_curve(RampCurve::Cosine);
            }
            let _ = bus.mix_frame().unwrap();
            let next_gain = bus.current_stem_gain(StemKind::Pad);
            let step = (next_gain - prev_gain).abs();
            max_step = max_step.max(step);
            assert!(
                step <= MAX_GAIN_STEP_PER_SAMPLE,
                "frame {frame}: gain step {step:.9} exceeded MAX_GAIN_STEP_PER_SAMPLE ({MAX_GAIN_STEP_PER_SAMPLE:.9}) (prev={prev_gain:.9}, next={next_gain:.9})"
            );
            prev_gain = next_gain;
            if (next_gain - 1.0).abs() <= f32::EPSILON && converged_frame.is_none() {
                converged_frame = Some(frame);
            }
        }

        assert!(
            converged_frame.is_some(),
            "linear->cosine mid-ramp switch failed to converge to 1.0 (ended at {prev_gain})"
        );
        assert_eq!(bus.current_stem_gain(StemKind::Pad), 1.0);
        assert!(max_step > 0.0 && max_step <= MAX_GAIN_STEP_PER_SAMPLE);

        // Also verify reverse direction (1.0 -> 0.0) switching Cosine -> Linear at frame 300.
        bus.set_ramp_curve(RampCurve::Cosine);
        bus.set_stem_target(StemKind::Pad, 0.0);
        prev_gain = bus.current_stem_gain(StemKind::Pad);
        let mut converged_down = false;
        for frame in 0..4_000_usize {
            if frame == 300 {
                bus.set_ramp_curve(RampCurve::Linear);
            }
            let _ = bus.mix_frame().unwrap();
            let next_gain = bus.current_stem_gain(StemKind::Pad);
            let step = (next_gain - prev_gain).abs();
            assert!(
                step <= MAX_GAIN_STEP_PER_SAMPLE,
                "downward frame {frame}: gain step {step:.9} exceeded MAX_GAIN_STEP_PER_SAMPLE ({MAX_GAIN_STEP_PER_SAMPLE:.9})"
            );
            prev_gain = next_gain;
            if next_gain == 0.0 {
                converged_down = true;
            }
        }
        assert!(
            converged_down,
            "cosine->linear downward switch failed to converge to 0.0 (ended at {prev_gain})"
        );
    }

    #[test]
    fn music_bus_true_peak_4x_bs1770_bounds_intersample_peaks_to_minus_1_5_dbtp() {
        // Construct the classic fs/4 intersample-peak pattern [0.65, 0.65, -0.65, -0.65].
        let pattern = [0.65_f32, 0.65, -0.65, -0.65];
        let mut raw_mono = Vec::with_capacity(256);
        for _ in 0..64 {
            raw_mono.extend_from_slice(&pattern);
        }

        // Confirm raw sample peak is 0.65 (<= HEADROOM_LINEAR) while 4x ITU-R BS.1770-4
        // true peak is > -1.5 dBTP (~-0.73 dBTP steady-state, > 0.91 linear).
        let raw_tp = measure_true_peak_4x(&raw_mono);
        assert!(
            raw_tp > 0.91,
            "expected raw [0.65, 0.65, -0.65, -0.65] 4x true peak > 0.91 (> {HEADROOM_LINEAR}), got {raw_tp}"
        );

        // Run a 4-frame looping stem of [0.65, 0.65, -0.65, -0.65] through MusicBusSource.
        let quad_stem = StemBuffer::from_mono(&pattern).unwrap();
        let mut bus = MusicBusSource::new(
            [Some(quad_stem), None, None, None],
            [1.0, 0.0, 0.0, 0.0],
            1.0,
        )
        .unwrap();

        let mut out_l = Vec::with_capacity(512);
        let mut out_r = Vec::with_capacity(512);
        for _ in 0..512 {
            let [l, r] = bus.mix_frame().unwrap();
            assert!(l.is_finite() && r.is_finite());
            assert!(
                l.abs() <= HEADROOM_LINEAR && r.abs() <= HEADROOM_LINEAR,
                "sample peak exceeded -1.5 dBTP: [{l}, {r}] > {HEADROOM_LINEAR}"
            );
            out_l.push(l);
            out_r.push(r);
        }

        let out_tp_l = measure_true_peak_4x(&out_l);
        let out_tp_r = measure_true_peak_4x(&out_r);
        assert!(
            out_tp_l <= HEADROOM_LINEAR && out_tp_r <= HEADROOM_LINEAR,
            "reconstructed 4x BS.1770-4 true peak exceeded -1.5 dBTP ({HEADROOM_LINEAR}): L={out_tp_l}, R={out_tp_r}"
        );
        // Ensure signal was genuinely limited (not muted).
        assert!(
            out_tp_l > LIMITER_KNEE_LINEAR,
            "true-peak limiter over-attenuated signal: L true peak {out_tp_l}"
        );

        // Also verify full 4-stem overdrive of [1.0, 1.0, -1.0, -1.0] (sum = +/-4.0) stays <= -1.5 dBTP.
        let hot_pattern = [1.0_f32, 1.0, -1.0, -1.0];
        let mut hot_bus = MusicBusSource::new(
            [
                Some(StemBuffer::from_mono(&hot_pattern).unwrap()),
                Some(StemBuffer::from_mono(&hot_pattern).unwrap()),
                Some(StemBuffer::from_mono(&hot_pattern).unwrap()),
                Some(StemBuffer::from_mono(&hot_pattern).unwrap()),
            ],
            [1.0; MAX_STEMS],
            1.0,
        )
        .unwrap();
        let mut hot_out = Vec::with_capacity(512);
        for _ in 0..512 {
            let [l, _] = hot_bus.mix_frame().unwrap();
            assert!(l.abs() <= HEADROOM_LINEAR);
            hot_out.push(l);
        }
        let hot_tp = measure_true_peak_4x(&hot_out);
        assert!(
            hot_tp <= HEADROOM_LINEAR,
            "4-stem quad overdrive 4x true peak exceeded -1.5 dBTP: {hot_tp} > {HEADROOM_LINEAR}"
        );

        // Confirm zero heap allocations when limiting intersample peaks in the audio hot path.
        let allocs = heap::allocs(|| {
            let mut acc = 0.0_f32;
            for _ in 0..512 {
                if let Some([l, r]) = bus.mix_frame() {
                    acc += l + r;
                }
            }
            std::hint::black_box(acc);
        });
        assert_eq!(allocs, 0, "true-peak limiter allocated {allocs} times");
    }

    #[test]
    fn music_bus_mid_window_gain_ramp_impulses_stay_within_minus_1_5_dbtp_zero_allocs() {
        // Blind-review counterexample: 4 stems starting at 0.20 gain, master 1.0,
        // identical +1.0 impulses at frames 21 and 22 (silence elsewhere). After frame 0,
        // raise all stem targets linearly to 1.0. Because the lookahead delay line buffers
        // actual post-gain mixed stereo samples, the mid-window gain ramp is 100% reflected
        // in 4x ITU-R BS.1770-4 true-peak detection and both sample peaks and reconstructed
        // 4x true peaks remain strictly <= HEADROOM_LINEAR (-1.5 dBTP).
        const LOOP_FRAMES: usize = 128;
        let make_double_impulse = || {
            let mut samples = vec![0.0_f32; LOOP_FRAMES * 2];
            for impulse_frame in [21_usize, 22] {
                samples[impulse_frame * 2] = 1.0;
                samples[impulse_frame * 2 + 1] = 1.0;
            }
            StemBuffer::from_stereo_interleaved(Arc::from(samples)).unwrap()
        };

        let mut bus = MusicBusSource::new(
            [
                Some(make_double_impulse()),
                Some(make_double_impulse()),
                Some(make_double_impulse()),
                Some(make_double_impulse()),
            ],
            [0.20; MAX_STEMS],
            1.0,
        )
        .unwrap();
        bus.set_ramp_curve(RampCurve::Linear);
        bus.set_looping(false);

        let expected_frames = LOOP_FRAMES + TRUE_PEAK_LOOKAHEAD_SAMPLES;
        let mut out_l = Vec::with_capacity(expected_frames);
        let mut out_r = Vec::with_capacity(expected_frames);

        // Frame 0 at initial 0.20 gain.
        let [l0, r0] = bus.mix_frame().unwrap();
        assert!(l0.is_finite() && r0.is_finite());
        assert!(l0.abs() <= HEADROOM_LINEAR && r0.abs() <= HEADROOM_LINEAR);
        out_l.push(l0);
        out_r.push(r0);

        // Immediately after frame 0, raise all 4 stem targets to 1.0 using linear ramps.
        bus.set_all_targets([1.0; MAX_STEMS]);

        while let Some([l, r]) = bus.mix_frame() {
            assert!(l.is_finite() && r.is_finite());
            assert!(
                l.abs() <= HEADROOM_LINEAR && r.abs() <= HEADROOM_LINEAR,
                "mid-window ramp sample peak exceeded -1.5 dBTP: [{l}, {r}] > {HEADROOM_LINEAR}"
            );
            out_l.push(l);
            out_r.push(r);
        }
        assert_eq!(out_l.len(), expected_frames);

        let tp_l = measure_true_peak_4x(&out_l);
        let tp_r = measure_true_peak_4x(&out_r);
        assert!(
            tp_l <= HEADROOM_LINEAR && tp_r <= HEADROOM_LINEAR,
            "mid-window gain ramp 4x BS.1770-4 true peak exceeded -1.5 dBTP ({HEADROOM_LINEAR}): L={tp_l}, R={tp_r}"
        );
        // Verify the impulses actually emerged at the lookahead-delayed positions and were limited.
        let impulse_out_0 = out_l[21 + TRUE_PEAK_LOOKAHEAD_SAMPLES];
        let impulse_out_1 = out_l[22 + TRUE_PEAK_LOOKAHEAD_SAMPLES];
        assert!(
            impulse_out_0 > 0.5 && impulse_out_1 > 0.5,
            "expected delayed impulses to emerge cleanly: [{impulse_out_0}, {impulse_out_1}]"
        );
        assert!(
            tp_l > LIMITER_KNEE_LINEAR && tp_r > LIMITER_KNEE_LINEAR,
            "expected impulses to be genuinely limited near ceiling, got L={tp_l}, R={tp_r}"
        );

        // Repeat the exact counterexample inside `heap::allocs` to verify 0 heap allocations.
        let mut zero_alloc_bus = MusicBusSource::new(
            [
                Some(make_double_impulse()),
                Some(make_double_impulse()),
                Some(make_double_impulse()),
                Some(make_double_impulse()),
            ],
            [0.20; MAX_STEMS],
            1.0,
        )
        .unwrap();
        zero_alloc_bus.set_ramp_curve(RampCurve::Linear);
        zero_alloc_bus.set_looping(false);

        let mut max_sample_peak = 0.0_f32;
        let mut detector_l = TruePeakDetector4x::new();
        let mut detector_r = TruePeakDetector4x::new();
        let mut max_tp_l = 0.0_f32;
        let mut max_tp_r = 0.0_f32;
        let allocs = heap::allocs(|| {
            if let Some([l, r]) = zero_alloc_bus.mix_frame() {
                max_sample_peak = max_sample_peak.max(l.abs()).max(r.abs());
                max_tp_l = max_tp_l.max(detector_l.push_and_peak(l));
                max_tp_r = max_tp_r.max(detector_r.push_and_peak(r));
            }
            zero_alloc_bus.set_all_targets([1.0; MAX_STEMS]);
            while let Some([l, r]) = zero_alloc_bus.mix_frame() {
                max_sample_peak = max_sample_peak.max(l.abs()).max(r.abs());
                max_tp_l = max_tp_l.max(detector_l.push_and_peak(l));
                max_tp_r = max_tp_r.max(detector_r.push_and_peak(r));
            }
            for _ in 0..TRUE_PEAK_TAPS_PER_PHASE {
                max_tp_l = max_tp_l.max(detector_l.push_and_peak(0.0));
                max_tp_r = max_tp_r.max(detector_r.push_and_peak(0.0));
            }
        });
        assert_eq!(
            allocs, 0,
            "mid-window ramp true-peak limiter allocated {allocs} times"
        );
        assert!(max_sample_peak <= HEADROOM_LINEAR);
        assert!(max_tp_l <= HEADROOM_LINEAR && max_tp_r <= HEADROOM_LINEAR);
    }

    /// See `live::profile` for the command.
    #[test]
    #[ignore = "release timing profile"]
    fn profile_mix() {
        use crate::live::profile::{FRAMES, Samples};
        let stems = std::array::from_fn(|_| Some(stereo_dc_stem(48_000, 0.4, -0.4)));
        let mut bus = MusicBusSource::new(stems, [0.5; MAX_STEMS], 1.).unwrap();
        let controls = bus.controls();
        for moving in [false, true] {
            let mut samples = Samples::new();
            for n in 0..FRAMES {
                if moving {
                    controls.set_master_gain(if n % 2 == 0 { 0.5 } else { 1. });
                }
                samples.take(|| {
                    for _ in 0..480 {
                        std::hint::black_box(bus.mix_frame());
                    }
                });
            }
            samples.print(if moving {
                "music: mix 10 ms, gain moving"
            } else {
                "music: mix 10 ms, steady"
            });
        }
    }
}
