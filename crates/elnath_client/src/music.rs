//! Adaptive *Ma* (間) silence director, D-Dorian / *Yo* / *In* / Mixolydian scale matrix,
//! and strict `<= 16` priority-weighted voice governor.
//!
//! Strictly presentation-only: deterministic pure state machines using explicit 48 kHz
//! sample clocks (`u64`), never reading wall-clock time or writing to `Journal`, and
//! performing zero steady-state heap allocations.

use crate::music_bus::{
    MAX_STEMS, MUSIC_RATE_HZ, MusicBusControls, MusicBusSource, StemKind, sanitize_gain,
};
use bevy::prelude::Resource;
use elnath_sim::{TimeOfDay, Weather};
use std::f32::consts::TAU;

/// Concert reference pitch A4 (MIDI 69) in Hz, matching `sound.rs`'s D-Dorian chimes.
pub const CONCERT_A4_HZ: f64 = 440.0;
/// MIDI note number for A4 (`440.0 Hz`).
pub const MIDI_A4: u8 = 69;
/// Highest valid MIDI note index (`0..=127`).
pub const MIDI_MAX: u8 = 127;
/// Tonic pitch class for D (`C=0, C#=1, D=2`), matching `sound.rs`'s D5/E5/A5/C6 chimes.
pub const TONIC_D_PITCH_CLASS: u8 = 2;

/// Number of beats in one standard 4/4 musical bar.
pub const BEATS_PER_BAR: u8 = 4;
/// Minimum long-horizon *Ma* ambient silence ratio (`30%`).
#[cfg_attr(not(test), expect(dead_code, reason = "tests only"))]
pub const MA_SILENCE_MIN_RATIO: f32 = 0.30;
/// Maximum long-horizon *Ma* ambient silence ratio (`60%`).
#[cfg_attr(not(test), expect(dead_code, reason = "tests only"))]
pub const MA_SILENCE_MAX_RATIO: f32 = 0.60;
/// Target steady-state *Ma* ambient silence ratio (`45%`).
pub const MA_SILENCE_TARGET_RATIO: f32 = 0.45;
/// Combat intensity threshold at which *Ma* silence yields via a bar-quantized pickup.
pub const COMBAT_BREAK_SILENCE_THRESHOLD: f32 = 0.70;

/// Strict hard upper bound on simultaneously active audio voices.
pub const MAX_ACTIVE_VOICES: usize = 16;

/// Exact 12-TET semitone frequency ratios `2^(k/12)` for `k in 0..12`.
const SEMITONE_RATIOS: [f64; 12] = [
    1.0,
    1.059_463_094_359_295_3,
    1.122_462_048_309_373,
    1.189_207_115_002_721,
    1.259_921_049_894_873_2,
    1.334_839_854_170_034_4,
    std::f64::consts::SQRT_2,
    1.498_307_076_876_681_5,
    1.587_401_051_968_199_4,
    1.681_792_830_507_429,
    1.781_797_436_280_678_5,
    1.887_748_625_363_386_8,
];

/// Compute exact 12-TET frequency in Hz for MIDI note `n` at compile time.
const fn midi_note_hz_f64(midi: u8) -> f64 {
    let clamped = if midi > MIDI_MAX { MIDI_MAX } else { midi };
    let diff = clamped as i32 - MIDI_A4 as i32;
    let octave_shift = diff.div_euclid(12);
    let semitone = diff.rem_euclid(12) as usize;
    let mut hz = CONCERT_A4_HZ * SEMITONE_RATIOS[semitone];
    if octave_shift > 0 {
        let mut i = 0;
        while i < octave_shift {
            hz *= 2.0;
            i += 1;
        }
    } else if octave_shift < 0 {
        let mut i = 0;
        while i < -octave_shift {
            hz *= 0.5;
            i += 1;
        }
    }
    hz
}

const fn build_midi_hz_lut() -> [f32; 128] {
    let mut lut = [0.0_f32; 128];
    let mut i = 0;
    while i < 128 {
        lut[i] = midi_note_hz_f64(i as u8) as f32;
        i += 1;
    }
    lut
}

#[cfg_attr(not(test), expect(dead_code, reason = "tests only"))]
const fn build_midi_phase_inc_lut() -> [f32; 128] {
    let mut lut = [0.0_f32; 128];
    let rate = MUSIC_RATE_HZ as f64;
    let mut i = 0;
    while i < 128 {
        lut[i] = (midi_note_hz_f64(i as u8) / rate) as f32;
        i += 1;
    }
    lut
}

/// Compile-time exact 12-TET MIDI-to-Hz LUT (`A4 = 440.0 Hz`, 128 entries).
pub const MIDI_HZ_LUT: [f32; 128] = build_midi_hz_lut();

/// Compile-time exact MIDI-to-48-kHz normalized phase increment (`cycles / sample`) LUT.
#[cfg_attr(not(test), expect(dead_code, reason = "tests only"))]
pub const MIDI_PHASE_INC_48KHZ_LUT: [f32; 128] = build_midi_phase_inc_lut();

/// Exact frequency in Hz for any MIDI note (`0..=127`, clamped if above 127).
#[inline]
pub const fn midi_to_hz(midi: u8) -> f32 {
    let idx = if midi > MIDI_MAX {
        MIDI_MAX as usize
    } else {
        midi as usize
    };
    MIDI_HZ_LUT[idx]
}

/// Exact normalized oscillator phase increment (`cycles / sample`) at `48_000 Hz`.
#[inline]
#[cfg_attr(not(test), expect(dead_code, reason = "tests only"))]
pub const fn midi_to_phase_inc_48khz(midi: u8) -> f32 {
    let idx = if midi > MIDI_MAX {
        MIDI_MAX as usize
    } else {
        midi as usize
    };
    MIDI_PHASE_INC_48KHZ_LUT[idx]
}

/// Exact angular frequency (`radians / sample`) at `48_000 Hz`.
#[inline]
#[cfg_attr(not(test), expect(dead_code, reason = "tests only"))]
pub fn midi_to_rad_per_sample_48khz(midi: u8) -> f32 {
    TAU * midi_to_phase_inc_48khz(midi)
}

/// Musical scales rooted on D (`pitch class = 2`), aligned with `sound.rs`'s D-Dorian chimes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ScaleMode {
    /// D Dorian: `D, E, F, G, A, B, C` (`[0, 2, 3, 5, 7, 9, 10]`).
    DDorian,
    /// D *Yo* pentatonic (bright anhemitonic): `D, E, G, A, B` (`[0, 2, 5, 7, 9]`).
    YoPentatonic,
    /// D *In* (*In-sen*) pentatonic (nocturnal): `D, Eb, G, A, C` (`[0, 1, 5, 7, 10]`).
    InPentatonic,
    /// D Mixolydian (radiant daylight): `D, E, F#, G, A, B, C` (`[0, 2, 4, 5, 7, 9, 10]`).
    Mixolydian,
}

const D_DORIAN_INTERVALS: [u8; 7] = [0, 2, 3, 5, 7, 9, 10];
const YO_PENTATONIC_INTERVALS: [u8; 5] = [0, 2, 5, 7, 9];
const IN_PENTATONIC_INTERVALS: [u8; 5] = [0, 1, 5, 7, 10];
const MIXOLYDIAN_INTERVALS: [u8; 7] = [0, 2, 4, 5, 7, 9, 10];

impl ScaleMode {
    /// All four supported modal scales.
    #[cfg_attr(not(test), expect(dead_code, reason = "tests only"))]
    pub const ALL: [Self; 4] = [
        Self::DDorian,
        Self::YoPentatonic,
        Self::InPentatonic,
        Self::Mixolydian,
    ];

    /// Semitone intervals above tonic D (`0..12`).
    #[inline]
    pub const fn intervals(self) -> &'static [u8] {
        match self {
            Self::DDorian => &D_DORIAN_INTERVALS,
            Self::YoPentatonic => &YO_PENTATONIC_INTERVALS,
            Self::InPentatonic => &IN_PENTATONIC_INTERVALS,
            Self::Mixolydian => &MIXOLYDIAN_INTERVALS,
        }
    }

    /// 12-bit pitch-class membership mask relative to tonic D.
    #[inline]
    pub const fn relative_mask(self) -> u16 {
        match self {
            Self::DDorian => {
                (1 << 0) | (1 << 2) | (1 << 3) | (1 << 5) | (1 << 7) | (1 << 9) | (1 << 10)
            }
            Self::YoPentatonic => (1 << 0) | (1 << 2) | (1 << 5) | (1 << 7) | (1 << 9),
            Self::InPentatonic => (1 << 0) | (1 << 1) | (1 << 5) | (1 << 7) | (1 << 10),
            Self::Mixolydian => {
                (1 << 0) | (1 << 2) | (1 << 4) | (1 << 5) | (1 << 7) | (1 << 9) | (1 << 10)
            }
        }
    }

    /// Returns `true` when `midi` belongs to this scale (`0..=127`).
    #[inline]
    pub const fn contains_midi(self, midi: u8) -> bool {
        if midi > MIDI_MAX {
            return false;
        }
        let rel = (midi + 12 - TONIC_D_PITCH_CLASS) % 12;
        (self.relative_mask() & (1_u16 << rel)) != 0
    }

    /// Quantize any MIDI note to the nearest in-scale note in `0..=127`.
    ///
    /// Deterministic tie-breaking resolves equidistant notes downward toward gravity.
    #[inline]
    pub const fn quantize_midi(self, midi: u8) -> u8 {
        let clamped = if midi > MIDI_MAX { MIDI_MAX } else { midi };
        if self.contains_midi(clamped) {
            return clamped;
        }
        let mut offset = 1_u8;
        while offset <= 6 {
            if clamped >= offset {
                let down = clamped - offset;
                if self.contains_midi(down) {
                    return down;
                }
            }
            if clamped <= MIDI_MAX - offset {
                let up = clamped + offset;
                if self.contains_midi(up) {
                    return up;
                }
            }
            offset += 1;
        }
        clamped
    }

    /// Quantize a fractional MIDI pitch to the nearest in-scale note in `0..=127`.
    ///
    /// Compares adjacent permitted scale pitches directly against `fractional_midi`
    /// rather than rounding to semitones first. Equidistant ties resolve downward.
    #[inline]
    #[cfg_attr(not(test), expect(dead_code, reason = "tests only"))]
    pub fn quantize_midi_f64(self, fractional_midi: f64) -> u8 {
        if !fractional_midi.is_finite() {
            return 62;
        }
        if fractional_midi <= 0.0 {
            return self.quantize_midi(0);
        }
        if fractional_midi >= f64::from(MIDI_MAX) {
            return self.quantize_midi(MIDI_MAX);
        }

        let floor_note = fractional_midi.floor() as u8;
        let ceil_note = fractional_midi.ceil() as u8;

        let mut lower: Option<u8> = None;
        let mut n = floor_note;
        loop {
            if self.contains_midi(n) {
                lower = Some(n);
                break;
            }
            if n == 0 {
                break;
            }
            n -= 1;
        }

        let mut upper: Option<u8> = None;
        let mut m = ceil_note;
        while m <= MIDI_MAX {
            if self.contains_midi(m) {
                upper = Some(m);
                break;
            }
            if m == MIDI_MAX {
                break;
            }
            m += 1;
        }

        match (lower, upper) {
            (Some(lo), Some(hi)) => {
                let d_lo = fractional_midi - f64::from(lo);
                let d_hi = f64::from(hi) - fractional_midi;
                if d_lo <= d_hi { lo } else { hi }
            }
            (Some(lo), None) => lo,
            (None, Some(hi)) => hi,
            (None, None) => self.quantize_midi(floor_note),
        }
    }

    /// Quantize an arbitrary frequency in Hz to the nearest in-scale 48 kHz LUT frequency.
    ///
    /// Compares adjacent permitted scale pitches directly against the fractional MIDI
    /// position rather than rounding to semitones first. Non-finite or non-positive
    /// inputs safely return tonic D4 (`MIDI 62`).
    #[inline]
    #[cfg_attr(not(test), expect(dead_code, reason = "tests only"))]
    pub fn quantize_hz(self, hz: f32) -> f32 {
        if !hz.is_finite() || hz <= 0.0 {
            return midi_to_hz(62);
        }
        let approx_midi = 69.0 + 12.0 * (f64::from(hz) / CONCERT_A4_HZ).log2();
        midi_to_hz(self.quantize_midi_f64(approx_midi))
    }

    /// Map `(octave, degree)` onto a valid in-scale MIDI note (`octave = 4, degree = 0` -> D4 = 62).
    #[inline]
    pub const fn degree_midi(self, octave: i8, degree: i16) -> u8 {
        let iv = self.intervals();
        let len = iv.len() as i16;
        let oct_delta = degree.div_euclid(len) as i32;
        let idx = degree.rem_euclid(len) as usize;
        let base_d = (octave as i32 + 1) * 12 + TONIC_D_PITCH_CLASS as i32;
        let raw = base_d + oct_delta * 12 + iv[idx] as i32;
        if raw < 0 {
            self.quantize_midi(0)
        } else if raw > MIDI_MAX as i32 {
            self.quantize_midi(MIDI_MAX)
        } else {
            raw as u8
        }
    }

    /// Returns `true` when two notes are both in-scale and free of harsh vertical dissonance
    /// (no minor-second `1`, major-seventh `11`, or tritone `6` interval mod 12).
    #[inline]
    #[cfg_attr(not(test), expect(dead_code, reason = "tests only"))]
    pub const fn is_consonant_pair(self, midi_a: u8, midi_b: u8) -> bool {
        if !self.contains_midi(midi_a) || !self.contains_midi(midi_b) {
            return false;
        }
        let interval = midi_a.abs_diff(midi_b) % 12;
        interval != 1 && interval != 6 && interval != 11
    }

    /// Quantize `companion_midi` into `self` while guaranteeing zero vertical dissonance
    /// against `anchor_midi` (avoids minor-2nd, major-7th, and tritone clashes).
    #[inline]
    #[cfg_attr(not(test), expect(dead_code, reason = "tests only"))]
    pub const fn harmonize_consonant(self, anchor_midi: u8, companion_midi: u8) -> u8 {
        let anchor = self.quantize_midi(anchor_midi);
        let candidate = self.quantize_midi(companion_midi);
        if self.is_consonant_pair(anchor, candidate) {
            return candidate;
        }
        let mut offset = 1_u8;
        while offset <= 12 {
            if candidate >= offset {
                let down = candidate - offset;
                if self.is_consonant_pair(anchor, down) {
                    return down;
                }
            }
            if candidate <= MIDI_MAX - offset {
                let up = candidate + offset;
                if self.is_consonant_pair(anchor, up) {
                    return up;
                }
            }
            offset += 1;
        }
        anchor
    }

    /// Select the canonical scale mode for a given world context.
    #[inline]
    pub fn for_context(time: TimeOfDay, weather: Weather, combat_intensity: f32) -> Self {
        let combat = sanitize_gain(combat_intensity);
        if combat >= COMBAT_BREAK_SILENCE_THRESHOLD {
            return Self::DDorian;
        }
        match (time, weather) {
            (TimeOfDay::Night, _) | (_, Weather::Storm) => Self::InPentatonic,
            (TimeOfDay::Midday, Weather::Clear | Weather::Breeze) => Self::Mixolydian,
            (TimeOfDay::Dawn | TimeOfDay::Morning, Weather::Clear | Weather::Breeze) => {
                Self::YoPentatonic
            }
            _ => Self::DDorian,
        }
    }
}

/// Supported tempos whose 4/4 beats and bars divide `48_000 Hz` with zero sample remainder.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u16)]
pub enum TempoBpm {
    /// 72 BPM (`40_000` samples/beat, `160_000` samples/bar at 48 kHz).
    #[cfg_attr(not(test), expect(dead_code, reason = "tests only"))]
    Bpm72 = 72,
    /// 80 BPM (`36_000` samples/beat, `144_000` samples/bar at 48 kHz).
    Bpm80 = 80,
    /// 90 BPM (`32_000` samples/beat, `128_000` samples/bar at 48 kHz).
    #[cfg_attr(not(test), expect(dead_code, reason = "tests only"))]
    Bpm90 = 90,
    /// 96 BPM (`30_000` samples/beat, `120_000` samples/bar at 48 kHz).
    #[cfg_attr(not(test), expect(dead_code, reason = "tests only"))]
    Bpm96 = 96,
    /// 120 BPM (`24_000` samples/beat, `96_000` samples/bar at 48 kHz).
    #[cfg_attr(not(test), expect(dead_code, reason = "tests only"))]
    Bpm120 = 120,
}

impl TempoBpm {
    /// All five exact-48-kHz bar-quantizable tempos.
    #[cfg_attr(not(test), expect(dead_code, reason = "tests only"))]
    pub const ALL: [Self; 5] = [
        Self::Bpm72,
        Self::Bpm80,
        Self::Bpm90,
        Self::Bpm96,
        Self::Bpm120,
    ];

    /// Tempo in beats per minute.
    #[inline]
    #[cfg_attr(not(test), expect(dead_code, reason = "tests only"))]
    pub const fn bpm(self) -> u16 {
        self as u16
    }

    /// Exact number of 48 kHz samples per quarter-note beat (zero remainder).
    #[inline]
    pub const fn samples_per_beat(self) -> u64 {
        (MUSIC_RATE_HZ as u64 * 60) / (self as u64)
    }

    /// Exact number of 48 kHz samples per 4/4 bar (zero remainder).
    #[inline]
    pub const fn samples_per_bar(self) -> u64 {
        self.samples_per_beat() * (BEATS_PER_BAR as u64)
    }

    /// Checked earliest bar downbeat at or after `current_sample`.
    /// Returns `None` if the next bar boundary would overflow `u64::MAX`.
    #[inline]
    pub const fn checked_next_bar_boundary(self, current_sample: u64) -> Option<u64> {
        let bar = self.samples_per_bar();
        let rem = current_sample % bar;
        if rem == 0 {
            Some(current_sample)
        } else {
            current_sample.checked_add(bar - rem)
        }
    }

    /// Earliest bar downbeat at or after `current_sample` (saturating at `u64::MAX`).
    #[inline]
    #[cfg_attr(not(test), expect(dead_code, reason = "tests only"))]
    pub const fn next_bar_boundary(self, current_sample: u64) -> u64 {
        match self.checked_next_bar_boundary(current_sample) {
            Some(boundary) => boundary,
            None => u64::MAX,
        }
    }

    /// Checked strictly future bar downbeat after `current_sample`.
    /// Returns `None` if the following bar boundary would overflow `u64::MAX`.
    #[inline]
    #[cfg_attr(not(test), expect(dead_code, reason = "tests only"))]
    pub const fn checked_following_bar_boundary(self, current_sample: u64) -> Option<u64> {
        let bar = self.samples_per_bar();
        let rem = current_sample % bar;
        current_sample.checked_add(bar - rem)
    }

    /// Strictly future bar downbeat after `current_sample` (saturating at `u64::MAX`).
    #[inline]
    #[cfg_attr(not(test), expect(dead_code, reason = "tests only"))]
    pub const fn following_bar_boundary(self, current_sample: u64) -> u64 {
        match self.checked_following_bar_boundary(current_sample) {
            Some(boundary) => boundary,
            None => u64::MAX,
        }
    }

    /// Checked exact 48 kHz sample position for a bar-quantized pickup transition
    /// occurring `pickup_beats` before a bar downbeat (`pickup_beats` clamped to `0..BEATS_PER_BAR`).
    ///
    /// Guarantees `pickup_sample >= current_sample` and
    /// `(pickup_sample + pickup_beats * samples_per_beat) % samples_per_bar == 0`,
    /// returning `None` if no bar-aligned pickup fits within `u64::MAX`.
    #[inline]
    pub const fn checked_next_pickup_sample(
        self,
        current_sample: u64,
        pickup_beats: u8,
    ) -> Option<u64> {
        let clamped_beats = if pickup_beats >= BEATS_PER_BAR {
            BEATS_PER_BAR - 1
        } else {
            pickup_beats
        };
        let pickup_offset = (clamped_beats as u64) * self.samples_per_beat();
        let min_downbeat = match current_sample.checked_add(pickup_offset) {
            Some(v) => v,
            None => return None,
        };
        let downbeat = match self.checked_next_bar_boundary(min_downbeat) {
            Some(v) => v,
            None => return None,
        };
        Some(downbeat - pickup_offset)
    }

    /// Compute the exact 48 kHz sample position for a bar-quantized pickup transition
    /// occurring `pickup_beats` before a bar downbeat (`pickup_beats` clamped to `0..BEATS_PER_BAR`).
    ///
    /// Never returns a timestamp earlier than `current_sample`; saturates at `u64::MAX`
    /// when no further bar-aligned pickup fits before clock overflow.
    #[inline]
    #[cfg_attr(not(test), expect(dead_code, reason = "tests only"))]
    pub const fn next_pickup_sample(self, current_sample: u64, pickup_beats: u8) -> u64 {
        match self.checked_next_pickup_sample(current_sample, pickup_beats) {
            Some(sample) => sample,
            None => u64::MAX,
        }
    }

    /// Recommended tempo for a world context.
    #[inline]
    #[cfg_attr(not(test), expect(dead_code, reason = "tests only"))]
    pub fn for_context(time: TimeOfDay, weather: Weather, combat_intensity: f32) -> Self {
        let combat = sanitize_gain(combat_intensity);
        if combat >= COMBAT_BREAK_SILENCE_THRESHOLD {
            return Self::Bpm120;
        }
        if combat >= 0.35 || weather == Weather::Storm {
            return Self::Bpm96;
        }
        match time {
            TimeOfDay::Night => Self::Bpm72,
            TimeOfDay::Dawn | TimeOfDay::Dusk => Self::Bpm80,
            TimeOfDay::Morning => Self::Bpm90,
            TimeOfDay::Midday => Self::Bpm96,
        }
    }
}

/// World and combat inputs steering [`MaDirector`] stem selection and phrasing.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MusicContext {
    pub time: TimeOfDay,
    pub weather: Weather,
    /// Normalized combat intensity in `[0.0, 1.0]`.
    pub combat_intensity: f32,
}

impl Default for MusicContext {
    fn default() -> Self {
        Self {
            time: TimeOfDay::Morning,
            weather: Weather::Clear,
            combat_intensity: 0.0,
        }
    }
}

/// Current phase of the *Ma* silence and phrasing state machine.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MaPhase {
    /// Musical phrase actively sounding according to context stem targets.
    ActivePhrase,
    /// Bar-quantized anacrusis pickup leading directly into an active phrase downbeat.
    Pickup,
    /// Intentional *Ma* ambient silence between musical phrases (`[0.0; 4]` stem targets).
    MaSilence,
}

/// Deterministic SplitMix64 step for phrase/silence bar variation (zero OS entropy).
#[inline]
fn next_u64(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// Compute context-sensitive `[Pad, Pluck, Melody, Percussion]` stem gains for an active phrase.
pub fn stem_targets_for_context(context: MusicContext) -> [f32; MAX_STEMS] {
    let combat = sanitize_gain(context.combat_intensity);

    let [mut pad, mut pluck, mut melody, mut percussion] = match context.time {
        TimeOfDay::Dawn => [0.65_f32, 0.55, 0.35, 0.0],
        TimeOfDay::Morning => [0.60, 0.70, 0.65, 0.12],
        TimeOfDay::Midday => [0.65, 0.75, 0.80, 0.22],
        TimeOfDay::Dusk => [0.75, 0.55, 0.60, 0.0],
        TimeOfDay::Night => [0.55, 0.45, 0.25, 0.0],
    };

    match context.weather {
        Weather::Clear => {}
        Weather::Breeze => {
            pluck += 0.05;
        }
        Weather::Rain => {
            pad *= 1.05;
            pluck *= 0.85;
            melody *= 0.75;
        }
        Weather::Storm => {
            pad *= 1.10;
            pluck *= 0.65;
            melody *= 0.85;
            percussion += 0.15;
        }
    }

    if combat > 0.0 {
        pad *= 1.0 - 0.20 * combat;
        pluck = pluck + (0.85 - pluck) * (0.65 * combat);
        melody = melody + (0.95 - melody) * (0.75 * combat);
        percussion = (percussion + 0.90 * combat).min(0.95);
    }

    [
        sanitize_gain(pad),
        sanitize_gain(pluck),
        sanitize_gain(melody),
        sanitize_gain(percussion),
    ]
}

/// Deterministic *Ma* silence and bar-quantized adaptive music director.
#[derive(Resource, Clone, Debug)]
pub struct MaDirector {
    rng_state: u64,
    tempo: TempoBpm,
    pending_tempo: Option<TempoBpm>,
    /// Independent bar-quantized timestamp where `pending_tempo` takes effect.
    next_tempo_change_sample: Option<u64>,
    pickup_beats: u8,
    phase: MaPhase,
    context: MusicContext,
    scale: ScaleMode,
    /// Total 48 kHz samples elapsed since director start.
    elapsed_samples: u64,
    /// Sample position where the current tempo's bar grid began.
    bar_origin_sample: u64,
    /// Exact 48 kHz sample position of the next scheduled phase transition.
    next_transition_sample: u64,
    /// Ambient downbeat during silence. A combat pickup only commits its earlier
    /// downbeat once it actually starts, so a passing threat can be cancelled.
    scheduled_downbeat_sample: u64,
    /// Cumulative 48 kHz samples spent in `MaPhase::MaSilence`.
    silence_samples: u64,
    /// Cumulative 48 kHz samples spent in `ActivePhrase` or `Pickup`.
    active_samples: u64,
    /// Ambient-eligible 48 kHz samples elapsed while `combat_intensity < COMBAT_BREAK_SILENCE_THRESHOLD`.
    ambient_elapsed_samples: u64,
    /// Ambient-eligible 48 kHz samples spent in `MaPhase::MaSilence`.
    ambient_silence_samples: u64,
    /// Cumulative 48 kHz samples spent under high combat (`combat_intensity >= COMBAT_BREAK_SILENCE_THRESHOLD`).
    combat_samples: u64,
    /// Count of completed bar-quantized pickup transitions.
    pickup_count: u64,
    /// Set once no further bar boundary fits within `u64::MAX`; prevents infinite progress loops.
    clock_exhausted: bool,
}

impl MaDirector {
    /// Create a new deterministic [`MaDirector`] starting on bar 0 in `ActivePhrase`.
    pub fn new(seed: u64, tempo: TempoBpm, initial_context: MusicContext) -> Self {
        let mut rng_state = seed ^ 0x517C_C1B7_2722_0A95;
        let initial_bars = 6 + (next_u64(&mut rng_state) % 3); // 6..=8 bars
        let next_transition_sample = initial_bars * tempo.samples_per_bar();
        let sanitized_context = MusicContext {
            time: initial_context.time,
            weather: initial_context.weather,
            combat_intensity: sanitize_gain(initial_context.combat_intensity),
        };
        let scale = ScaleMode::for_context(
            sanitized_context.time,
            sanitized_context.weather,
            sanitized_context.combat_intensity,
        );
        Self {
            rng_state,
            tempo,
            pending_tempo: None,
            next_tempo_change_sample: None,
            pickup_beats: 1,
            phase: MaPhase::ActivePhrase,
            context: sanitized_context,
            scale,
            elapsed_samples: 0,
            bar_origin_sample: 0,
            next_transition_sample,
            scheduled_downbeat_sample: 0,
            silence_samples: 0,
            active_samples: 0,
            ambient_elapsed_samples: 0,
            ambient_silence_samples: 0,
            combat_samples: 0,
            pickup_count: 0,
            clock_exhausted: false,
        }
    }

    #[inline]
    fn is_high_combat(&self) -> bool {
        self.context.combat_intensity >= COMBAT_BREAK_SILENCE_THRESHOLD
    }

    /// Configure how many beats before the bar downbeat a pickup transition starts (`0..4`).
    ///
    /// If called during `MaPhase::MaSilence`, recomputes the scheduled transition from the
    /// already-scheduled bar downbeat so the director never enters `ActivePhrase` early.
    #[cfg_attr(not(test), expect(dead_code, reason = "tests only"))]
    pub fn set_pickup_beats(&mut self, beats: u8) {
        self.pickup_beats = beats.min(BEATS_PER_BAR - 1);
        if self.phase == MaPhase::MaSilence && !self.clock_exhausted {
            self.recompute_silence_transition();
        }
    }

    /// Request a tempo change that takes effect cleanly on the very next bar boundary.
    #[cfg_attr(not(test), expect(dead_code, reason = "tests only"))]
    pub fn request_tempo(&mut self, tempo: TempoBpm) {
        if self.clock_exhausted || tempo == self.tempo {
            self.pending_tempo = None;
            self.next_tempo_change_sample = None;
            return;
        }
        let rel_elapsed = self.elapsed_samples.saturating_sub(self.bar_origin_sample);
        if let Some(rel_next_bar) = self.tempo.checked_following_bar_boundary(rel_elapsed)
            && let Some(at_sample) = self.bar_origin_sample.checked_add(rel_next_bar)
        {
            self.pending_tempo = Some(tempo);
            self.next_tempo_change_sample = Some(at_sample);
        } else {
            self.pending_tempo = None;
            self.next_tempo_change_sample = None;
        }
    }

    /// Update world/combat context. High combat schedules an immediate bar-quantized
    /// pickup out of *Ma* silence without breaking bar alignment.
    pub fn set_context(&mut self, context: MusicContext) {
        let was_high = self.is_high_combat();
        self.context = MusicContext {
            time: context.time,
            weather: context.weather,
            combat_intensity: sanitize_gain(context.combat_intensity),
        };
        self.scale = ScaleMode::for_context(
            self.context.time,
            self.context.weather,
            self.context.combat_intensity,
        );

        if self.phase == MaPhase::MaSilence
            && !self.clock_exhausted
            && was_high != self.is_high_combat()
        {
            self.recompute_silence_transition();
        }
    }

    /// Active tempo.
    #[inline]
    #[cfg_attr(not(test), expect(dead_code, reason = "tests only"))]
    pub fn tempo(&self) -> TempoBpm {
        self.tempo
    }

    /// Sample position where the current tempo's bar grid began.
    #[inline]
    #[cfg_attr(not(test), expect(dead_code, reason = "tests only"))]
    pub fn bar_origin_sample(&self) -> u64 {
        self.bar_origin_sample
    }

    /// Exact 48 kHz sample position of a pending next-bar tempo switch, if any.
    #[inline]
    #[cfg_attr(not(test), expect(dead_code, reason = "tests only"))]
    pub fn next_tempo_change_sample(&self) -> Option<u64> {
        self.next_tempo_change_sample
    }

    /// Active modal scale.
    #[inline]
    #[cfg_attr(not(test), expect(dead_code, reason = "tests only"))]
    pub fn scale(&self) -> ScaleMode {
        self.scale
    }

    /// Current *Ma* phrasing phase.
    #[inline]
    #[cfg_attr(not(test), expect(dead_code, reason = "tests only"))]
    pub fn phase(&self) -> MaPhase {
        self.phase
    }

    /// Elapsed 48 kHz sample clock.
    #[inline]
    #[cfg_attr(not(test), expect(dead_code, reason = "tests only"))]
    pub fn elapsed_samples(&self) -> u64 {
        self.elapsed_samples
    }

    /// Exact 48 kHz sample position of the next scheduled phase transition.
    #[inline]
    #[cfg_attr(not(test), expect(dead_code, reason = "tests only"))]
    pub fn next_transition_sample(&self) -> u64 {
        self.next_transition_sample
    }

    /// Number of completed bar-quantized pickup transitions.
    #[inline]
    #[cfg_attr(not(test), expect(dead_code, reason = "tests only"))]
    pub fn pickup_count(&self) -> u64 {
        self.pickup_count
    }

    /// Ambient-eligible (non-combat) 48 kHz samples elapsed.
    #[inline]
    #[cfg_attr(not(test), expect(dead_code, reason = "tests only"))]
    pub fn ambient_elapsed_samples(&self) -> u64 {
        self.ambient_elapsed_samples
    }

    /// Ambient-eligible (non-combat) 48 kHz samples spent in *Ma* silence.
    #[inline]
    #[cfg_attr(not(test), expect(dead_code, reason = "tests only"))]
    pub fn ambient_silence_samples(&self) -> u64 {
        self.ambient_silence_samples
    }

    /// Cumulative 48 kHz samples spent under high combat.
    #[inline]
    #[cfg_attr(not(test), expect(dead_code, reason = "tests only"))]
    pub fn combat_samples(&self) -> u64 {
        self.combat_samples
    }

    /// Returns `true` once the 48 kHz `u64` sample clock has exhausted all representable
    /// bar boundaries near `u64::MAX`.
    #[inline]
    #[cfg_attr(not(test), expect(dead_code, reason = "tests only"))]
    pub fn is_clock_exhausted(&self) -> bool {
        self.clock_exhausted
    }

    /// Cumulative fraction of ambient-eligible (non-combat) elapsed samples spent in
    /// *Ma* silence (`0.0..=1.0`).
    #[inline]
    pub fn silence_ratio(&self) -> f32 {
        if self.ambient_elapsed_samples == 0 {
            return 0.0;
        }
        (self.ambient_silence_samples as f64 / self.ambient_elapsed_samples as f64) as f32
    }

    /// Current stem target gains `[Pad, Pluck, Melody, Percussion]` for the active phase.
    pub fn current_stem_targets(&self) -> [f32; MAX_STEMS] {
        match self.phase {
            MaPhase::MaSilence => [0.0; MAX_STEMS],
            MaPhase::Pickup => {
                let full = stem_targets_for_context(self.context);
                let combat = sanitize_gain(self.context.combat_intensity);
                [
                    sanitize_gain(full[StemKind::Pad.index()] * 0.45),
                    sanitize_gain(full[StemKind::Pluck.index()] * 0.55),
                    0.0,
                    sanitize_gain(full[StemKind::Percussion.index()] * (0.40 * combat)),
                ]
            }
            MaPhase::ActivePhrase => stem_targets_for_context(self.context),
        }
    }

    /// Push the director's current stem targets into lock-free [`MusicBusControls`].
    #[inline]
    pub fn apply_to_controls(&self, controls: &MusicBusControls) {
        controls.set_all_targets(self.current_stem_targets());
    }

    /// Push the director's current stem targets directly into a [`MusicBusSource`].
    #[inline]
    #[cfg_attr(not(test), expect(dead_code, reason = "tests only"))]
    pub fn apply_to_bus(&self, bus: &MusicBusSource) {
        bus.set_all_targets(self.current_stem_targets());
    }

    #[inline]
    fn record_elapsed(&mut self, step: u64) {
        match self.phase {
            MaPhase::MaSilence => {
                self.silence_samples = self.silence_samples.saturating_add(step);
            }
            MaPhase::ActivePhrase | MaPhase::Pickup => {
                self.active_samples = self.active_samples.saturating_add(step);
            }
        }
        if self.is_high_combat() {
            self.combat_samples = self.combat_samples.saturating_add(step);
        } else {
            self.ambient_elapsed_samples = self.ambient_elapsed_samples.saturating_add(step);
            if self.phase == MaPhase::MaSilence {
                self.ambient_silence_samples = self.ambient_silence_samples.saturating_add(step);
            }
        }
        self.elapsed_samples = self.elapsed_samples.saturating_add(step);
    }

    #[inline]
    fn enter_clock_exhausted(&mut self) {
        self.clock_exhausted = true;
        self.pending_tempo = None;
        self.next_tempo_change_sample = None;
        self.next_transition_sample = u64::MAX;
        self.scheduled_downbeat_sample = u64::MAX;
    }

    #[inline]
    fn recompute_silence_transition(&mut self) {
        let pickup_offset = u64::from(self.pickup_beats) * self.tempo.samples_per_beat();
        self.next_transition_sample = self
            .scheduled_downbeat_sample
            .checked_sub(pickup_offset)
            .filter(|&at| at >= self.elapsed_samples)
            .unwrap_or(self.scheduled_downbeat_sample);
        if self.is_high_combat()
            && let Some(pickup) = self.tempo.checked_next_pickup_sample(
                self.elapsed_samples - self.bar_origin_sample,
                self.pickup_beats,
            )
            && let Some(at) = self.bar_origin_sample.checked_add(pickup)
            && at < self.next_transition_sample
        {
            self.next_transition_sample = at;
        }
    }

    fn apply_pending_tempo_at_current_sample(&mut self) {
        self.next_tempo_change_sample = None;
        let Some(new_tempo) = self.pending_tempo.take() else {
            return;
        };
        let old_bar = self.tempo.samples_per_bar();
        let new_bar = new_tempo.samples_per_bar();
        self.tempo = new_tempo;
        self.bar_origin_sample = self.elapsed_samples;

        match self.phase {
            MaPhase::ActivePhrase => {
                if self.next_transition_sample > self.elapsed_samples {
                    let remaining_samples = self.next_transition_sample - self.elapsed_samples;
                    let remaining_bars = remaining_samples.div_ceil(old_bar).max(1);
                    if let Some(new_span) = remaining_bars.checked_mul(new_bar)
                        && let Some(new_transition) = self.elapsed_samples.checked_add(new_span)
                    {
                        self.next_transition_sample = new_transition;
                    } else {
                        self.enter_clock_exhausted();
                    }
                }
            }
            MaPhase::MaSilence => {
                if self.scheduled_downbeat_sample > self.elapsed_samples {
                    let remaining_samples = self.scheduled_downbeat_sample - self.elapsed_samples;
                    let remaining_bars = remaining_samples.div_ceil(old_bar).max(1);
                    if let Some(new_span) = remaining_bars.checked_mul(new_bar)
                        && let Some(new_downbeat) = self.elapsed_samples.checked_add(new_span)
                    {
                        self.scheduled_downbeat_sample = new_downbeat;
                        self.recompute_silence_transition();
                    } else {
                        self.enter_clock_exhausted();
                    }
                }
            }
            MaPhase::Pickup => {}
        }
    }

    /// Advance the director deterministically by `delta_samples` at `48_000 Hz`.
    ///
    /// Processes every intervening bar, tempo, and pickup boundary in exact sample order
    /// with zero heap allocations, and terminates cleanly if the `u64` clock is exhausted.
    pub fn advance(&mut self, delta_samples: u64) {
        let mut remaining = delta_samples;
        while remaining > 0 {
            if self.clock_exhausted {
                let headroom = u64::MAX - self.elapsed_samples;
                let step = remaining.min(headroom);
                if step > 0 {
                    self.record_elapsed(step);
                }
                break;
            }

            let next_event = match self.next_tempo_change_sample {
                Some(tempo_at) => self.next_transition_sample.min(tempo_at),
                None => self.next_transition_sample,
            };
            let to_event = next_event.saturating_sub(self.elapsed_samples);
            let step = remaining.min(to_event);

            if step > 0 {
                self.record_elapsed(step);
                remaining -= step;
            }

            let mut handled_event = false;
            if let Some(tempo_at) = self.next_tempo_change_sample
                && self.elapsed_samples >= tempo_at
            {
                self.apply_pending_tempo_at_current_sample();
                handled_event = true;
            }

            if !self.clock_exhausted && self.elapsed_samples >= self.next_transition_sample {
                self.handle_transition();
                handled_event = true;
            }

            if self.elapsed_samples == u64::MAX || (step == 0 && !handled_event) {
                self.enter_clock_exhausted();
                break;
            }
        }
    }

    fn handle_transition(&mut self) {
        match self.phase {
            MaPhase::ActivePhrase => {
                // In sustained high combat, continue directly into another active phrase.
                if self.is_high_combat() {
                    let phrase_bars = self.choose_phrase_bars();
                    if let Some(span) = phrase_bars.checked_mul(self.tempo.samples_per_bar())
                        && let Some(next_at) = self.elapsed_samples.checked_add(span)
                    {
                        self.next_transition_sample = next_at;
                    } else {
                        self.enter_clock_exhausted();
                    }
                    return;
                }

                let silence_bars = self.choose_silence_bars();
                let bar = self.tempo.samples_per_bar();
                let Some(silence_total) = silence_bars.checked_mul(bar) else {
                    self.enter_clock_exhausted();
                    return;
                };
                let Some(downbeat) = self.elapsed_samples.checked_add(silence_total) else {
                    self.enter_clock_exhausted();
                    return;
                };
                self.phase = MaPhase::MaSilence;
                self.scheduled_downbeat_sample = downbeat;
                self.recompute_silence_transition();
            }
            MaPhase::MaSilence => {
                if self.pickup_beats > 0 && self.elapsed_samples < self.scheduled_downbeat_sample {
                    self.phase = MaPhase::Pickup;
                    let offset = u64::from(self.pickup_beats) * self.tempo.samples_per_beat();
                    self.scheduled_downbeat_sample = self.elapsed_samples + offset;
                    self.next_transition_sample = self.scheduled_downbeat_sample;
                    self.pickup_count = self.pickup_count.saturating_add(1);
                } else {
                    self.phase = MaPhase::ActivePhrase;
                    self.pickup_count = self.pickup_count.saturating_add(1);
                    let phrase_bars = self.choose_phrase_bars();
                    if let Some(span) = phrase_bars.checked_mul(self.tempo.samples_per_bar())
                        && let Some(next_at) = self.elapsed_samples.checked_add(span)
                    {
                        self.next_transition_sample = next_at;
                    } else {
                        self.enter_clock_exhausted();
                    }
                }
            }
            MaPhase::Pickup => {
                self.phase = MaPhase::ActivePhrase;
                let phrase_bars = self.choose_phrase_bars();
                if let Some(span) = phrase_bars.checked_mul(self.tempo.samples_per_bar())
                    && let Some(next_at) = self.elapsed_samples.checked_add(span)
                {
                    self.next_transition_sample = next_at;
                } else {
                    self.enter_clock_exhausted();
                }
            }
        }
    }

    fn choose_phrase_bars(&mut self) -> u64 {
        let jitter = next_u64(&mut self.rng_state) % 3; // 0..=2
        let ratio = self.silence_ratio();
        if self.ambient_elapsed_samples > 0 && ratio < 0.36 {
            // Keep phrases slightly shorter when silence has fallen below target band.
            5 + (jitter % 2)
        } else if self.ambient_elapsed_samples > 0 && ratio > 0.54 {
            // Lengthen phrase when silence has drifted toward the upper cap.
            8 + jitter
        } else {
            6 + jitter
        }
    }

    fn choose_silence_bars(&mut self) -> u64 {
        let jitter = next_u64(&mut self.rng_state) % 3; // 0..=2
        if self.ambient_elapsed_samples == 0 {
            return 5 + jitter;
        }
        let context_target = match (self.context.time, self.context.weather) {
            (TimeOfDay::Night | TimeOfDay::Dawn, _) => 0.49_f32,
            (_, Weather::Rain) => 0.48_f32,
            (TimeOfDay::Midday, Weather::Clear) => 0.41_f32,
            _ => MA_SILENCE_TARGET_RATIO,
        };
        let ratio = self.silence_ratio();
        if ratio < context_target - 0.06 {
            7 + jitter // 7..=9 bars to recover silence ratio
        } else if ratio > context_target + 0.06 {
            4 + (jitter % 2) // 4..=5 bars to prevent exceeding 60%
        } else {
            5 + jitter // 5..=7 bars steady-state
        }
    }
}

/// Priority tiers for [`VoiceGovernor`], ordered strictly
/// `Critical > Combat > Dialogue > Ambience > Foley`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub enum VoicePriority {
    Foley = 0,
    Ambience = 1,
    #[cfg_attr(not(test), expect(dead_code, reason = "tests only"))]
    Dialogue = 2,
    Combat = 3,
    Critical = 4,
}

/// Unique non-zero handle assigned to an active voice in [`VoiceGovernor`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct VoiceId(pub u64);

/// Metadata tracked for one active slot inside [`VoiceGovernor`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VoiceSlot {
    pub id: VoiceId,
    pub priority: VoicePriority,
    pub started_sample: u64,
    pub sequence: u64,
    pub duration_samples: Option<u64>,
    pub tag: u32,
}

/// Outcome of requesting a voice slot from [`VoiceGovernor`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VoiceOutcome {
    /// Placed into an empty voice slot.
    Allocated { id: VoiceId, slot_index: usize },
    /// Cap was full (`16` active); stole the lowest-priority then oldest active voice.
    Stolen {
        id: VoiceId,
        slot_index: usize,
        evicted: VoiceSlot,
    },
    /// Cap was full (`16` active) and every active voice has strictly higher priority.
    Rejected,
}

/// Fixed-capacity `<= 16` voice governor with deterministic priority-weighted stealing
/// and zero heap allocations.
#[derive(Clone, Debug)]
pub struct VoiceGovernor {
    slots: [Option<VoiceSlot>; MAX_ACTIVE_VOICES],
    active_count: usize,
    next_id: u64,
    next_sequence: u64,
}

impl Default for VoiceGovernor {
    fn default() -> Self {
        Self::new()
    }
}

impl VoiceGovernor {
    /// Construct an empty [`VoiceGovernor`] (stack-only, zero heap allocations).
    #[inline]
    pub const fn new() -> Self {
        Self {
            slots: [None; MAX_ACTIVE_VOICES],
            active_count: 0,
            next_id: 1,
            next_sequence: 0,
        }
    }

    /// Number of currently active voices (always `<= MAX_ACTIVE_VOICES`).
    #[inline]
    #[cfg_attr(not(test), expect(dead_code, reason = "tests only"))]
    pub const fn active_count(&self) -> usize {
        self.active_count
    }

    /// Inspect slot at `index` (`0..MAX_ACTIVE_VOICES`).
    #[inline]
    #[cfg_attr(not(test), expect(dead_code, reason = "tests only"))]
    pub fn slot(&self, index: usize) -> Option<VoiceSlot> {
        self.slots.get(index).copied().flatten()
    }

    /// Look up an active voice by [`VoiceId`].
    #[inline]
    #[cfg_attr(not(test), expect(dead_code, reason = "tests only"))]
    pub fn find(&self, id: VoiceId) -> Option<(usize, VoiceSlot)> {
        for (idx, maybe_slot) in self.slots.iter().enumerate() {
            if let Some(slot) = *maybe_slot
                && slot.id == id
            {
                return Some((idx, slot));
            }
        }
        None
    }

    /// Iterate over all currently active voices in slot order (zero allocations).
    #[inline]
    #[cfg_attr(not(test), expect(dead_code, reason = "tests only"))]
    pub fn active_slots(&self) -> impl Iterator<Item = VoiceSlot> + '_ {
        self.slots.iter().filter_map(|slot| *slot)
    }

    /// Clear all active voices.
    #[inline]
    #[cfg_attr(not(test), expect(dead_code, reason = "tests only"))]
    pub fn clear(&mut self) {
        self.slots = [None; MAX_ACTIVE_VOICES];
        self.active_count = 0;
    }

    /// Expire any active finite-duration voice whose end sample is `<= now_sample`.
    /// Returns the number of expired voices.
    #[inline]
    #[cfg_attr(not(test), expect(dead_code, reason = "tests only"))]
    pub fn expire_finished(&mut self, now_sample: u64) -> usize {
        let mut expired = 0_usize;
        for entry in &mut self.slots {
            if let Some(slot) = *entry
                && let Some(dur) = slot.duration_samples
                && now_sample >= slot.started_sample.saturating_add(dur)
            {
                *entry = None;
                self.active_count = self.active_count.saturating_sub(1);
                expired += 1;
            }
        }
        expired
    }

    /// Release a specific voice by [`VoiceId`], returning its slot if it was active.
    #[inline]
    pub fn release(&mut self, id: VoiceId) -> Option<VoiceSlot> {
        for entry in &mut self.slots {
            if let Some(slot) = *entry
                && slot.id == id
            {
                *entry = None;
                self.active_count = self.active_count.saturating_sub(1);
                return Some(slot);
            }
        }
        None
    }

    /// Request a voice slot at `now_sample`.
    ///
    /// - If a free slot exists (`active_count < 16`), allocates the lowest free index.
    /// - If all 16 slots are occupied, selects the victim minimizing
    ///   `(priority, started_sample, sequence, slot_index)`:
    ///   - If `priority >= victim.priority`, steals the victim slot deterministically.
    ///   - Otherwise returns [`VoiceOutcome::Rejected`].
    #[inline]
    pub fn request(
        &mut self,
        priority: VoicePriority,
        now_sample: u64,
        duration_samples: Option<u64>,
        tag: u32,
    ) -> VoiceOutcome {
        // First try an empty slot.
        if let Some(idx) = self.slots.iter().position(Option::is_none) {
            let slot = self.make_slot(priority, now_sample, duration_samples, tag);
            self.slots[idx] = Some(slot);
            self.active_count += 1;
            return VoiceOutcome::Allocated {
                id: slot.id,
                slot_index: idx,
            };
        }

        // All 16 slots full: find lowest-priority, then oldest, then earliest-sequence victim.
        let mut victim: Option<(usize, VoiceSlot)> = None;
        for (idx, maybe_slot) in self.slots.iter().enumerate() {
            let Some(candidate) = *maybe_slot else {
                continue;
            };
            let is_better_victim = match victim {
                None => true,
                Some((best_idx, best)) => {
                    (
                        candidate.priority,
                        candidate.started_sample,
                        candidate.sequence,
                        idx,
                    ) < (best.priority, best.started_sample, best.sequence, best_idx)
                }
            };
            if is_better_victim {
                victim = Some((idx, candidate));
            }
        }

        let Some((victim_idx, evicted)) = victim else {
            return VoiceOutcome::Rejected;
        };

        if priority < evicted.priority {
            return VoiceOutcome::Rejected;
        }

        let replacement = self.make_slot(priority, now_sample, duration_samples, tag);
        self.slots[victim_idx] = Some(replacement);
        VoiceOutcome::Stolen {
            id: replacement.id,
            slot_index: victim_idx,
            evicted,
        }
    }

    #[inline]
    fn is_id_occupied(&self, id: VoiceId) -> bool {
        self.slots
            .iter()
            .any(|maybe_slot| matches!(maybe_slot, Some(slot) if slot.id == id))
    }

    #[inline]
    fn allocate_id(&mut self) -> VoiceId {
        let mut candidate = self.next_id.max(1);
        // At most MAX_ACTIVE_VOICES slots can be occupied, so this finishes in <= 17 iterations.
        while self.is_id_occupied(VoiceId(candidate)) {
            candidate = candidate.wrapping_add(1).max(1);
        }
        self.next_id = candidate.wrapping_add(1).max(1);
        VoiceId(candidate)
    }

    /// Compact all active slots' sequence numbers to `0..count` while preserving their
    /// exact relative creation order, preventing `u64::MAX` wraparound from inverting
    /// equal-timestamp eviction priority (stack-only, zero heap allocations).
    fn rebase_sequences(&mut self) {
        let mut active_indices = [0_usize; MAX_ACTIVE_VOICES];
        let mut count = 0_usize;
        for (idx, maybe_slot) in self.slots.iter().enumerate() {
            if maybe_slot.is_some() {
                active_indices[count] = idx;
                count += 1;
            }
        }
        for i in 1..count {
            let key_idx = active_indices[i];
            let Some(key_seq) = self.slots[key_idx].map(|s| s.sequence) else {
                continue;
            };
            let mut j = i;
            while j > 0 {
                let prev_idx = active_indices[j - 1];
                let Some(prev_seq) = self.slots[prev_idx].map(|s| s.sequence) else {
                    break;
                };
                if prev_seq <= key_seq {
                    break;
                }
                active_indices[j] = prev_idx;
                j -= 1;
            }
            active_indices[j] = key_idx;
        }
        for (new_seq, &slot_idx) in active_indices[..count].iter().enumerate() {
            if let Some(slot) = &mut self.slots[slot_idx] {
                slot.sequence = new_seq as u64;
            }
        }
        self.next_sequence = count as u64;
    }

    #[inline]
    fn make_slot(
        &mut self,
        priority: VoicePriority,
        started_sample: u64,
        duration_samples: Option<u64>,
        tag: u32,
    ) -> VoiceSlot {
        if self.next_sequence == u64::MAX {
            self.rebase_sequences();
        }
        let id = self.allocate_id();
        let sequence = self.next_sequence;
        self.next_sequence += 1;
        VoiceSlot {
            id,
            priority,
            started_sample,
            sequence,
            duration_samples,
            tag,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::heap;

    #[test]
    fn music_ma_director_enforces_30_to_60_percent_silence_over_10_minutes() {
        const TEN_MIN_SAMPLES: u64 = 10 * 60 * MUSIC_RATE_HZ as u64;
        const STEP_SAMPLES: u64 = 2_400; // 50 ms director ticks

        let scenarios = [
            (
                101_u64,
                TempoBpm::Bpm72,
                MusicContext {
                    time: TimeOfDay::Night,
                    weather: Weather::Clear,
                    combat_intensity: 0.0,
                },
            ),
            (
                202_u64,
                TempoBpm::Bpm80,
                MusicContext {
                    time: TimeOfDay::Dusk,
                    weather: Weather::Rain,
                    combat_intensity: 0.0,
                },
            ),
            (
                303_u64,
                TempoBpm::Bpm90,
                MusicContext {
                    time: TimeOfDay::Morning,
                    weather: Weather::Breeze,
                    combat_intensity: 0.1,
                },
            ),
            (
                404_u64,
                TempoBpm::Bpm96,
                MusicContext {
                    time: TimeOfDay::Midday,
                    weather: Weather::Clear,
                    combat_intensity: 0.0,
                },
            ),
            (
                505_u64,
                TempoBpm::Bpm120,
                MusicContext {
                    time: TimeOfDay::Dawn,
                    weather: Weather::Clear,
                    combat_intensity: 0.0,
                },
            ),
        ];

        for (seed, tempo, context) in scenarios {
            let mut director = MaDirector::new(seed, tempo, context);
            let mut silent_target_ticks = 0_u64;
            let mut total_ticks = 0_u64;

            let mut elapsed = 0_u64;
            while elapsed < TEN_MIN_SAMPLES {
                let dt = STEP_SAMPLES.min(TEN_MIN_SAMPLES - elapsed);
                director.advance(dt);
                elapsed += dt;
                total_ticks += 1;

                let targets = director.current_stem_targets();
                for g in targets {
                    assert!(g.is_finite() && (0.0..=1.0).contains(&g));
                }
                if director.phase() == MaPhase::MaSilence {
                    assert_eq!(targets, [0.0; MAX_STEMS]);
                    silent_target_ticks += 1;
                }
            }

            let ratio = director.silence_ratio();
            assert!(
                (MA_SILENCE_MIN_RATIO..=MA_SILENCE_MAX_RATIO).contains(&ratio),
                "seed={seed} tempo={tempo:?}: silence ratio {ratio:.4} outside [0.30, 0.60]"
            );
            assert!(
                director.pickup_count() >= 5,
                "seed={seed} tempo={tempo:?}: expected multiple bar-quantized pickups, got {}",
                director.pickup_count()
            );
            assert!(silent_target_ticks > 0 && silent_target_ticks < total_ticks);
        }
    }

    #[test]
    fn music_bar_quantized_pickup_alignment_across_all_supported_bpms() {
        for tempo in TempoBpm::ALL {
            let beat = tempo.samples_per_beat();
            let bar = tempo.samples_per_bar();

            // Exact integer division at 48 kHz with zero remainder.
            assert_eq!(beat * u64::from(tempo.bpm()), MUSIC_RATE_HZ as u64 * 60);
            assert_eq!(bar, beat * u64::from(BEATS_PER_BAR));
            assert_eq!(tempo.following_bar_boundary(0), bar);
            assert_eq!(tempo.following_bar_boundary(bar), 2 * bar);
            assert_eq!(tempo.following_bar_boundary(bar + 1), 2 * bar);

            // Arbitrary mid-bar positions quantize to exact bar/pickup points.
            for pickup_beats in 0..BEATS_PER_BAR {
                for probe in [0_u64, 1, 777, beat - 1, beat, beat + 123, bar - 1, bar + 55] {
                    let pickup_sample = tempo.next_pickup_sample(probe, pickup_beats);
                    assert!(pickup_sample >= probe);
                    let downbeat = pickup_sample + u64::from(pickup_beats) * beat;
                    assert_eq!(
                        downbeat % bar,
                        0,
                        "tempo={tempo:?} pickup_beats={pickup_beats} probe={probe}: downbeat {downbeat} not bar-aligned"
                    );
                }
            }

            // Exercise live MaDirector transition alignment from MaSilence -> Pickup -> ActivePhrase.
            let mut director = MaDirector::new(42, tempo, MusicContext::default());
            director.set_pickup_beats(1);

            // Step until entering MaSilence.
            while director.phase() != MaPhase::MaSilence {
                director.advance(1_000);
            }
            // Trigger high combat at an arbitrary mid-bar sample offset.
            director.advance(1_337);
            director.set_context(MusicContext {
                time: TimeOfDay::Dusk,
                weather: Weather::Storm,
                combat_intensity: 0.9,
            });
            let scheduled_pickup = director.next_transition_sample();
            assert_eq!(
                (scheduled_pickup + beat) % bar,
                0,
                "tempo={tempo:?}: combat pickup sample {scheduled_pickup} not aligned 1 beat before downbeat"
            );

            // Advance straight to the pickup, verify Pickup phase, then 1 beat to exact downbeat.
            let to_pickup = scheduled_pickup - director.elapsed_samples();
            director.advance(to_pickup);
            assert_eq!(director.phase(), MaPhase::Pickup);

            director.advance(beat);
            assert_eq!(director.phase(), MaPhase::ActivePhrase);
            assert_eq!(
                director.elapsed_samples() % bar,
                0,
                "tempo={tempo:?}: ActivePhrase entry not aligned to bar downbeat"
            );
        }
    }

    #[test]
    fn music_scale_mode_lut_matches_sound_chimes_and_quantizes_without_dissonance() {
        // Alignment with `sound.rs::synth_nocturne` D-Dorian chime tuning (D3, A3, D4, D5, E5, A5, C6).
        let chime_checks = [
            (50_u8, 146.83_f32), // D3
            (57_u8, 220.00_f32), // A3
            (62_u8, 293.66_f32), // D4
            (74_u8, 587.33_f32), // D5
            (76_u8, 659.25_f32), // E5
            (81_u8, 880.00_f32), // A5
            (84_u8, 1046.5_f32), // C6
        ];
        for (midi, sound_hz) in chime_checks {
            let lut_hz = midi_to_hz(midi);
            assert!(
                (lut_hz - sound_hz).abs() < 0.02,
                "MIDI {midi} LUT {lut_hz} Hz drifted from sound.rs {sound_hz} Hz"
            );
            assert!(ScaleMode::DDorian.contains_midi(midi));
            let inc = midi_to_phase_inc_48khz(midi);
            assert!((inc * MUSIC_RATE_HZ as f32 - lut_hz).abs() < 1e-3);
            let rad = midi_to_rad_per_sample_48khz(midi);
            assert!((rad - TAU * inc).abs() < 1e-6);
        }

        // Verify scale intervals and diatonic degree mapping (including octave wrap & negative degrees).
        assert_eq!(ScaleMode::DDorian.intervals().len(), 7);
        assert_eq!(ScaleMode::YoPentatonic.intervals().len(), 5);
        assert_eq!(ScaleMode::InPentatonic.intervals().len(), 5);
        assert_eq!(ScaleMode::Mixolydian.intervals().len(), 7);
        assert_eq!(ScaleMode::DDorian.degree_midi(4, 0), 62); // D4
        assert_eq!(ScaleMode::DDorian.degree_midi(4, 7), 74); // D5
        assert_eq!(ScaleMode::DDorian.degree_midi(4, -7), 50); // D3
        assert_eq!(ScaleMode::YoPentatonic.degree_midi(4, 2), 67); // G4
        assert_eq!(ScaleMode::InPentatonic.degree_midi(4, 1), 63); // Eb4
        assert_eq!(ScaleMode::Mixolydian.degree_midi(4, 2), 66); // F#4

        // Verify all 128 MIDI notes match exact 12-TET formula and quantize cleanly in every mode.
        for midi in 0..=MIDI_MAX {
            let expected = (440.0_f64 * 2.0_f64.powf((f64::from(midi) - 69.0) / 12.0)) as f32;
            let actual = midi_to_hz(midi);
            assert!(
                (actual - expected).abs() <= expected * 1e-6 + 1e-6,
                "MIDI {midi}: LUT {actual} != {expected}"
            );

            for mode in ScaleMode::ALL {
                let q = mode.quantize_midi(midi);
                assert!(mode.contains_midi(q));
                // Idempotent once quantized.
                assert_eq!(mode.quantize_midi(q), q);
                // Distance to nearest scale tone is bounded (<= 2 semitones for 5/7-note scales).
                assert!(q.abs_diff(midi) <= 2);
            }
        }

        // Verify exact mode memberships around D4 (MIDI 62).
        // D Dorian: D(62), E(64), F(65), G(67), A(69), B(71), C(72)
        for n in [62, 64, 65, 67, 69, 71, 72] {
            assert!(ScaleMode::DDorian.contains_midi(n));
        }
        assert!(!ScaleMode::DDorian.contains_midi(63)); // Eb not in D Dorian
        assert!(!ScaleMode::DDorian.contains_midi(66)); // F# not in D Dorian

        // Yo pentatonic: D(62), E(64), G(67), A(69), B(71) — strict subset of D Dorian.
        for n in [62, 64, 67, 69, 71] {
            assert!(ScaleMode::YoPentatonic.contains_midi(n));
            assert!(ScaleMode::DDorian.contains_midi(n));
        }
        assert!(!ScaleMode::YoPentatonic.contains_midi(65)); // F omitted
        assert!(!ScaleMode::YoPentatonic.contains_midi(72)); // C omitted

        // In pentatonic: D(62), Eb(63), G(67), A(69), C(72).
        for n in [62, 63, 67, 69, 72] {
            assert!(ScaleMode::InPentatonic.contains_midi(n));
        }
        assert!(!ScaleMode::InPentatonic.contains_midi(64)); // E omitted

        // Mixolydian: D(62), E(64), F#(66), G(67), A(69), B(71), C(72).
        assert!(ScaleMode::Mixolydian.contains_midi(66));
        assert!(!ScaleMode::Mixolydian.contains_midi(65));

        // Zero-dissonance harmonization across all modes and chromatic inputs.
        for mode in ScaleMode::ALL {
            for anchor in 48..=72 {
                for companion in 48..=84 {
                    let h = mode.harmonize_consonant(anchor, companion);
                    let q_anchor = mode.quantize_midi(anchor);
                    assert!(
                        mode.is_consonant_pair(q_anchor, h),
                        "mode={mode:?} anchor={q_anchor} harmonized={h} produced dissonance"
                    );
                }
            }
        }

        // Frequency quantization rejects NaN/<=0 safely.
        assert_eq!(ScaleMode::DDorian.quantize_hz(f32::NAN), midi_to_hz(62));
        assert_eq!(ScaleMode::DDorian.quantize_hz(-10.0), midi_to_hz(62));
        assert_eq!(ScaleMode::DDorian.quantize_hz(588.0), midi_to_hz(74));
    }

    #[test]
    fn music_voice_governor_enforces_cap_16_priority_stealing_and_zero_allocs() {
        // Priority ordering invariant.
        assert!(VoicePriority::Critical > VoicePriority::Combat);
        assert!(VoicePriority::Combat > VoicePriority::Dialogue);
        assert!(VoicePriority::Dialogue > VoicePriority::Ambience);
        assert!(VoicePriority::Ambience > VoicePriority::Foley);

        let mut gov = VoiceGovernor::new();

        // Fill all 16 slots with mixed priorities and explicit timestamps.
        let mut oldest_foley_id = None;
        let mut second_foley_id = None;
        for i in 0..MAX_ACTIVE_VOICES {
            let prio = match i {
                0..=3 => VoicePriority::Critical,
                4..=7 => VoicePriority::Combat,
                8..=10 => VoicePriority::Dialogue,
                11..=13 => VoicePriority::Ambience,
                _ => VoicePriority::Foley, // indices 14, 15
            };
            let ts = 1_000 + (i as u64) * 100;
            let outcome = gov.request(prio, ts, Some(48_000), i as u32);
            match outcome {
                VoiceOutcome::Allocated { id, slot_index } => {
                    assert_eq!(slot_index, i);
                    if i == 14 {
                        oldest_foley_id = Some(id);
                    } else if i == 15 {
                        second_foley_id = Some(id);
                    }
                }
                other => panic!("expected Allocated for slot {i}, got {other:?}"),
            }
        }
        assert_eq!(gov.active_count(), MAX_ACTIVE_VOICES);

        // Requesting Combat must steal the lowest-priority then oldest voice (slot 14, Foley).
        match gov.request(VoicePriority::Combat, 5_000, Some(24_000), 100) {
            VoiceOutcome::Stolen {
                slot_index,
                evicted,
                ..
            } => {
                assert_eq!(slot_index, 14);
                assert_eq!(evicted.id, oldest_foley_id.unwrap());
                assert_eq!(evicted.priority, VoicePriority::Foley);
            }
            other => panic!("expected Stolen(slot 14), got {other:?}"),
        }
        assert_eq!(gov.active_count(), MAX_ACTIVE_VOICES);

        // Next Dialogue request steals the remaining Foley voice (slot 15).
        match gov.request(VoicePriority::Dialogue, 5_100, Some(24_000), 101) {
            VoiceOutcome::Stolen {
                slot_index,
                evicted,
                ..
            } => {
                assert_eq!(slot_index, 15);
                assert_eq!(evicted.id, second_foley_id.unwrap());
            }
            other => panic!("expected Stolen(slot 15), got {other:?}"),
        }
        assert_eq!(gov.active_count(), MAX_ACTIVE_VOICES);

        // Now lowest priority in the governor is Ambience; a new Foley request MUST be rejected!
        assert_eq!(
            gov.request(VoicePriority::Foley, 5_200, Some(4_800), 102),
            VoiceOutcome::Rejected
        );
        assert_eq!(gov.active_count(), MAX_ACTIVE_VOICES);

        // Verify slot inspection, ID lookup, active iterator, and clear().
        let slot0 = gov.slot(0).unwrap();
        assert_eq!(gov.find(slot0.id), Some((0, slot0)));
        assert_eq!(gov.active_slots().count(), MAX_ACTIVE_VOICES);
        gov.clear();
        assert_eq!(gov.active_count(), 0);
        assert!(gov.slot(0).is_none());
        assert!(gov.find(slot0.id).is_none());

        // Verify deterministic tie-breaking on identical priority + identical timestamp:
        // lower sequence wins eviction first.
        let mut tie_gov = VoiceGovernor::new();
        let mut first_id = None;
        for i in 0..MAX_ACTIVE_VOICES {
            if let VoiceOutcome::Allocated { id, .. } =
                tie_gov.request(VoicePriority::Ambience, 9_999, None, i as u32)
                && i == 0
            {
                first_id = Some(id);
            }
        }
        match tie_gov.request(VoicePriority::Ambience, 9_999, None, 999) {
            VoiceOutcome::Stolen {
                slot_index,
                evicted,
                ..
            } => {
                assert_eq!(slot_index, 0);
                assert_eq!(evicted.id, first_id.unwrap());
                assert_eq!(evicted.sequence, 0);
            }
            other => panic!("expected deterministic sequence-0 eviction, got {other:?}"),
        }

        // Zero heap allocations across steady-state request/steal/expire/release churn.
        let allocs = heap::allocs(|| {
            let mut hot = VoiceGovernor::new();
            for step in 0..500_u64 {
                let prio = match step % 5 {
                    0 => VoicePriority::Foley,
                    1 => VoicePriority::Ambience,
                    2 => VoicePriority::Dialogue,
                    3 => VoicePriority::Combat,
                    _ => VoicePriority::Critical,
                };
                let outcome = hot.request(prio, step * 480, Some(4_800), step as u32);
                assert!(hot.active_count() <= MAX_ACTIVE_VOICES);
                if step % 7 == 0 {
                    hot.expire_finished(step * 480);
                }
                if let VoiceOutcome::Allocated { id, .. } = outcome
                    && step % 11 == 0
                {
                    hot.release(id);
                }
            }
            std::hint::black_box(hot.active_count());
        });
        assert_eq!(allocs, 0, "VoiceGovernor allocated {allocs} times");
    }

    #[test]
    fn music_director_context_stem_selection_and_zero_alloc_advance() {
        let night_calm = stem_targets_for_context(MusicContext {
            time: TimeOfDay::Night,
            weather: Weather::Clear,
            combat_intensity: 0.0,
        });
        let high_combat = stem_targets_for_context(MusicContext {
            time: TimeOfDay::Midday,
            weather: Weather::Storm,
            combat_intensity: 1.0,
        });
        assert_eq!(night_calm[StemKind::Percussion.index()], 0.0);
        assert!(high_combat[StemKind::Percussion.index()] > 0.85);
        assert!(high_combat[StemKind::Melody.index()] > night_calm[StemKind::Melody.index()]);

        // Tempo and scale selection by context + bar-quantized tempo transition + MusicBus wiring.
        assert_eq!(
            TempoBpm::for_context(TimeOfDay::Night, Weather::Clear, 0.0),
            TempoBpm::Bpm72
        );
        assert_eq!(
            TempoBpm::for_context(TimeOfDay::Midday, Weather::Clear, 0.9),
            TempoBpm::Bpm120
        );

        let mut director = MaDirector::new(77, TempoBpm::Bpm90, MusicContext::default());
        assert_eq!(director.tempo(), TempoBpm::Bpm90);
        assert_eq!(director.scale(), ScaleMode::YoPentatonic);
        director.request_tempo(TempoBpm::Bpm120);
        // Tempo remains 90 BPM until the very next bar boundary fires.
        assert_eq!(director.tempo(), TempoBpm::Bpm90);
        assert_eq!(
            director.next_tempo_change_sample(),
            Some(TempoBpm::Bpm90.samples_per_bar())
        );
        director.advance(TempoBpm::Bpm90.samples_per_bar());
        assert_eq!(director.tempo(), TempoBpm::Bpm120);
        assert_eq!(
            director.bar_origin_sample(),
            TempoBpm::Bpm90.samples_per_bar()
        );
        // Advance to the re-quantized MaSilence boundary on the new 120 BPM bar grid.
        let to_silence = director.next_transition_sample() - director.elapsed_samples();
        director.advance(to_silence);
        assert_eq!(director.phase(), MaPhase::MaSilence);
        // After a mid-session tempo switch, combat pickup aligns to the new tempo's bar grid.
        let origin = director.bar_origin_sample();
        director.advance(1_234);
        director.set_context(MusicContext {
            time: TimeOfDay::Dusk,
            weather: Weather::Storm,
            combat_intensity: 0.95,
        });
        let pickup = director.next_transition_sample();
        let beat = TempoBpm::Bpm120.samples_per_beat();
        let bar = TempoBpm::Bpm120.samples_per_bar();
        assert_eq!((pickup - origin + beat) % bar, 0);

        // Apply targets to both MusicBusSource and MusicBusControls cleanly.
        let stem = crate::music_bus::StemBuffer::from_mono(&[0.25_f32; 256]).unwrap();
        let bus =
            MusicBusSource::new([Some(stem), None, None, None], [0.0; MAX_STEMS], 1.0).unwrap();
        let controls = bus.controls();
        director.apply_to_controls(&controls);
        assert_eq!(controls.all_targets(), director.current_stem_targets());
        director.apply_to_bus(&bus);
        assert_eq!(controls.all_targets(), director.current_stem_targets());

        // Zero heap allocations during steady-state MaDirector updates.
        let allocs = heap::allocs(|| {
            for i in 0..1_000_u64 {
                if i % 200 == 0 {
                    director.set_context(MusicContext {
                        time: TimeOfDay::Dusk,
                        weather: Weather::Rain,
                        combat_intensity: 0.2,
                    });
                }
                director.advance(2_400);
                director.apply_to_controls(&controls);
                std::hint::black_box(director.current_stem_targets());
            }
        });
        assert_eq!(allocs, 0, "MaDirector hot path allocated {allocs} times");
    }

    #[test]
    fn music_director_tempo_switches_at_very_next_bar_and_requantizes_phrase() {
        let mut director = MaDirector::new(11, TempoBpm::Bpm72, MusicContext::default());
        let old_bar = TempoBpm::Bpm72.samples_per_bar();
        let new_bar = TempoBpm::Bpm120.samples_per_bar();
        let initial_phrase_end = director.next_transition_sample();
        let initial_bars = initial_phrase_end / old_bar;
        assert!((6..=8).contains(&initial_bars));

        // Request tempo mid-way through bar 0: must switch at bar 1 (not 6-8 bars later).
        director.advance(12_345);
        director.request_tempo(TempoBpm::Bpm120);
        assert_eq!(director.tempo(), TempoBpm::Bpm72);
        assert_eq!(director.next_tempo_change_sample(), Some(old_bar));

        // 1 sample before bar 1: still 72 BPM.
        director.advance(old_bar - 12_345 - 1);
        assert_eq!(director.tempo(), TempoBpm::Bpm72);

        // Exact bar 1 sample: switches immediately to 120 BPM, updates bar_origin_sample,
        // stays in ActivePhrase, and re-quantizes remaining phrase bars onto 120 BPM grid.
        director.advance(1);
        assert_eq!(director.tempo(), TempoBpm::Bpm120);
        assert_eq!(director.bar_origin_sample(), old_bar);
        assert_eq!(director.next_tempo_change_sample(), None);
        assert_eq!(director.phase(), MaPhase::ActivePhrase);

        let expected_requantized_end = old_bar + (initial_bars - 1) * new_bar;
        assert_eq!(director.next_transition_sample(), expected_requantized_end);
        assert_eq!(
            (director.next_transition_sample() - director.bar_origin_sample()) % new_bar,
            0
        );

        // Advance into MaSilence, then verify a tempo switch during MaSilence also fires
        // at the very next bar boundary and keeps the pickup + downbeat aligned on the new grid.
        director.advance(expected_requantized_end - director.elapsed_samples());
        assert_eq!(director.phase(), MaPhase::MaSilence);
        let silence_start = director.elapsed_samples();
        director.advance(5_000);
        director.request_tempo(TempoBpm::Bpm80);
        let switch_at = silence_start + new_bar;
        assert_eq!(director.next_tempo_change_sample(), Some(switch_at));

        director.advance(switch_at - director.elapsed_samples());
        assert_eq!(director.tempo(), TempoBpm::Bpm80);
        assert_eq!(director.bar_origin_sample(), switch_at);
        assert_eq!(director.phase(), MaPhase::MaSilence);

        let bar_80 = TempoBpm::Bpm80.samples_per_bar();
        let beat_80 = TempoBpm::Bpm80.samples_per_beat();
        let pickup_at = director.next_transition_sample();
        assert_eq!((pickup_at - switch_at + beat_80) % bar_80, 0);
    }

    #[test]
    fn music_director_zeroing_pickup_during_silence_waits_for_scheduled_downbeat() {
        let mut director = MaDirector::new(33, TempoBpm::Bpm90, MusicContext::default());
        director.set_pickup_beats(1);
        let beat = TempoBpm::Bpm90.samples_per_beat();
        let bar = TempoBpm::Bpm90.samples_per_bar();

        // Advance until entering MaSilence.
        let to_silence = director.next_transition_sample() - director.elapsed_samples();
        director.advance(to_silence);
        assert_eq!(director.phase(), MaPhase::MaSilence);

        let old_pickup = director.next_transition_sample();
        let scheduled_downbeat = old_pickup + beat;
        assert_eq!(scheduled_downbeat % bar, 0);

        // Advance slightly into silence and set pickup length to zero.
        director.advance(4_000);
        director.set_pickup_beats(0);
        assert_eq!(director.next_transition_sample(), scheduled_downbeat);

        // Passing the old pickup timestamp must remain in MaSilence (not enter ActivePhrase early).
        director.advance(old_pickup - director.elapsed_samples());
        assert_eq!(director.phase(), MaPhase::MaSilence);
        director.advance(beat - 1);
        assert_eq!(director.phase(), MaPhase::MaSilence);

        // Entering ActivePhrase happens at the exact scheduled bar downbeat.
        director.advance(1);
        assert_eq!(director.phase(), MaPhase::ActivePhrase);
        assert_eq!(director.elapsed_samples(), scheduled_downbeat);
        assert_eq!(director.elapsed_samples() % bar, 0);

        // Also verify increasing pickup_beats when closer than the new pickup offset to the
        // downbeat keeps the transition safely on the downbeat (never in the past).
        let to_next_silence = director.next_transition_sample() - director.elapsed_samples();
        director.advance(to_next_silence);
        assert_eq!(director.phase(), MaPhase::MaSilence);
        let downbeat2 = director.next_transition_sample();
        director.advance((downbeat2 - director.elapsed_samples()) - (beat / 2));
        director.set_pickup_beats(2);
        assert_eq!(director.next_transition_sample(), downbeat2);
        assert!(director.next_transition_sample() >= director.elapsed_samples());
    }

    #[test]
    fn withdrawn_combat_pickup_preserves_ambient_rest_and_bar_grid() {
        let calm = MusicContext::default();
        let alert = MusicContext {
            combat_intensity: 2.,
            ..calm
        };
        for beats in 0..BEATS_PER_BAR {
            let tempo = TempoBpm::Bpm80;
            let mut director = MaDirector::new(42, tempo, calm);
            director.set_pickup_beats(beats);
            director.advance(director.next_transition_sample() + 1);
            let ambient = director.next_transition_sample();
            director.set_context(alert);
            let early = director.next_transition_sample();
            assert!(early < ambient);
            director.advance(early - director.elapsed_samples() - 1);
            director.set_context(calm);
            director.advance(1);
            assert_eq!(director.phase(), MaPhase::MaSilence);
            assert_eq!(director.next_transition_sample(), ambient);
            assert_eq!(director.current_stem_targets(), [0.; MAX_STEMS]);

            // A new, sustained threat can still take the pickup exactly here.
            director.set_context(alert);
            director.advance(tempo.samples_per_bar());
            assert_eq!(director.phase(), MaPhase::ActivePhrase);
            assert_eq!(director.pickup_count(), 1);
            assert_eq!(
                director.next_transition_sample() % tempo.samples_per_bar(),
                0
            );
            director.set_context(calm);
            assert_eq!(
                director.current_stem_targets(),
                stem_targets_for_context(calm)
            );
        }
    }

    #[test]
    fn music_director_combat_to_ambient_recovery_excludes_combat_from_silence_ratio() {
        const STEP_SAMPLES: u64 = 2_400;
        const FIVE_MIN: u64 = 5 * 60 * MUSIC_RATE_HZ as u64;
        const FIFTEEN_MIN: u64 = 15 * 60 * MUSIC_RATE_HZ as u64;
        const TEN_MIN: u64 = 10 * 60 * MUSIC_RATE_HZ as u64;

        let calm = MusicContext {
            time: TimeOfDay::Morning,
            weather: Weather::Clear,
            combat_intensity: 0.0,
        };
        let high_combat = MusicContext {
            time: TimeOfDay::Morning,
            weather: Weather::Storm,
            combat_intensity: 0.95,
        };

        let mut director = MaDirector::new(88, TempoBpm::Bpm96, calm);

        // Phase 1: 5 minutes of calm ambient.
        for _ in 0..(FIVE_MIN / STEP_SAMPLES) {
            director.advance(STEP_SAMPLES);
        }
        let pre_combat_ratio = director.silence_ratio();
        let pre_combat_amb_elapsed = director.ambient_elapsed_samples();
        let pre_combat_amb_silence = director.ambient_silence_samples();
        assert!((MA_SILENCE_MIN_RATIO..=MA_SILENCE_MAX_RATIO).contains(&pre_combat_ratio));
        assert_eq!(director.combat_samples(), 0);

        // Phase 2: 15 minutes of sustained high combat.
        director.set_context(high_combat);
        for _ in 0..(FIFTEEN_MIN / STEP_SAMPLES) {
            director.advance(STEP_SAMPLES);
        }
        assert_eq!(director.combat_samples(), FIFTEEN_MIN);
        assert_eq!(director.ambient_elapsed_samples(), pre_combat_amb_elapsed);
        assert_eq!(director.ambient_silence_samples(), pre_combat_amb_silence);
        assert_eq!(director.silence_ratio(), pre_combat_ratio);

        // Phase 3: return to calm ambient for 10 minutes; verify uncontaminated recovery.
        director.set_context(calm);
        let mut post_combat_silent = 0_u64;
        for _ in 0..(TEN_MIN / STEP_SAMPLES) {
            let before_amb_sil = director.ambient_silence_samples();
            director.advance(STEP_SAMPLES);
            post_combat_silent += director.ambient_silence_samples() - before_amb_sil;
        }
        let post_combat_window_ratio = post_combat_silent as f32 / TEN_MIN as f32;
        assert!(
            (MA_SILENCE_MIN_RATIO..=MA_SILENCE_MAX_RATIO).contains(&post_combat_window_ratio),
            "post-combat ambient window silence ratio {post_combat_window_ratio:.4} outside [0.30, 0.60]"
        );
        assert!(
            (MA_SILENCE_MIN_RATIO..=MA_SILENCE_MAX_RATIO).contains(&director.silence_ratio()),
            "overall ambient silence ratio {:.4} outside [0.30, 0.60]",
            director.silence_ratio()
        );

        // Edge case: session begins with 10 minutes of combat (0 ambient elapsed) then ambient.
        let mut combat_first = MaDirector::new(99, TempoBpm::Bpm90, high_combat);
        for _ in 0..(TEN_MIN / STEP_SAMPLES) {
            combat_first.advance(STEP_SAMPLES);
        }
        assert_eq!(combat_first.ambient_elapsed_samples(), 0);
        assert_eq!(combat_first.silence_ratio(), 0.0);
        combat_first.set_context(calm);
        for _ in 0..(TEN_MIN / STEP_SAMPLES) {
            combat_first.advance(STEP_SAMPLES);
        }
        assert!(
            (MA_SILENCE_MIN_RATIO..=MA_SILENCE_MAX_RATIO).contains(&combat_first.silence_ratio()),
            "combat-first ambient recovery ratio {:.4} outside [0.30, 0.60]",
            combat_first.silence_ratio()
        );
    }

    #[test]
    fn music_director_near_u64_max_uses_checked_boundaries_and_exhausted_clock() {
        for tempo in TempoBpm::ALL {
            let bar = tempo.samples_per_bar();
            assert_eq!(tempo.next_bar_boundary(0), 0);
            assert_eq!(tempo.next_bar_boundary(1), bar);
            assert_eq!(tempo.next_bar_boundary(u64::MAX), u64::MAX);
            assert_eq!(tempo.checked_next_bar_boundary(u64::MAX), None);
            assert_eq!(tempo.checked_following_bar_boundary(u64::MAX), None);
            assert_eq!(tempo.checked_next_bar_boundary(u64::MAX - 10), None);

            // Probes strictly past the last representable bar boundary (`u64::MAX - (u64::MAX % bar)`).
            let past_last_bar = u64::MAX - (u64::MAX % bar) + 1;
            for pickup_beats in 0..BEATS_PER_BAR {
                for probe in [past_last_bar, u64::MAX - 10, u64::MAX] {
                    assert_eq!(tempo.checked_next_pickup_sample(probe, pickup_beats), None);
                    let sat = tempo.next_pickup_sample(probe, pickup_beats);
                    assert!(
                        sat >= probe,
                        "tempo={tempo:?} pickup_beats={pickup_beats} probe={probe}: next_pickup_sample returned past timestamp {sat}"
                    );
                    assert_eq!(sat, u64::MAX);
                }
            }
        }

        // Place MaDirector directly near u64::MAX and verify advance() terminates cleanly
        // into the explicit clock-exhausted state without looping.
        let mut director = MaDirector::new(55, TempoBpm::Bpm90, MusicContext::default());
        director.elapsed_samples = u64::MAX - 10_000;
        director.bar_origin_sample = u64::MAX - 10_000;
        director.next_transition_sample = u64::MAX - 5_000;
        director.scheduled_downbeat_sample = u64::MAX - 5_000;

        assert!(!director.is_clock_exhausted());
        director.advance(50_000);
        assert!(director.is_clock_exhausted());
        assert_eq!(director.elapsed_samples(), u64::MAX);

        // Subsequent operations while exhausted must terminate immediately without panic or loop.
        director.request_tempo(TempoBpm::Bpm120);
        assert_eq!(director.next_tempo_change_sample(), None);
        director.set_pickup_beats(0);
        director.set_context(MusicContext {
            time: TimeOfDay::Night,
            weather: Weather::Storm,
            combat_intensity: 1.0,
        });
        director.advance(u64::MAX);
        assert!(director.is_clock_exhausted());
        assert_eq!(director.elapsed_samples(), u64::MAX);
    }

    #[test]
    fn music_scale_quantize_hz_selects_nearest_pitch_from_fractional_midi() {
        let hz_from_midi =
            |m: f64| -> f32 { (CONCERT_A4_HZ * 2.0_f64.powf((m - 69.0) / 12.0)) as f32 };

        // D Dorian contains D4 (62) and E4 (64), omitting Eb4 (63).
        // At 63.4: distance to 64 is 0.6 vs 1.4 to 62. Rounding to 63 first would tie-break down to 62!
        assert_eq!(ScaleMode::DDorian.quantize_midi_f64(63.4), 64);
        assert_eq!(
            ScaleMode::DDorian.quantize_hz(hz_from_midi(63.4)),
            midi_to_hz(64)
        );
        assert_eq!(
            ScaleMode::DDorian.quantize_hz(hz_from_midi(62.6)),
            midi_to_hz(62)
        );
        // Exact midpoint 63.0 tie-breaks downward to 62.
        assert_eq!(ScaleMode::DDorian.quantize_midi_f64(63.0), 62);

        // InPentatonic contains Eb4 (63) and G4 (67), omitting 64/65/66 (midpoint 65.0).
        // At 65.4: distance to 67 is 1.6 vs 2.4 to 63. Rounding to 65 first would tie-break down to 63!
        assert_eq!(
            ScaleMode::InPentatonic.quantize_hz(hz_from_midi(65.4)),
            midi_to_hz(67)
        );
        assert_eq!(
            ScaleMode::InPentatonic.quantize_hz(hz_from_midi(64.6)),
            midi_to_hz(63)
        );
        assert_eq!(ScaleMode::InPentatonic.quantize_midi_f64(65.0), 63);

        // YoPentatonic contains E4 (64) and G4 (67), omitting 65/66 (midpoint 65.5).
        assert_eq!(
            ScaleMode::YoPentatonic.quantize_hz(hz_from_midi(65.6)),
            midi_to_hz(67)
        );
        assert_eq!(
            ScaleMode::YoPentatonic.quantize_hz(hz_from_midi(65.4)),
            midi_to_hz(64)
        );
        assert_eq!(ScaleMode::YoPentatonic.quantize_midi_f64(65.5), 64);

        // Mixolydian contains E4 (64) and F#4 (66), omitting F4 (65).
        assert_eq!(
            ScaleMode::Mixolydian.quantize_hz(hz_from_midi(65.4)),
            midi_to_hz(66)
        );

        // Exhaustive check across fractional MIDI grid: chosen note is always strictly optimal.
        for mode in ScaleMode::ALL {
            for step in 0..=600 {
                let frac = 36.0 + (step as f64) * 0.1;
                let chosen = mode.quantize_midi_f64(frac);
                assert!(mode.contains_midi(chosen));
                let chosen_dist = (f64::from(chosen) - frac).abs();
                for candidate in 0..=MIDI_MAX {
                    if mode.contains_midi(candidate) {
                        let cand_dist = (f64::from(candidate) - frac).abs();
                        assert!(
                            chosen_dist <= cand_dist + 1e-12,
                            "mode={mode:?} frac={frac}: chose {chosen} (dist={chosen_dist}) over closer {candidate} (dist={cand_dist})"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn music_voice_governor_sequence_rebase_and_id_wraparound_invariants() {
        // 1. Sequence wraparound: equal-priority, equal-timestamp eviction order must NOT reverse.
        let mut seq_gov = VoiceGovernor::new();
        seq_gov.next_sequence = u64::MAX - 10;

        let mut allocated_ids = Vec::with_capacity(MAX_ACTIVE_VOICES);
        for i in 0..MAX_ACTIVE_VOICES {
            match seq_gov.request(VoicePriority::Ambience, 50_000, None, i as u32) {
                VoiceOutcome::Allocated { id, .. } => allocated_ids.push(id),
                other => panic!("expected Allocated for slot {i}, got {other:?}"),
            }
        }
        assert_eq!(seq_gov.active_count(), MAX_ACTIVE_VOICES);

        // Next 4 steals at the same priority and timestamp must evict the earliest 4 voices
        // in strict FIFO order (never evicting a voice created after the rebase!).
        for (expected_evict_idx, &expected_id) in allocated_ids.iter().enumerate().take(4) {
            match seq_gov.request(
                VoicePriority::Ambience,
                50_000,
                None,
                100 + expected_evict_idx as u32,
            ) {
                VoiceOutcome::Stolen { evicted, .. } => {
                    assert_eq!(
                        evicted.id, expected_id,
                        "sequence wraparound reversed eviction order at steal #{expected_evict_idx}"
                    );
                }
                other => panic!("expected Stolen at #{expected_evict_idx}, got {other:?}"),
            }
        }

        // 2. VoiceId wraparound: occupied indefinite voices at VoiceId(1) and VoiceId(2) must be skipped.
        let mut id_gov = VoiceGovernor::new();
        let VoiceOutcome::Allocated { id: id1, .. } =
            id_gov.request(VoicePriority::Critical, 1_000, None, 1)
        else {
            panic!("expected id1 allocation");
        };
        let VoiceOutcome::Allocated { id: id2, .. } =
            id_gov.request(VoicePriority::Critical, 1_100, None, 2)
        else {
            panic!("expected id2 allocation");
        };
        assert_eq!(id1, VoiceId(1));
        assert_eq!(id2, VoiceId(2));

        // Position next_id at u64::MAX so the next allocation hits u64::MAX and the following wraps.
        id_gov.next_id = u64::MAX;
        let VoiceOutcome::Allocated { id: id_max, .. } =
            id_gov.request(VoicePriority::Dialogue, 2_000, None, 3)
        else {
            panic!("expected u64::MAX allocation");
        };
        assert_eq!(id_max, VoiceId(u64::MAX));

        let VoiceOutcome::Allocated { id: id_wrapped, .. } =
            id_gov.request(VoicePriority::Dialogue, 2_100, None, 4)
        else {
            panic!("expected wrapped allocation");
        };
        assert_eq!(
            id_wrapped,
            VoiceId(3),
            "ID wraparound failed to skip occupied VoiceId(1) and VoiceId(2)"
        );

        // Verify all active IDs are distinct and both original indefinite voices remain intact.
        let active_ids: Vec<VoiceId> = id_gov.active_slots().map(|s| s.id).collect();
        assert_eq!(active_ids.len(), 4);
        for i in 0..active_ids.len() {
            for j in (i + 1)..active_ids.len() {
                assert_ne!(active_ids[i], active_ids[j], "duplicate active VoiceId");
            }
        }
        assert!(id_gov.find(id1).is_some());
        assert!(id_gov.find(id2).is_some());

        // Verify rebase and ID wraparound perform zero heap allocations.
        let allocs = heap::allocs(|| {
            let mut hot = VoiceGovernor::new();
            for i in 0..MAX_ACTIVE_VOICES {
                hot.request(VoicePriority::Critical, 100, None, i as u32);
            }
            hot.next_sequence = u64::MAX;
            hot.next_id = u64::MAX;
            for i in 0..32_u32 {
                let _ = hot.request(VoicePriority::Critical, 100, None, 1_000 + i);
            }
            std::hint::black_box(hot.active_count());
        });
        assert_eq!(
            allocs, 0,
            "VoiceGovernor wraparound handling allocated {allocs} times"
        );
    }
}
