//! Original 48 kHz mono PCM SFX and a stereo adaptive score, synthesized once at
//! startup, plus 48 kHz MP3 asset wiring.
mod encounter;

pub(crate) use encounter::blocks;

use crate::{
    Player, RegionJournal, Valley,
    atmosphere::Sky,
    facade::EAVE_M,
    music::{
        COMBAT_BREAK_SILENCE_THRESHOLD, MAX_ACTIVE_VOICES, MaDirector, MusicContext, ScaleMode,
        TempoBpm, VoiceGovernor, VoiceId, VoiceOutcome, VoicePriority, midi_to_hz,
    },
    music_bus::{
        MAX_STEMS, MusicBusControls, MusicBusError, MusicBusSource, StemBuffer, sanitize_gain,
    },
    online::Snapshot,
    scenery::{Paving, Shade},
    secondary::Response,
    voice::Voice,
    water::WaterOptics,
};
use bevy::{
    audio::{AddAudioSource, Volume},
    ecs::component::Mutable,
    prelude::*,
};
use elnath_core::{Building, CraftStep, ItemKind, Skill};
use elnath_net::OwnerState;
use elnath_sim::{TimeOfDay, Weather, pve::AcousticCue};
use std::{
    f32::consts::{PI, TAU},
    time::Duration,
};

/// Procedural SFX and runtime audio sample rate in Hz, decoupled from
/// `viseme::RATE_HZ` (16 kHz lip-sync analysis).
pub const SFX_RATE_HZ: u32 = 48_000;
const SFX_RATE_USIZE: usize = SFX_RATE_HZ as usize;
const SFX_RATE_F32: f32 = SFX_RATE_HZ as f32;
/// Reference noise sample rate (16 kHz) used to preserve filtered noise loudness
/// when migrating procedural DSP beds and impacts to `SFX_RATE_HZ`.
const NOISE_REF_RATE_HZ: f32 = 16_000.0;

/// Any system plays a one-shot by writing its cue: `sounds.write(Cue::Guard)`
/// with a `MessageWriter<Cue>`. `playback` owns the clips, the mute setting and
/// capture silence. Writing `Wind` or `Rain` is not useful, they already loop.
#[derive(Clone, Copy, Debug, Message, PartialEq, Eq)]
pub(crate) enum Cue {
    Step,
    Jump,
    Land,
    Gather,
    Forge,
    Order,
    Wind,
    Rain,
    Dodge,
    LightStrike,
    HeavyStrike,
    Guard,
    TeaSip,
}
use Cue::*;

/// Audio-only feedback. Unlike `Cue`, these messages never trigger hit stop,
/// particle bursts or changes to the player's held item.
#[derive(Clone, Copy, Debug, Message, PartialEq, Eq)]
pub(crate) enum Feedback {
    CraftStart,
    CraftWork,
    CraftFinish,
    CraftFailure,
    CombatEnter,
    CombatExit,
    AlertRustle,
    WarningGrowl,
    ChargeSnap,
    AlarmCall,
}
use Feedback::*;

// In declaration order. `Bank` is indexed by discriminant.
const ALL: [Cue; 13] = [
    Step,
    Jump,
    Land,
    Gather,
    Forge,
    Order,
    Wind,
    Rain,
    Dodge,
    LightStrike,
    HeavyStrike,
    Guard,
    TeaSip,
];

const FEEDBACK: [Feedback; 10] = [
    CraftStart,
    CraftWork,
    CraftFinish,
    CraftFailure,
    CombatEnter,
    CombatExit,
    AlertRustle,
    WarningGrowl,
    ChargeSnap,
    AlarmCall,
];

/// What combat music and the combat edges hear. `encounter` refreshes it every
/// frame from the solo journal or the online snapshot, and drops it for one frame
/// on a solo region change so the next reading is a new baseline.
#[derive(Resource, Clone, Copy, Default, PartialEq)]
pub(crate) struct EncounterAudio {
    pub(crate) in_sanctuary: bool,
    pub(crate) combat_intensity: f32,
}

impl EncounterAudio {
    fn intensity(&self) -> f32 {
        if self.in_sanctuary {
            0.
        } else {
            sanitize_gain(self.combat_intensity)
        }
    }
}

/// Presentation messages from a resolved region tick or owner acknowledgement.
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct RegionAudio<'w> {
    pub cues: MessageWriter<'w, Cue>,
    feedback: MessageWriter<'w, Feedback>,
}

impl RegionAudio<'_> {
    pub fn craft(&mut self, intent: elnath_sim::RegionIntent, accepted: bool) {
        if let elnath_sim::RegionIntent::CraftAction { step, .. } = intent
            && let Some(cue) = Feedback::craft(step, accepted)
        {
            self.feedback.write(cue);
        }
    }

    /// Region melee awards Combat XP on damaging contacts, including the
    /// killing blow. A snapshot can combine several awards into one impact.
    pub fn impact(&mut self, before: u32, after: u32) {
        if after > before {
            self.cues.write(LightStrike);
        }
    }
}

impl Feedback {
    /// Call once per resolved local action. A voluntary cancel is quiet.
    pub(crate) fn craft(step: CraftStep, accepted: bool) -> Option<Self> {
        if !accepted {
            return Some(CraftFailure);
        }
        match step {
            CraftStep::Start => Some(CraftStart),
            CraftStep::Work | CraftStep::Refine | CraftStep::Temper => Some(CraftWork),
            CraftStep::Finish => Some(CraftFinish),
            CraftStep::Cancel => None,
        }
    }

    /// Compare the same animal's acoustic cues. Joining or restoring a
    /// snapshot establishes a baseline without replaying the whole pack.
    pub(crate) fn wildlife(previous: Option<AcousticCue>, now: AcousticCue) -> Option<Self> {
        if previous? == now {
            return None;
        }
        match now {
            AcousticCue::Silent => None,
            AcousticCue::AlertRustle => Some(AlertRustle),
            AcousticCue::WarningGrowl => Some(WarningGrowl),
            AcousticCue::ChargeSnap => Some(ChargeSnap),
            AcousticCue::AlarmCall => Some(AlarmCall),
        }
    }

    pub(crate) fn combat(previous: Option<bool>, fighting: bool) -> Option<Self> {
        (previous? != fighting).then_some(if fighting { CombatEnter } else { CombatExit })
    }
}

/// Ground surfaces distinguished by procedural footstep synthesis.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Surface {
    DryCobble,
    WetCobble,
    MeadowGrass,
    TimberPorch,
}

impl Surface {
    pub(crate) const ALL: [Self; 4] = [
        Self::DryCobble,
        Self::WetCobble,
        Self::MeadowGrass,
        Self::TimberPorch,
    ];
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BedKind {
    Wind,
    Rain,
    RainMuffled,
    Nocturne,
    /// Rain drops on the plaza pool. It takes a share of the open-rain lane.
    Basin,
}

impl BedKind {
    const ALL: [Self; 5] = [
        Self::Wind,
        Self::Rain,
        Self::RainMuffled,
        Self::Nocturne,
        Self::Basin,
    ];
}

// Footstep clip lengths in milliseconds.
const DRY_COBBLE_MS: usize = 95;
const WET_COBBLE_MS: usize = 195;
const MEADOW_GRASS_MS: usize = 150;
const TIMBER_PORCH_MS: usize = 145;

// Looping ambience clip length and seamless loop-seam overlap.
const BED_DURATION_MS: usize = 6000;
const BED_OVERLAP_SAMPLES: usize = SFX_RATE_USIZE / 2;

// Rate-independent 1-pole low-pass cutoff frequencies in Hz (matched-Z equivalents
// of the original 16 kHz tuning: 0.035 -> 91 Hz, 0.24 -> 700 Hz, 0.095 -> 254 Hz,
// 0.18 -> 505 Hz, 0.025 -> 65 Hz).
const LOW_NOISE_CUTOFF_HZ: f32 = 91.0;
const MID_NOISE_CUTOFF_HZ: f32 = 700.0;
const RAIN_MUFFLE_CUTOFF_HZ: f32 = 254.0;
const GRASS_LP_CUTOFF_HZ: f32 = 505.0;
const NOCTURNE_AIR_CUTOFF_HZ: f32 = 65.0;

/// Matched-Z 1-pole low-pass smoothing coefficient `1 - exp(-2*pi*fc/fs)`.
/// Preserves the -3 dB cutoff frequency across arbitrary sample rates.
#[inline]
pub(crate) fn one_pole_alpha(cutoff_hz: f32, rate_hz: u32) -> f32 {
    if !cutoff_hz.is_finite() || cutoff_hz <= 0.0 || rate_hz == 0 {
        return 0.0;
    }
    let ratio = (cutoff_hz / rate_hz as f32).min(0.5);
    (1.0 - (-TAU * ratio).exp()).clamp(0.0, 1.0)
}

/// Chamberlin state-variable filter frequency coefficient `2 * sin(pi * fc / fs)`.
#[inline]
pub(crate) fn svf_tune(centre_hz: f32, rate_hz: u32) -> f32 {
    if !centre_hz.is_finite() || centre_hz <= 0.0 || rate_hz == 0 {
        return 0.0;
    }
    let clamped = centre_hz.min(rate_hz as f32 * 0.24);
    2.0 * (PI * clamped / rate_hz as f32).sin()
}

/// Power-spectral-density normalization factor `sqrt(fs / 16_000)` for white noise
/// feeding fixed-cutoff low-pass and band-pass filters.
#[inline]
fn noise_psd_gain(rate_hz: u32) -> f32 {
    (rate_hz as f32 / NOISE_REF_RATE_HZ).sqrt()
}

// Deterministic per-step pitch and gain micro-variation bounds.
const STEP_PITCH_VARIATION: f32 = 0.055;
const STEP_FOOT_PARITY_PITCH: f32 = 0.015;
const STEP_GAIN_VARIATION: f32 = 0.15;

// Settlement porch and eave geometry (matches `facade.rs`).
const PORCH_HALF_WIDTH_M: f32 = 0.95;
const PORCH_DEPTH_M: f32 = 1.05;
const PORCH_MIN_Y_M: f32 = -0.3;
const PORCH_MAX_Y_M: f32 = 1.2;
const PORCH_HOOD_HALF_X_M: f32 = 0.9;
const PORCH_HOOD_DEPTH_M: f32 = 0.755;
const PORCH_HOOD_HEIGHT_M: f32 = 2.46;
const ROOF_CLEARANCE_M: f32 = 0.15;
const SHELTER_FEATHER_M: f32 = 0.55;
const EAVE_SHELTER: f32 = 0.85;
/// `Shade::wet` level above which paved cobble triggers wet splash footsteps.
const WET_COBBLE_THRESHOLD: f32 = 0.35;

// Ambience ducking and nocturnal wind-chime bed levels.
const RAIN_MUFFLE_GAIN: f32 = 0.58;
const WIND_SHELTER_DUCK: f32 = 0.45;
const DUSK_NOCTURNE_GAIN: f32 = 0.22;
const NIGHT_NOCTURNE_GAIN: f32 = 0.30;
const RAIN_NOCTURNE_DUCK: f32 = 0.60;
const STORM_NOCTURNE_DUCK: f32 = 0.45;
const SHELTER_NOCTURNE_DUCK: f32 = 0.55;

/// Share of the open-rain gain that moves to the pool bed beside the basin.
const BASIN_SHARE: f32 = 0.45;
/// Horizontal distance from the pool centre with the full share, about the rim.
const BASIN_NEAR_M: f32 = 2.;
/// Beyond this distance the pool is not heard.
const BASIN_FAR_M: f32 = 12.;
/// Proximity change per second, so a region change or teleport never jumps.
const BASIN_SLEW_PER_S: f32 = 2.;
/// Volume changes no larger than this are not written to a sink.
const VOLUME_EPSILON: f32 = 1e-4;

#[inline]
fn next_white(seed: &mut u32) -> f32 {
    *seed ^= *seed << 13;
    *seed ^= *seed >> 17;
    *seed ^= *seed << 5;
    *seed as i32 as f32 / 2147483648.
}

fn synth_step(surface: Surface) -> Vec<f32> {
    let ms = match surface {
        Surface::DryCobble => DRY_COBBLE_MS,
        Surface::WetCobble => WET_COBBLE_MS,
        Surface::MeadowGrass => MEADOW_GRASS_MS,
        Surface::TimberPorch => TIMBER_PORCH_MS,
    };
    let len = SFX_RATE_USIZE * ms / 1000;
    let mut pcm = Vec::with_capacity(len);
    let mut seed = 19_471_u32 + surface as u32 * 97;
    let low_alpha = one_pole_alpha(LOW_NOISE_CUTOFF_HZ, SFX_RATE_HZ);
    let mid_alpha = one_pole_alpha(MID_NOISE_CUTOFF_HZ, SFX_RATE_HZ);
    let grass_alpha = one_pole_alpha(GRASS_LP_CUTOFF_HZ, SFX_RATE_HZ);
    let psd_gain = noise_psd_gain(SFX_RATE_HZ);
    let (mut low, mut mid) = (0_f32, 0_f32);
    let (mut grass_lp1, mut grass_lp2) = (0_f32, 0_f32);
    let (mut svf_low, mut svf_band) = (0_f32, 0_f32);
    for i in 0..len {
        let t = i as f32 / SFX_RATE_F32;
        let white = next_white(&mut seed);
        let lp_white = white * psd_gain;
        low += low_alpha * (lp_white - low);
        mid += mid_alpha * (lp_white - mid);
        grass_lp1 += grass_alpha * (lp_white - grass_lp1);
        grass_lp2 += grass_alpha * (grass_lp1 - grass_lp2);

        let centre_hz = match surface {
            Surface::DryCobble => 2350. + 900. * (-55. * t).exp(),
            Surface::WetCobble => 1450. + 2400. * (-13. * t).exp(),
            _ => 900.,
        };
        let tune = svf_tune(centre_hz, SFX_RATE_HZ);
        svf_low += tune * svf_band;
        let svf_high = white - svf_low - 0.65 * svf_band;
        svf_band += tune * svf_high;
        let band_matched = svf_band * psd_gain;

        let tone = |hz: f32| (TAU * hz * t).sin();
        let (sample, attack_rate, release_s) = match surface {
            // Crisp high-mid stone click with tight heel knock.
            Surface::DryCobble => {
                let click = 0.125 * tone(1680.) * (-68. * t).exp()
                    + 0.095 * tone(2740.) * (-95. * t).exp()
                    + 0.065 * tone(3920.) * (-130. * t).exp();
                let heel = 0.085 * tone(185.) * (-58. * t).exp();
                let grit = 0.24 * band_matched * (-62. * t).exp();
                (click + heel + grit, 600., 0.018)
            }
            // Dampened stone contact followed by a splashy filtered noise tail.
            Surface::WetCobble => {
                let tap = (0.06 * tone(170.) + 0.05 * tone(1460.)) * (-52. * t).exp();
                let splash_env = (t * 85.).min(1.) * (-14.5 * t).exp();
                let spray_t = (t - 0.012).max(0.);
                let spray_env = (spray_t * 65.).min(1.) * (-16.5 * spray_t).exp();
                let splash = 0.17 * band_matched * splash_env + 0.12 * svf_high * spray_env;
                (tap + splash, 400., 0.03)
            }
            // Soft cushioned soil thud with low-pass brushed grass rustle.
            Surface::MeadowGrass => {
                let soil = 0.06 * tone(92.) * (-28. * t).exp();
                let brush_env = (TAU * t / (2. * MEADOW_GRASS_MS as f32 / 1000.))
                    .sin()
                    .max(0.)
                    * (-9.5 * t).exp();
                let rustle = 0.20 * grass_lp2 * (0.75 + 0.25 * tone(19.)) + 0.07 * (mid - low);
                (soil + rustle * brush_env, 120., 0.03)
            }
            // Hollow resonant wooden deck plank thump.
            Surface::TimberPorch => {
                let hollow = 0.24 * tone(116.) * (-20. * t).exp()
                    + 0.145 * tone(242.) * (-30. * t).exp()
                    + 0.075 * tone(408.) * (-48. * t).exp();
                let scuff = 0.11 * low * (-45. * t).exp();
                (hollow + scuff, 400., 0.025)
            }
        };
        let env =
            (t * attack_rate).min(1.) * ((len - i - 1) as f32 / (SFX_RATE_F32 * release_s)).min(1.);
        pcm.push(sample * env);
    }
    pcm
}

fn synth_rain_muffled() -> Vec<f32> {
    let len = SFX_RATE_USIZE * BED_DURATION_MS / 1000;
    let overlap = BED_OVERLAP_SAMPLES;
    let mut pcm = Vec::with_capacity(len + overlap);
    let mut seed = 9273_u32 + Rain as u32 + 101;
    let low_alpha = one_pole_alpha(LOW_NOISE_CUTOFF_HZ, SFX_RATE_HZ);
    let muffle_alpha = one_pole_alpha(RAIN_MUFFLE_CUTOFF_HZ, SFX_RATE_HZ);
    let psd_gain = noise_psd_gain(SFX_RATE_HZ);
    let (mut low, mut lp1, mut lp2) = (0_f32, 0_f32, 0_f32);
    for _ in 0..len + overlap {
        let lp_white = next_white(&mut seed) * psd_gain;
        low += low_alpha * (lp_white - low);
        lp1 += muffle_alpha * (lp_white - lp1);
        lp2 += muffle_alpha * (lp1 - lp2);
        // Deep low-passed roof patter with muted indoor rain rumble.
        pcm.push(0.145 * lp2 + 0.055 * low);
    }
    blend_loop(&mut pcm, len, overlap);
    pcm
}

fn synth_nocturne() -> Vec<f32> {
    const CHIMES: [(f32, f32, f32); 4] = [
        (0.35, 587.33, 0.038), // D5
        (1.75, 659.25, 0.032), // E5
        (3.20, 880.00, 0.036), // A5
        (4.55, 1046.5, 0.028), // C6
    ];
    let len = SFX_RATE_USIZE * BED_DURATION_MS / 1000;
    let overlap = BED_OVERLAP_SAMPLES;
    let period_s = BED_DURATION_MS as f32 / 1000.;
    let mut pcm = Vec::with_capacity(len + overlap);
    let mut seed = 31_337_u32;
    let air_alpha = one_pole_alpha(NOCTURNE_AIR_CUTOFF_HZ, SFX_RATE_HZ);
    let psd_gain = noise_psd_gain(SFX_RATE_HZ);
    let mut low = 0_f32;
    for i in 0..len + overlap {
        let t = i as f32 / SFX_RATE_F32;
        let lp_white = next_white(&mut seed) * psd_gain;
        low += air_alpha * (lp_white - low);
        // Slow harmonic nocturnal drone whose envelope divides the 6 s loop evenly.
        let breath = 0.65 + 0.35 * (TAU * t / period_s).sin();
        let drone = (0.042 * (TAU * 146.83 * t).sin()
            + 0.024 * (TAU * 220.0 * t).sin()
            + 0.012 * (TAU * 293.66 * t).sin())
            * breath;
        // Gentle night air whisper.
        let air = 0.018 * low * (0.7 + 0.3 * (TAU * 2. * t / period_s).cos());
        // Distant bronze wind-chimes wrapped smoothly across the 6 s cycle.
        let mut chimes = 0_f32;
        for &(onset, hz, gain) in &CHIMES {
            for cycle in [0., period_s] {
                let dt = t - (onset + cycle);
                if dt > 0. {
                    let onset_env = (dt * 55.).min(1.);
                    let fundamental = (TAU * hz * dt).sin() * (-2.8 * dt).exp();
                    let overtone = 0.28 * (TAU * hz * 2.756 * dt).sin() * (-6.5 * dt).exp();
                    chimes += gain * onset_env * (fundamental + overtone);
                }
            }
        }
        pcm.push(drone + air + chimes);
    }
    blend_loop(&mut pcm, len, overlap);
    pcm
}

fn blend_loop(pcm: &mut Vec<f32>, len: usize, overlap: usize) {
    for i in 0..overlap {
        let blend = i as f32 / overlap as f32;
        pcm[i] = pcm[len + i] * (1. - blend) + pcm[i] * blend;
    }
    pcm.truncate(len);
}

fn one_shot_envelope(t: f32, remaining_samples: usize) -> f32 {
    (t * 400.).min(1.) * (remaining_samples as f32 / (SFX_RATE_F32 * 0.025)).min(1.)
}

/// Release of a ringing porcelain clink. The modes keep their own exponential
/// decay to the end of the buffer, which closes on an exponential with no knee.
fn ring_out_envelope(t: f32, remaining_samples: usize) -> f32 {
    const RELEASE_S: f32 = 0.005;
    (t * 400.).min(1.) * (1. - (-(remaining_samples as f32) / (SFX_RATE_F32 * RELEASE_S)).exp())
}

fn synth_feedback(cue: Feedback) -> Vec<f32> {
    let ms = match cue {
        CraftStart => 210,
        CraftWork => 120,
        CraftFinish => 480,
        CraftFailure => 290,
        CombatEnter => 360,
        CombatExit => 420,
        AlertRustle => 240,
        WarningGrowl => 460,
        ChargeSnap => 140,
        AlarmCall => 310,
    };
    let len = SFX_RATE_USIZE * ms / 1000;
    let mut seed = 9273_u32 + ALL.len() as u32 + cue as u32;
    let low_alpha = one_pole_alpha(LOW_NOISE_CUTOFF_HZ, SFX_RATE_HZ);
    let mid_alpha = one_pole_alpha(MID_NOISE_CUTOFF_HZ, SFX_RATE_HZ);
    let psd_gain = noise_psd_gain(SFX_RATE_HZ);
    let (mut low, mut mid) = (0., 0.);
    (0..len)
        .map(|i| {
            let t = i as f32 / SFX_RATE_F32;
            let white = next_white(&mut seed);
            low += low_alpha * (white * psd_gain - low);
            mid += mid_alpha * (white * psd_gain - mid);
            let tone = |hz: f32| (TAU * hz * t).sin();
            let sample = match cue {
                // Tool pickup, a short tap, a ringing finish and a dull mis-hit.
                CraftStart => (0.12 * tone(430.) + 0.09 * (mid - low)) * (-19. * t).exp(),
                CraftWork => (0.16 * tone(1360.) + 0.08 * (white - mid)) * (-43. * t).exp(),
                CraftFinish => (0.15 * tone(880.) + 0.08 * tone(2310.)) * (-9. * t).exp(),
                CraftFailure => (0.18 * tone(275. - 310. * t) + 0.16 * mid) * (-13. * t).exp(),
                CombatEnter => {
                    (0.24 * tone(145. - 125. * t) + 0.09 * (mid - low)) * (-11. * t).exp()
                }
                CombatExit => (0.12 * tone(392.) + 0.12 * low) * (-8. * t).exp(),
                AlertRustle => (mid - low) * (0.23 + 0.12 * tone(17.)) * (-8. * t).exp(),
                WarningGrowl => {
                    (0.15 * tone(105.) + 0.09 * tone(197.) + 0.12 * low)
                        * (0.8 + 0.2 * tone(27.))
                        * (-6. * t).exp()
                }
                ChargeSnap => (0.16 * (white - mid) + 0.10 * tone(1830.)) * (-40. * t).exp(),
                AlarmCall => {
                    (0.14 * tone(1170. - 700. * t) + 0.05 * tone(2340. - 1400. * t))
                        * (-9. * t).exp()
                }
            };
            sample * one_shot_envelope(t, len - i - 1)
        })
        .collect()
}

/// Silence ahead of `CombatEnter` when an audible `Guard` shares its playback
/// update, so the two attacks are heard one after the other.
const COMBAT_ENTER_STAGGER_MS: usize = 45;

/// `CombatEnter` behind `COMBAT_ENTER_STAGGER_MS` of silence.
fn synth_combat_enter_after_guard() -> Vec<f32> {
    let mut pcm = vec![0.; SFX_RATE_USIZE * COMBAT_ENTER_STAGGER_MS / 1000];
    pcm.extend(synth_feedback(CombatEnter));
    pcm
}

const FORGE_KNEE_S: f32 = 0.08;
/// A guard's blade is stopped by the other one: from here its bright partials
/// die faster than the low ring.
const GUARD_KNEE_S: f32 = 0.05;
const GUARD_DAMP_PER_S: f32 = 14.;
/// When the body's weight arrives after a landing's first contact.
const LAND_SETTLE_S: f32 = 0.055;
const LAND_SETTLE_GAIN: f32 = 0.35;

/// Sparse decaying droplet rings, each a short upward chirp, over a faint hiss.
fn synth_rain_basin() -> Vec<f32> {
    let len = SFX_RATE_USIZE * BED_DURATION_MS / 1000;
    let overlap = BED_OVERLAP_SAMPLES;
    let mut pcm = vec![0_f32; len + overlap];
    let mut seed = 9273_u32 + Rain as u32 + 202;
    let psd_gain = noise_psd_gain(SFX_RATE_HZ);
    for sample in &mut pcm {
        *sample = 0.006 * next_white(&mut seed) * psd_gain;
    }
    let mut unit = || next_white(&mut seed) * 0.5 + 0.5;
    let drop_len = SFX_RATE_USIZE * 40 / 1000;
    // About 25 drops a second.
    for _ in 0..25 * BED_DURATION_MS / 1000 {
        let start = (unit() * (len + overlap - drop_len) as f32) as usize;
        let hz = 900. + 1700. * unit();
        let gain = 0.025 + 0.055 * unit();
        for (i, sample) in pcm[start..start + drop_len].iter_mut().enumerate() {
            let t = i as f32 / SFX_RATE_F32;
            let attack = (t * 1000.).min(1.);
            *sample += gain * attack * (-140. * t).exp() * (TAU * hz * (1. + 4. * t) * t).sin();
        }
    }
    blend_loop(&mut pcm, len, overlap);
    pcm
}

/// Shared length of the three work-completion cues.
const WORK_MS: usize = 600;
// The work cues differ on the two timbre dimensions of McAdams et al. (1995),
// log attack time and spectral centroid, so they stay apart under rain without
// more level. Each final gain sets the clip's RMS to about 0.042.
const GATHER_GAIN: f32 = 0.8336;
const GATHER_RISE_S: f32 = 0.19;
const GATHER_LP_CUTOFF_HZ: f32 = 1500.0;
const GATHER_HP_CUTOFF_HZ: f32 = 350.0;
const FORGE_GAIN: f32 = 1.328;
const ORDER_GAIN: f32 = 0.0935;
const ORDER_RISE_S: f32 = 0.06;

/// Gather is a slow mid-band brush, Forge a fast bright strike with a beating
/// shimmer, and Order a low warm fifth of moderate attack.
fn synth_work(cue: Cue) -> Vec<f32> {
    let len = SFX_RATE_USIZE * WORK_MS / 1000;
    let mut seed = 9273_u32 + cue as u32;
    let psd_gain = noise_psd_gain(SFX_RATE_HZ);
    let mid_alpha = one_pole_alpha(MID_NOISE_CUTOFF_HZ, SFX_RATE_HZ);
    let brush_alpha = one_pole_alpha(GATHER_LP_CUTOFF_HZ, SFX_RATE_HZ);
    let body_alpha = one_pole_alpha(GATHER_HP_CUTOFF_HZ, SFX_RATE_HZ);
    let (mut mid, mut body) = (0_f32, 0_f32);
    let mut brush = [0_f32; 4];
    (0..len)
        .map(|i| {
            let t = i as f32 / SFX_RATE_F32;
            let white = next_white(&mut seed);
            let tone = |hz: f32| (TAU * hz * t).sin();
            let sample = match cue {
                Gather => {
                    // Four poles keep the hiss out of the bright band.
                    let mut input = white * psd_gain;
                    for stage in &mut brush {
                        *stage += brush_alpha * (input - *stage);
                        input = *stage;
                    }
                    body += body_alpha * (input - body);
                    let r = (t / GATHER_RISE_S).min(1.);
                    let rise = r * r * (3. - 2. * r);
                    let bristle = 0.75 + 0.25 * tone(23.);
                    let fall = (-5. * (t - GATHER_RISE_S).max(0.)).exp();
                    GATHER_GAIN * (input - body) * bristle * rise * fall
                }
                Forge => {
                    mid += mid_alpha * (white * psd_gain - mid);
                    // After the knee the long ring dies faster, so that repeated
                    // strikes stay apart. The factor is exactly 1 up to the knee.
                    let damp = (-10. * (t - FORGE_KNEE_S).max(0.)).exp();
                    let ring = 0.05 * tone(784.) * (-5. * t).exp() * damp;
                    let strike = (0.07 * tone(2121.) + 0.10 * tone(3263.)) * (-13. * t).exp();
                    // A close pair beats at 38 Hz.
                    let shimmer = (0.075 * tone(4978.) + 0.065 * tone(5016.)) * (-11. * t).exp()
                        + 0.05 * tone(7040.) * (-22. * t).exp();
                    let click = 0.12 * (white - mid) * (-280. * t).exp();
                    FORGE_GAIN * (ring + strike + shimmer + click)
                }
                Order => {
                    let fifth = tone(293.66) + 0.7 * tone(440.) + 0.18 * tone(587.33);
                    let rise = (t / ORDER_RISE_S).min(1.);
                    let fall = (-3.5 * (t - ORDER_RISE_S).max(0.)).exp();
                    ORDER_GAIN * fifth * rise * fall
                }
                _ => unreachable!("only the work-completion cues"),
            };
            sample * one_shot_envelope(t, len - i - 1)
        })
        .collect()
}

fn synth(cue: Cue) -> Vec<f32> {
    match cue {
        Step => return synth_step(Surface::DryCobble),
        Gather | Forge | Order => return synth_work(cue),
        _ => {}
    }
    let ms = match cue {
        Step => DRY_COBBLE_MS,
        Jump => 160,
        Land => 220,
        Gather | Forge | Order => unreachable!("handled above"),
        Wind | Rain => BED_DURATION_MS,
        Dodge => 340,
        LightStrike => 170,
        HeavyStrike => 480,
        Guard => 460,
        TeaSip => 320,
    };
    let len = SFX_RATE_USIZE * ms / 1000;
    let overlap = if matches!(cue, Wind | Rain) {
        BED_OVERLAP_SAMPLES
    } else {
        0
    };
    let mut pcm = Vec::with_capacity(len + overlap);
    let mut seed = 9273_u32 + cue as u32;
    let low_alpha = one_pole_alpha(LOW_NOISE_CUTOFF_HZ, SFX_RATE_HZ);
    let mid_alpha = one_pole_alpha(MID_NOISE_CUTOFF_HZ, SFX_RATE_HZ);
    let psd_gain = noise_psd_gain(SFX_RATE_HZ);
    let mut low = 0.;
    let mut mid = 0.;
    // State-variable filter that carries the moving air of a dodge or a slash.
    let (mut below, mut band) = (0., 0.);
    for i in 0..len + overlap {
        let t = i as f32 / SFX_RATE_F32;
        let white = next_white(&mut seed);
        let lp_white = white * psd_gain;
        low += low_alpha * (lp_white - low);
        mid += mid_alpha * (lp_white - mid);
        // Rises then falls as the body passes, or drops with the blade.
        let centre_hz = match cue {
            Dodge => 550. + 1500. * (TAU * t / 0.48).sin().max(0.),
            _ => 900. + 1600. * (-22. * t).exp(),
        };
        let tune = svf_tune(centre_hz, SFX_RATE_HZ);
        below += tune * band;
        let above = white - below - 0.7 * band;
        band += tune * above;
        let band_matched = band * psd_gain;
        let tone = |hz: f32| (TAU * hz * t).sin();
        // Decaying partials struck at `start` seconds, silent before it.
        let struck = |start: f32, partials: [(f32, f32, f32); 4]| -> f32 {
            let dt = (t - start).max(0.);
            partials
                .into_iter()
                .map(|(hz, gain, decay)| gain * (TAU * hz * dt).sin() * (-decay * dt).exp())
                .sum()
        };
        let sample = match cue {
            Step => unreachable!("handled above"),
            Jump => (0.15 * tone(118. + 380. * t) + 0.16 * low) * (-24. * t).exp(),
            Land => {
                // A short scuff of contact, then the body's weight settles. The
                // swell shares the thump's carrier, so it cannot cancel it.
                let impact = 0.32 * mid * (-42. * t).exp();
                let dt = (t - LAND_SETTLE_S).max(0.);
                let settle = LAND_SETTLE_GAIN * (80. * dt).min(1.) * (-22. * dt).exp();
                impact + 0.23 * tone(112. - 164. * t) * ((-19. * t).exp() + settle)
            }
            Gather | Forge | Order => unreachable!("handled above"),
            Wind => low * (0.095 + 0.035 * tone(0.33) + 0.018 * tone(0.67)),
            Rain => 0.06 * mid + 0.014 * white + 0.03 * low,
            Dodge => {
                let air = (TAU * t.min(0.24) / 0.48).sin().max(0.).powi(2);
                let boot = (t - 0.19).max(0.);
                0.2 * band_matched * air + 0.3 * mid * (120. * boot).min(1.) * (-34. * boot).exp()
            }
            LightStrike => 0.15 * above * (-30. * t).exp(),
            HeavyStrike => {
                // Integrated phase of a 190 to 50 Hz drop.
                let phase = TAU * (50. * t + 10. * (1. - (-14. * t).exp()));
                (0.38 * phase.sin() + 0.11 * (2.76 * phase).sin()) * (-8. * t).exp()
                    + 0.3 * mid * (-26. * t).exp()
            }
            Guard => {
                let damp = (-GUARD_DAMP_PER_S * (t - GUARD_KNEE_S).max(0.)).exp();
                let ring = 0.15 * tone(1760.) * (-9. * t).exp();
                let bright: f32 = [(2894., 0.12, 13.), (4231., 0.09, 19.), (5873., 0.06, 30.)]
                    .into_iter()
                    .map(|(hz, gain, decay)| gain * tone(hz) * (-decay * t).exp())
                    .sum();
                ring + bright * damp + 0.12 * above * (-190. * t).exp()
            }
            // The cup touches its saucer, then settles.
            TeaSip => {
                let cup = [
                    (2637., 0.09, 24.),
                    (4108., 0.06, 33.),
                    (5920., 0.035, 48.),
                    (7010., 0.015, 70.),
                ];
                struck(0., cup) + 0.45 * struck(0.085, cup)
            }
        };
        let envelope = if overlap > 0 {
            1.
        } else if cue == TeaSip {
            ring_out_envelope(t, len - i - 1)
        } else {
            one_shot_envelope(t, len - i - 1)
        };
        pcm.push(sample * envelope);
    }
    if overlap > 0 {
        blend_loop(&mut pcm, len, overlap);
    }
    pcm
}

/// The director stays at this tempo, because the stems are rendered at it.
const MUSIC_TEMPO: TempoBpm = TempoBpm::Bpm80;
const MUSIC_BARS: usize = 4;
/// 12 s at 80 BPM, about 18 MB for four stereo stems.
const MUSIC_LOOP_FRAMES: usize = MUSIC_TEMPO.samples_per_bar() as usize * MUSIC_BARS;
/// Fixed, so every session opens with the same phrase lengths.
const MUSIC_SEED: u64 = 42;
/// Keeps the score under footsteps and strikes.
const MUSIC_MASTER_GAIN: f32 = 0.5;
/// Stems swell in and out over this long when the hour, weather or phrase turns.
const MUSIC_RAMP_MS: u32 = 1500;

struct Timbre {
    /// Ratio to the note's pitch, gain, and decay per second.
    partials: &'static [(f64, f64, f64)],
    attack_s: f64,
    release_s: f64,
    /// Loudest sample of the finished stem.
    peak: f32,
}

struct Note {
    beat: f64,
    beats: f64,
    midi: u8,
    gain: f64,
    /// `-1` is left and `1` is right.
    pan: f64,
}

// Close pairs of partials beat slowly against each other, so held notes move.
const PAD: Timbre = Timbre {
    partials: &[
        (1., 1., 0.),
        (1.0015, 0.7, 0.),
        (2., 0.22, 0.),
        (3., 0.07, 0.),
    ],
    attack_s: 1.8,
    release_s: 2.,
    peak: 0.2,
};
/// A silk-string pluck in the manner of a koto.
const PLUCK: Timbre = Timbre {
    partials: &[
        (1., 1., 1.7),
        (2., 0.45, 2.9),
        (3., 0.24, 4.3),
        (4.01, 0.12, 6.5),
        (6.02, 0.05, 11.),
    ],
    attack_s: 0.004,
    release_s: 0.6,
    peak: 0.24,
};
/// A breathy end-blown flute.
const FLUTE: Timbre = Timbre {
    partials: &[
        (1., 1., 0.),
        (1.008, 0.12, 0.),
        (2., 0.16, 0.),
        (3., 0.06, 0.),
    ],
    attack_s: 0.16,
    release_s: 0.4,
    peak: 0.18,
};
/// Round drum with the first modes of a circular skin.
const DRUM: Timbre = Timbre {
    partials: &[(1., 1., 6.), (1.59, 0.4, 9.), (2.14, 0.2, 13.)],
    attack_s: 0.004,
    release_s: 0.2,
    peak: 0.28,
};

/// A note of the D *Yo* scale (D E G A B). Those notes also belong to D Dorian
/// and D Mixolydian, so one score fits most of the director's scales.
const fn yo(octave: i8, degree: i16) -> u8 {
    ScaleMode::YoPentatonic.degree_midi(octave, degree)
}

const fn note(beat: f64, beats: f64, midi: u8, gain: f64, pan: f64) -> Note {
    Note {
        beat,
        beats,
        midi,
        gain,
        pan,
    }
}

// Two chords of two bars. Each swells while the other dies away.
const PAD_NOTES: [Note; 8] = [
    note(0., 10.5, yo(3, 0), 1., -0.2),
    note(0., 10.5, yo(3, 3), 0.7, 0.3),
    note(0., 10.5, yo(4, 0), 0.5, -0.5),
    note(0., 10.5, yo(4, 1), 0.4, 0.6),
    note(8., 10.5, yo(3, 2), 1., 0.2),
    note(8., 10.5, yo(3, 4), 0.6, -0.3),
    note(8., 10.5, yo(4, 0), 0.6, 0.5),
    note(8., 10.5, yo(4, 3), 0.35, -0.6),
];
const PLUCK_NOTES: [Note; 14] = [
    note(0., 5., yo(4, 0), 1., -0.3),
    note(0.5, 5., yo(4, 3), 0.7, 0.1),
    note(1.5, 5., yo(5, 0), 0.8, 0.3),
    note(3., 5., yo(5, 1), 0.6, 0.4),
    note(4., 5., yo(4, 3), 0.8, 0.),
    note(5.5, 5., yo(4, 4), 0.6, 0.2),
    note(6.5, 5., yo(4, 1), 0.7, -0.2),
    note(8., 5., yo(4, 2), 1., -0.3),
    note(8.5, 5., yo(4, 4), 0.7, 0.1),
    note(9.5, 5., yo(5, 0), 0.8, 0.3),
    note(11., 5., yo(4, 3), 0.6, 0.),
    note(12., 5., yo(4, 2), 0.8, -0.2),
    note(13.5, 5., yo(5, 1), 0.6, 0.4),
    note(14.5, 5., yo(5, 0), 0.7, 0.3),
];
const MELODY_NOTES: [Note; 6] = [
    note(1., 2.75, yo(4, 3), 0.8, 0.1),
    note(3.5, 1.75, yo(4, 4), 0.7, 0.1),
    note(5., 3., yo(5, 0), 1., 0.1),
    note(9., 1.75, yo(4, 4), 0.8, 0.1),
    note(10.5, 1.75, yo(4, 3), 0.7, 0.1),
    note(12., 3., yo(4, 2), 0.8, 0.1),
];
// A low beat on each downbeat, a lighter one answering it on the third.
const DRUM_NOTES: [Note; 8] = [
    note(0., 2., yo(2, 0), 1., 0.),
    note(2., 1., yo(3, 0), 0.35, 0.2),
    note(4., 2., yo(2, 0), 0.7, 0.),
    note(6., 1., yo(3, 0), 0.35, -0.2),
    note(8., 2., yo(2, 0), 0.9, 0.),
    note(10., 1., yo(3, 0), 0.35, 0.2),
    note(12., 2., yo(2, 0), 0.7, 0.),
    note(14., 1., yo(3, 0), 0.4, -0.2),
];

/// Interleaved stereo. A note that rings past the end carries on at the start,
/// so the loop has no seam to hide.
fn synth_stem(timbre: &Timbre, notes: &[Note]) -> Vec<f32> {
    const RATE: f64 = SFX_RATE_HZ as f64;
    let beat_frames = MUSIC_TEMPO.samples_per_beat() as f64;
    let ease = |x: f64| {
        let x = x.min(1.);
        x * x * (3. - 2. * x)
    };
    let mut pcm = vec![0_f32; MUSIC_LOOP_FRAMES * 2];
    for note in notes {
        let start = (note.beat * beat_frames) as usize;
        let len = (note.beats * beat_frames) as usize;
        let hz = f64::from(midi_to_hz(note.midi));
        let (right, left) = ((note.pan + 1.) * std::f64::consts::FRAC_PI_4).sin_cos();
        for &(ratio, gain, decay) in timbre.partials {
            // One complex turn per frame replaces a sine and an exponential.
            let (im, re) = (std::f64::consts::TAU * hz * ratio / RATE).sin_cos();
            let damp = (-decay / RATE).exp();
            let turn = (re * damp, im * damp);
            let mut tone = (gain * note.gain, 0.);
            for frame in 0..len {
                let rise = ease(frame as f64 / (RATE * timbre.attack_s));
                let fall = ease((len - frame) as f64 / (RATE * timbre.release_s));
                let sample = tone.1 * rise * fall;
                tone = (
                    tone.0 * turn.0 - tone.1 * turn.1,
                    tone.0 * turn.1 + tone.1 * turn.0,
                );
                let at = (start + frame) % MUSIC_LOOP_FRAMES * 2;
                pcm[at] += (sample * left) as f32;
                pcm[at + 1] += (sample * right) as f32;
            }
        }
    }
    let loudest = pcm.iter().fold(0_f32, |peak, x| peak.max(x.abs()));
    let scale = timbre.peak / loudest.max(f32::MIN_POSITIVE);
    pcm.iter_mut().for_each(|x| *x *= scale);
    pcm
}

/// Every stem starts silent. The director raises them.
fn compose() -> Result<MusicBusSource, MusicBusError> {
    let stem =
        |timbre, notes| StemBuffer::from_stereo_interleaved(synth_stem(timbre, notes).into());
    let bus = MusicBusSource::new(
        [
            Some(stem(&PAD, &PAD_NOTES)?),
            Some(stem(&PLUCK, &PLUCK_NOTES)?),
            Some(stem(&FLUTE, &MELODY_NOTES)?),
            Some(stem(&DRUM, &DRUM_NOTES)?),
        ],
        [0.; MAX_STEMS],
        MUSIC_MASTER_GAIN,
    )?;
    bus.set_ramp_duration_ms(MUSIC_RAMP_MS);
    Ok(bus)
}

/// Deterministic per-step `(speed, gain)` micro-variation so consecutive
/// footsteps never sound robotic while staying repeatable and bounded.
fn step_variation(step_index: u32) -> (f32, f32) {
    let mut z = step_index.wrapping_add(0x9e37_79b9);
    z = (z ^ (z >> 16)).wrapping_mul(0x7feb_352d);
    z = (z ^ (z >> 15)).wrapping_mul(0x846c_a68b);
    z ^= z >> 16;
    let u_pitch = (z & 0xffff) as f32 / 32767.5 - 1.;
    let u_gain = (z >> 16) as f32 / 65535.;
    let parity = if step_index.is_multiple_of(2) {
        STEP_FOOT_PARITY_PITCH
    } else {
        -STEP_FOOT_PARITY_PITCH
    };
    let speed = 1. + u_pitch * STEP_PITCH_VARIATION + parity;
    let gain = 1. - u_gain * STEP_GAIN_VARIATION;
    (speed, gain)
}

fn on_timber_porch(at: Vec3, houses: &[Building]) -> bool {
    if !at.is_finite() {
        return false;
    }
    houses.iter().any(|house| {
        let base = Vec3::from_array(house.base.metres());
        let [w, peak, d] = house.size_mm.map(|mm| mm as f32 / 1000.);
        let local = at - base;
        let (half_w, half_d) = (w * 0.5, d * 0.5);
        let on_steps = local.x.abs() <= PORCH_HALF_WIDTH_M
            && local.z >= half_d - 0.1
            && local.z <= half_d + PORCH_DEPTH_M
            && (PORCH_MIN_Y_M..=PORCH_MAX_Y_M).contains(&local.y);
        let indoors = local.x.abs() <= half_w
            && local.z.abs() <= half_d
            && (PORCH_MIN_Y_M..peak - ROOF_CLEARANCE_M).contains(&local.y);
        on_steps || indoors
    })
}

fn detect_surface(at: Vec3, houses: &[Building], paving: Option<&Paving>, wet: bool) -> Surface {
    if !at.is_finite() {
        return if wet {
            Surface::WetCobble
        } else {
            Surface::DryCobble
        };
    }
    if on_timber_porch(at, houses) {
        Surface::TimberPorch
    } else if paving.is_none_or(|p| p.height(at.xz(), f32::NEG_INFINITY).is_finite()) {
        if wet {
            Surface::WetCobble
        } else {
            Surface::DryCobble
        }
    } else {
        Surface::MeadowGrass
    }
}

/// Shelter factor in `[0, 1]`: `0` under open sky, up to `EAVE_SHELTER` under
/// eaves or porch hoods, and `1` inside a building footprint.
fn shelter_factor(at: Vec3, houses: &[Building]) -> f32 {
    if !at.is_finite() {
        return 0.;
    }
    let mut best = 0_f32;
    for house in houses {
        let base = Vec3::from_array(house.base.metres());
        let [w, peak, d] = house.size_mm.map(|mm| mm as f32 / 1000.);
        let local = at - base;
        if local.y < -2. || local.y >= peak - ROOF_CLEARANCE_M {
            continue;
        }
        let (half_w, half_d) = (w * 0.5, d * 0.5);
        if local.x.abs() <= half_w && local.z.abs() <= half_d {
            return 1.;
        }
        let eave_dx = (local.x.abs() - (half_w + EAVE_M)).max(0.);
        let eave_dz = (local.z.abs() - (half_d + EAVE_M)).max(0.);
        let eave_dist = Vec2::new(eave_dx, eave_dz).length();
        if eave_dist < SHELTER_FEATHER_M {
            best = best.max((1. - eave_dist / SHELTER_FEATHER_M) * EAVE_SHELTER);
        }
        if local.y <= PORCH_HOOD_HEIGHT_M {
            let porch_dx = (local.x.abs() - PORCH_HOOD_HALF_X_M).max(0.);
            let porch_dz = (local.z - (half_d + PORCH_HOOD_DEPTH_M))
                .max(half_d - local.z)
                .max(0.);
            let porch_dist = Vec2::new(porch_dx, porch_dz).length();
            if porch_dist < SHELTER_FEATHER_M {
                best = best.max((1. - porch_dist / SHELTER_FEATHER_M) * EAVE_SHELTER);
            }
        }
    }
    best.clamp(0., 1.)
}

/// Wind and rain loop gains. They never sum above 1.
fn ambience(weather: Weather) -> Vec2 {
    match weather {
        Weather::Clear => Vec2::new(0.6, 0.),
        Weather::Breeze => Vec2::new(1., 0.),
        Weather::Rain => Vec2::new(0., 0.75),
        Weather::Storm => Vec2::new(0.25, 0.75),
    }
}

/// Target gains for `[wind, rain_open, rain_muffled, nocturne]`.
/// All lanes are in `[0, 1]` and their sum never exceeds `1`.
fn target_gains(weather: Weather, time: TimeOfDay, shelter: f32) -> Vec4 {
    let shelter = sanitize_gain(shelter);
    let base = ambience(weather);
    let wind = base.x * (1. - WIND_SHELTER_DUCK * shelter);
    let rain_open = base.y * (1. - shelter);
    let rain_muffled = base.y * shelter * RAIN_MUFFLE_GAIN;
    let time_bed = match time {
        TimeOfDay::Dawn | TimeOfDay::Morning | TimeOfDay::Midday => 0.,
        TimeOfDay::Dusk => DUSK_NOCTURNE_GAIN,
        TimeOfDay::Night => NIGHT_NOCTURNE_GAIN,
    };
    let weather_duck = match weather {
        Weather::Clear | Weather::Breeze => 1.,
        Weather::Rain => RAIN_NOCTURNE_DUCK,
        Weather::Storm => STORM_NOCTURNE_DUCK,
    };
    let nocturne = time_bed * weather_duck * (1. - SHELTER_NOCTURNE_DUCK * shelter);
    let weather_sum = wind + rain_open + rain_muffled;
    let scale = if weather_sum + nocturne > 1. && weather_sum > 0. {
        (1. - nocturne) / weather_sum
    } else {
        1.
    };
    Vec4::new(
        wind * scale,
        rain_open * scale,
        rain_muffled * scale,
        nocturne,
    )
}

/// 1 beside the pool, easing to 0 at `BASIN_FAR_M`. Height is ignored.
fn basin_proximity(listener: Vec3, pool: Vec3) -> f32 {
    let distance = listener.xz().distance(pool.xz());
    if !distance.is_finite() {
        return 0.;
    }
    let t = ((distance - BASIN_NEAR_M) / (BASIN_FAR_M - BASIN_NEAR_M)).clamp(0., 1.);
    1. - t * t * (3. - 2. * t)
}

const CROSSFADE_PER_S: f32 = 0.7;
const MUTE_FADE_PER_S: f32 = 5.;
/// A stalled frame advances the fades by no more than this, so gain never jumps.
pub(crate) const MAX_FADE_STEP: Duration = Duration::from_millis(50);

#[derive(Default)]
struct Fade {
    /// Bed gains `[wind, rain, rain_muffled, nocturne]` move on a straight line and arrive together.
    beds: Vec4,
    level: f32,
    /// Smoothed `basin_proximity` of the listener.
    basin: f32,
}

impl Fade {
    fn advance(
        &mut self,
        weather: Weather,
        time: TimeOfDay,
        shelter: f32,
        muted: bool,
        elapsed: Duration,
    ) {
        let dt = elapsed.min(MAX_FADE_STEP).as_secs_f32();
        self.beds = self
            .beds
            .move_towards(target_gains(weather, time, shelter), CROSSFADE_PER_S * dt);
        let step = MUTE_FADE_PER_S * dt;
        self.level += (f32::from(!muted) - self.level).clamp(-step, step);
    }

    fn gains(&self) -> Vec4 {
        self.beds * self.level
    }

    fn approach_basin(&mut self, proximity: f32, elapsed: Duration) {
        let step = BASIN_SLEW_PER_S * elapsed.min(MAX_FADE_STEP).as_secs_f32();
        self.basin += (proximity - self.basin).clamp(-step, step);
    }

    /// `[open rain, pool]`. Their sum is the open-rain lane.
    fn split_rain(&self) -> Vec2 {
        let open = self.gains().y;
        let pool = open * BASIN_SHARE * self.basin;
        Vec2::new(open - pool, pool)
    }

    fn silent(&self, muted: bool) -> bool {
        muted && self.level == 0.
    }
}

/// A one-shot clip and its largest absolute sample.
#[derive(Clone)]
struct Clip {
    voice: Handle<Voice>,
    peak: f32,
    bus: AudioBus,
}

impl Clip {
    fn add(assets: &mut Assets<Voice>, pcm: Vec<f32>, bus: AudioBus) -> Self {
        let peak = pcm.iter().fold(0_f32, |peak, x| peak.max(x.abs()));
        Self {
            voice: assets.add(Voice::pcm(pcm, SFX_RATE_HZ)),
            peak,
            bus,
        }
    }
}

#[derive(Resource)]
struct Bank {
    cues: [Clip; ALL.len()],
    feedback: [Clip; FEEDBACK.len()],
    combat_enter_after_guard: Clip,
    steps: [Clip; Surface::ALL.len()],
    rain_muffled: Handle<Voice>,
    nocturne: Handle<Voice>,
    rain_basin: Handle<Voice>,
}

#[derive(Component)]
struct Bed(BedKind);

/// The one player of the adaptive score.
#[derive(Component)]
struct Music;

#[derive(Resource)]
struct Score(Handle<MusicBusSource>);

/// Ceiling for the summed peaks of all one-shots, just below full scale.
/// The score, the ambience beds and dialogue are mixed outside it.
const EFFECTS_BUDGET: f32 = 0.98;

#[derive(Component)]
struct EffectPlayer;

struct Effect {
    bus: AudioBus,
    peak: f32,
    // Authored settings, including the step's speed and gain.
    settings: PlaybackSettings,
    // Store base × retained attenuation together to preserve the original
    // f32 rounding at unity. Never fold a user trim into this value.
    limited_base: f32,
    applied: f32,
}

struct Playing {
    id: VoiceId,
    entity: Entity,
    /// Absent for the score and the ambience beds.
    effect: Option<Effect>,
}

/// Every player this module starts, never more than `MAX_ACTIVE_VOICES`.
/// Spoken dialogue in voice.rs plays outside it.
#[derive(Resource, Default)]
struct Voices {
    governor: VoiceGovernor,
    players: [Option<Playing>; MAX_ACTIVE_VOICES],
}

impl Voices {
    /// Free finished or discarded slots before admitting this frame's cues.
    fn reap(&mut self, mut playing: impl FnMut(&Playing) -> bool) {
        for player in &mut self.players {
            if let Some(voice) = player
                && !playing(voice)
            {
                self.governor.release(voice.id);
                *player = None;
            }
        }
    }

    /// Spawns the player if it gets a slot, and stops the voice it replaces.
    /// Returns its slot.
    fn play(
        &mut self,
        commands: &mut Commands,
        priority: VoicePriority,
        now_sample: u64,
        tag: u32,
        player: impl Bundle,
    ) -> Option<usize> {
        // Speed varies, so a slot is held until its player is gone and not for
        // the length of its clip.
        let (id, slot) = match self.governor.request(priority, now_sample, None, tag) {
            VoiceOutcome::Allocated { id, slot_index } => (id, slot_index),
            VoiceOutcome::Stolen { id, slot_index, .. } => {
                if let Some(evicted) = &self.players[slot_index] {
                    commands.entity(evicted.entity).try_despawn();
                }
                (id, slot_index)
            }
            VoiceOutcome::Rejected => return None,
        };
        self.players[slot] = Some(Playing {
            id,
            entity: commands.spawn(player).id(),
            effect: None,
        });
        Some(slot)
    }

    /// Plays a one-shot. Call `limit` once all of this frame's are admitted.
    fn play_effect(
        &mut self,
        commands: &mut Commands,
        priority: VoicePriority,
        now_sample: u64,
        tag: u32,
        clip: &Clip,
        settings: PlaybackSettings,
    ) {
        let player = (EffectPlayer, AudioPlayer(clip.voice.clone()), settings);
        if let Some(slot) = self.play(commands, priority, now_sample, tag, player)
            && let Some(playing) = &mut self.players[slot]
        {
            playing.effect = Some(Effect {
                bus: clip.bus,
                peak: clip.peak,
                settings,
                limited_base: settings.volume.to_linear(),
                applied: settings.volume.to_linear(),
            });
        }
    }

    /// Scales all one-shots down together when their peaks could add up past
    /// `EFFECTS_BUDGET`, and reports each new setting. A lowered voice keeps
    /// its gain to the end, so nothing swells when another voice finishes.
    fn limit(&mut self, mix: &Mix, mut apply: impl FnMut(Entity, PlaybackSettings)) {
        let effects = self.players.iter().flatten();
        let sum: f32 = effects
            .filter_map(|p| p.effect.as_ref())
            .map(|e| e.peak * (e.limited_base * mix.gain(e.bus)))
            .sum();
        let scale = if sum > EFFECTS_BUDGET {
            EFFECTS_BUDGET / sum
        } else {
            1.0
        };
        // When two rows move in opposite directions, lower running sinks
        // before raising any of them. New players open from deferred settings.
        let mut increases = [None; MAX_ACTIVE_VOICES];
        for (slot, playing) in self.players.iter_mut().flatten().enumerate() {
            if let Some(e) = &mut playing.effect {
                e.limited_base *= scale;
                let gain = e.limited_base * mix.gain(e.bus);
                if gain == e.applied {
                    continue;
                }
                if gain < e.applied {
                    apply(playing.entity, e.settings.with_volume(Volume::Linear(gain)));
                } else {
                    increases[slot] = Some((playing.entity, &e.settings, gain));
                }
                e.applied = gain;
            }
        }
        for (entity, settings, gain) in increases.into_iter().flatten() {
            apply(entity, settings.with_volume(Volume::Linear(gain)));
        }
    }
}

/// Governor tags of the players that are not cues. A cue uses its discriminant.
const MUSIC_TAG: u32 = u32::MAX;
const BED_TAG: u32 = u32::MAX - 1;

/// Under a flood of sounds footsteps go first and combat goes last.
fn priority(cue: Cue) -> VoicePriority {
    match cue {
        Step | Jump | Land => VoicePriority::Foley,
        Gather | Forge | Order | Wind | Rain | TeaSip => VoicePriority::Ambience,
        Dodge | LightStrike | HeavyStrike | Guard => VoicePriority::Combat,
    }
}

/// Session mix routing is independent of admission priority. In particular,
/// Dodge is movement, and low-priority wildlife calls are warnings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AudioBus {
    Environmental,
    Movement,
    Crafting,
    Warning,
}

impl Cue {
    fn bus(self) -> AudioBus {
        match self {
            Wind | Rain => AudioBus::Environmental,
            Step | Jump | Land | Dodge => AudioBus::Movement,
            Gather | Forge | Order | TeaSip => AudioBus::Crafting,
            LightStrike | HeavyStrike | Guard => AudioBus::Warning,
        }
    }
}

impl Feedback {
    fn bus(self) -> AudioBus {
        match self {
            CraftStart | CraftWork | CraftFinish | CraftFailure => AudioBus::Crafting,
            CombatEnter | CombatExit | AlertRustle | WarningGrowl | ChargeSnap | AlarmCall => {
                AudioBus::Warning
            }
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct BusControl {
    pub level: u8,
    pub muted: bool,
}

impl Default for BusControl {
    fn default() -> Self {
        Self {
            level: 100,
            muted: false,
        }
    }
}

#[derive(Resource, Default)]
pub(crate) struct Mix {
    pub muted: bool,
    capture: bool,
    buses: [BusControl; 4],
}

impl Mix {
    pub(crate) fn bus_mut(&mut self, bus: AudioBus) -> &mut BusControl {
        &mut self.buses[bus as usize]
    }

    // The master is applied separately so music and beds retain their fade.
    pub(crate) fn gain(&self, bus: AudioBus) -> f32 {
        let row = self.buses[bus as usize];
        if row.muted {
            0.0
        } else {
            f32::from(row.level.min(100)) / 100.0
        }
    }
}

#[derive(Component)]
pub(crate) struct AudioLabel;

pub fn controls(app: &mut App) {
    app.init_resource::<crate::dialogue::Speech>()
        .init_resource::<Mix>()
        .add_message::<Cue>()
        .add_message::<Feedback>()
        .add_message::<encounter::Blow>()
        .add_systems(PreUpdate, toggle.after(bevy::input::InputSystems))
        .init_resource::<encounter::Contact>()
        .add_systems(
            Update,
            encounter::encounter.run_if(
                not(resource_exists::<crate::qa::Suite>)
                    .and_then(not(resource_exists::<crate::motion_qa::Run>)),
            ),
        )
        .add_systems(
            PostUpdate,
            (
                movement,
                combat_edges,
                encounter::blows.run_if(resource_exists::<Snapshot>),
            ),
        );
}

pub fn register(app: &mut App, capture: bool) {
    app.add_audio_source::<Voice>().insert_resource(Mix {
        muted: capture,
        capture,
        ..default()
    });
    crate::mp3::register(app);
    if !capture {
        app.add_audio_source::<MusicBusSource>();
        score(app);
        mixer::<AudioSink>(app);
    }
}

/// Composes the score and hands its stems to the director.
fn score(app: &mut App) {
    let bus = match compose() {
        Ok(bus) => bus,
        Err(error) => {
            error!("Cannot compose the score ({error}). Playing without music.");
            return;
        }
    };
    app.insert_resource(bus.controls())
        .insert_resource(MaDirector::new(
            MUSIC_SEED,
            MUSIC_TEMPO,
            MusicContext::default(),
        ));
    let clip = app
        .world_mut()
        .resource_mut::<Assets<MusicBusSource>>()
        .add(bus);
    app.insert_resource(Score(clip)).add_systems(
        Update,
        conduct
            .after(crate::atmosphere::read_sky)
            .after(encounter::encounter),
    );
}

/// `S` is Bevy's `AudioSink`. Tests stand in a sink that needs no output device.
fn mixer<S: AudioSinkPlayback + Component<Mutability = Mutable>>(app: &mut App) {
    app.add_systems(Startup, prepare).add_systems(
        PostUpdate,
        (blend::<S>, playback::<S>)
            .chain()
            .after(movement)
            .after(combat_edges)
            .after(encounter::blows)
            .before(TransformSystems::Propagate),
    );
}

/// Follows the clock and weather that the sky shows, in solo and online play.
/// Reads the world and never writes to it.
fn conduct(
    sky: Res<Sky>,
    encounter: Option<Res<EncounterAudio>>,
    time: Res<Time<Real>>,
    controls: Res<MusicBusControls>,
    mut director: ResMut<MaDirector>,
    mut carry: Local<u128>,
) {
    director.set_context(MusicContext {
        time: sky.0.time,
        weather: sky.0.weather,
        combat_intensity: encounter.as_deref().map_or(0., EncounterAudio::intensity),
    });
    director.advance(whole_samples(time.delta(), &mut carry));
    director.apply_to_controls(&controls);
}

/// Whole samples in `elapsed`. The rest stays in `carry`, so frames of any
/// length add up exactly.
fn whole_samples(elapsed: Duration, carry: &mut u128) -> u64 {
    const NANOS_PER_S: u128 = 1_000_000_000;
    let scaled = elapsed.as_nanos() * u128::from(SFX_RATE_HZ) + *carry;
    *carry = scaled % NANOS_PER_S;
    u64::try_from(scaled / NANOS_PER_S).unwrap_or(u64::MAX)
}

fn prepare(mut commands: Commands, mut assets: ResMut<Assets<Voice>>, score: Option<Res<Score>>) {
    // Nothing else asks for `Critical`, so the beds and the score keep their slots.
    let mut voices = Voices::default();
    if let Some(score) = score {
        voices.play(
            &mut commands,
            VoicePriority::Critical,
            0,
            MUSIC_TAG,
            (
                Music,
                AudioPlayer(score.0.clone()),
                // The source loops itself without a gap.
                PlaybackSettings::ONCE.with_volume(Volume::Linear(0.)),
            ),
        );
    }
    let steps = Surface::ALL.map(|surface| Clip::add(&mut assets, synth_step(surface), Step.bus()));
    let cues = ALL.map(|cue| {
        if cue == Step {
            steps[Surface::DryCobble as usize].clone()
        } else {
            Clip::add(&mut assets, synth(cue), cue.bus())
        }
    });
    let rain_muffled = assets.add(Voice::pcm(synth_rain_muffled(), SFX_RATE_HZ));
    let nocturne = assets.add(Voice::pcm(synth_nocturne(), SFX_RATE_HZ));
    let rain_basin = assets.add(Voice::pcm(synth_rain_basin(), SFX_RATE_HZ));
    let bank = Bank {
        cues,
        feedback: FEEDBACK.map(|cue| Clip::add(&mut assets, synth_feedback(cue), cue.bus())),
        combat_enter_after_guard: Clip::add(
            &mut assets,
            synth_combat_enter_after_guard(),
            CombatEnter.bus(),
        ),
        steps,
        rain_muffled,
        nocturne,
        rain_basin,
    };
    for kind in BedKind::ALL {
        let clip = match kind {
            BedKind::Wind => bank.cues[Wind as usize].voice.clone(),
            BedKind::Rain => bank.cues[Rain as usize].voice.clone(),
            BedKind::RainMuffled => bank.rain_muffled.clone(),
            BedKind::Nocturne => bank.nocturne.clone(),
            BedKind::Basin => bank.rain_basin.clone(),
        };
        voices.play(
            &mut commands,
            VoicePriority::Critical,
            0,
            BED_TAG,
            (
                Bed(kind),
                AudioPlayer(clip),
                PlaybackSettings::LOOP.with_volume(Volume::Linear(0.)),
            ),
        );
    }
    commands.insert_resource(bank);
    commands.insert_resource(voices);
}

fn toggle(
    speech: Res<crate::dialogue::Speech>,
    keys: Res<ButtonInput<KeyCode>>,
    mut mix: ResMut<Mix>,
    mut labels: Query<&mut Text, With<AudioLabel>>,
) {
    if !mix.capture {
        if keys.just_pressed(KeyCode::KeyM) {
            mix.muted = !mix.muted;
        }
        // F2–F5 toggle a row. Hold Delete/Insert to lower/raise by 5%,
        // or both to reset just that row. No gameplay bindings are consumed.
        for (key, bus) in [
            (KeyCode::F2, AudioBus::Environmental),
            (KeyCode::F3, AudioBus::Movement),
            (KeyCode::F4, AudioBus::Crafting),
            (KeyCode::F5, AudioBus::Warning),
        ] {
            if keys.just_pressed(key) {
                let row = mix.bus_mut(bus);
                match (keys.pressed(KeyCode::Delete), keys.pressed(KeyCode::Insert)) {
                    (true, true) => *row = BusControl::default(),
                    (true, false) => row.level = row.level.saturating_sub(5),
                    (false, true) => row.level = row.level.saturating_add(5).min(100),
                    (false, false) => row.muted = !row.muted,
                }
            }
        }
    }
    if mix.is_changed() || speech.is_changed() {
        for mut label in &mut labels {
            label.0 = speech.label(if mix.muted { "audio-off" } else { "audio-on" });
        }
    }
}

fn combat_edges(
    encounter: Option<Res<EncounterAudio>>,
    mut previous: Local<Option<bool>>,
    mut cues: MessageWriter<Feedback>,
) {
    let Some(encounter) = encounter else {
        *previous = None;
        return;
    };
    let fighting = encounter.intensity() >= COMBAT_BREAK_SILENCE_THRESHOLD;
    if let Some(cue) = Feedback::combat(previous.replace(fighting), fighting) {
        cues.write(cue);
    }
}

fn movement(
    player: Query<(), With<Player>>,
    rigs: Query<(&ChildOf, &Response)>,
    mut previous: Local<Option<(bool, bool)>>,
    mut cues: MessageWriter<Cue>,
) {
    let Some((_, response)) = rigs
        .iter()
        .find(|(parent, _)| player.contains(parent.parent()))
    else {
        *previous = None;
        return;
    };
    let (flying, side, moving) = response.gait.footfall();
    if let Some((airborne, last)) = previous.replace((flying, side)) {
        if airborne != flying {
            cues.write(if flying { Jump } else { Land });
        } else if !flying && moving && last != side {
            cues.write(Step);
        }
    }
}

/// Follows the simulation, so any input that starts a dodge is heard once.
/// A save resumed during a dodge stays quiet.
pub fn dodges(
    journal: Res<RegionJournal>,
    mut previous: Local<Option<bool>>,
    mut cues: MessageWriter<Cue>,
) {
    let dodging = journal.sim().dodge(0).is_some();
    if previous.replace(dodging) == Some(false) && dodging {
        cues.write(Dodge);
    }
}

// Only the owner's earned practice counts. A disappearing public order alone
// might have been filled by another player.
pub fn confirmed_work(old: &OwnerState, new: &OwnerState, cues: &mut MessageWriter<Cue>) {
    let increased = |skill| new.skills.xp(skill) > old.skills.xp(skill);
    if increased(Skill::Foraging) {
        cues.write(Gather);
    }
    for kind in ItemKind::RECIPES {
        if increased(kind.recipe().unwrap().skill) {
            let made = new.inventory.items().iter().any(|item| {
                item.kind == kind
                    && item.provenance.is_some()
                    && !old.inventory.items().contains(item)
            });
            cues.write(if made { Forge } else { Order });
        }
    }
}

type MasterSink<'a, S> = (&'a mut S, Option<&'a Bed>, Has<Music>);

/// The plaza pool is the only mesh with water optics.
type PoolFilter = With<MeshMaterial3d<WaterOptics>>;

/// Writes only a real change, so a settled sink is left untouched. Silence is
/// always written exactly.
fn write_volume<S: AudioSinkPlayback + Component<Mutability = Mutable>>(
    sink: &mut Mut<S>,
    gain: f32,
) {
    let current = sink.volume().to_linear();
    if (current - gain).abs() > VOLUME_EPSILON || (gain == 0. && current != 0.) {
        sink.set_volume(Volume::Linear(gain));
    }
}

#[allow(clippy::too_many_arguments)]
fn blend<S: AudioSinkPlayback + Component<Mutability = Mutable>>(
    mix: Res<Mix>,
    sky: Res<Sky>,
    time: Res<Time>,
    player: Query<&Transform, With<Player>>,
    pools: Query<&Transform, PoolFilter>,
    valley: Option<Res<Valley>>,
    mut fade: Local<Fade>,
    mut sinks: Query<MasterSink<S>, Without<EffectPlayer>>,
) {
    let shelter = match (player.single().ok(), valley.as_deref()) {
        (Some(pose), Some(valley)) => shelter_factor(pose.translation, &valley.houses),
        _ => 0.,
    };
    if sinks.iter().any(|(_, bed, music)| music || bed.is_some()) {
        fade.advance(sky.0.weather, sky.0.time, shelter, mix.muted, time.delta());
        let proximity = player.single().ok().map_or(0., |at| {
            pools.iter().fold(0_f32, |near, pool| {
                near.max(basin_proximity(at.translation, pool.translation))
            })
        });
        fade.approach_basin(proximity, time.delta());
    }
    let gains = fade.gains();
    let rain = fade.split_rain();
    for (mut sink, bed, music) in &mut sinks {
        let silent = if let Some(bed) = bed {
            let gain = match bed.0 {
                BedKind::Wind => gains.x,
                BedKind::Rain => rain.x,
                BedKind::RainMuffled => gains.z,
                BedKind::Nocturne => gains.w,
                BedKind::Basin => rain.y,
            };
            write_volume(&mut sink, gain * mix.gain(AudioBus::Environmental));
            fade.silent(mix.muted)
        } else if music {
            write_volume(&mut sink, fade.level);
            fade.silent(mix.muted)
        } else {
            mix.muted
        };
        if silent && !sink.is_muted() {
            sink.mute();
        } else if !silent && sink.is_muted() {
            sink.unmute();
        }
    }
}

/// The looping beds and the one-shots, as one parameter to stay inside Bevy's limit of 16.
type Players<'w, 's, S> = (
    Query<'w, 's, (), (With<Bed>, With<S>)>,
    Query<'w, 's, TrackedVoice<'static, S>, With<PlaybackSettings>>,
);

/// The fights of connected play. Without a `Snapshot` no blow is ever written.
#[derive(bevy::ecs::system::SystemParam)]
struct Blows<'w, 's> {
    read: MessageReader<'w, 's, encounter::Blow>,
    /// A second cursor, as for `Cue`.
    upcoming: MessageReader<'w, 's, encounter::Blow>,
    snapshot: Option<Res<'w, Snapshot>>,
    clips: ResMut<'w, Assets<Voice>>,
}

type TrackedVoice<'a, S> = (Option<&'a mut S>, Has<Bed>, Has<Music>);

#[allow(clippy::too_many_arguments)]
fn playback<S: AudioSinkPlayback + Component<Mutability = Mutable>>(
    mut commands: Commands,
    mut cues: MessageReader<Cue>,
    // A second cursor on the same cues, to see a `Guard` before `feedback` is
    // admitted without changing the admission order.
    mut upcoming: MessageReader<Cue>,
    mut feedback: MessageReader<Feedback>,
    mut blows: Blows,
    bank: Res<Bank>,
    mix: Res<Mix>,
    sky: Res<Sky>,
    shade: Option<Res<Shade>>,
    valley: Option<Res<Valley>>,
    paving: Option<Res<Paving>>,
    player: Query<&Transform, With<Player>>,
    (beds, mut playing): Players<S>,
    time: Res<Time>,
    mut voices: ResMut<Voices>,
    mut step_count: Local<u32>,
) {
    let audible = !mix.muted && !beds.is_empty();
    voices.reap(|voice| {
        let entity = voice.entity;
        let Ok((sink, bed, music)) = playing.get_mut(entity) else {
            return false;
        };
        if bed || music {
            return true;
        }
        // One-shots use resident clips and receive their sink by the next
        // frame. Discard stale players before a rapid unmute can revive them.
        let suppressed = voice
            .effect
            .as_ref()
            .is_some_and(|e| mix.gain(e.bus) == 0.0);
        if !audible || suppressed || sink.as_deref().is_none_or(AudioSinkPlayback::empty) {
            if let Some(mut sink) = sink {
                sink.mute();
                sink.stop();
            }
            commands.entity(entity).try_despawn();
            return false;
        }
        true
    });
    // Drain every cue, muted or not, so none is seen again in a later update.
    let guarding = upcoming
        .read()
        .fold(false, |seen, &cue| seen | (cue == Guard));
    let guarding = blows
        .upcoming
        .read()
        .fold(guarding, |seen, blow| seen | blow.own_guard());
    if !audible {
        cues.clear();
        feedback.clear();
        blows.read.clear();
        return;
    }
    let now = (time.elapsed_secs_f64() * f64::from(SFX_RATE_HZ)) as u64;
    for &cue in feedback.read() {
        // `Guard` shares the warning row, so it is audible whenever this is.
        let clip = if cue == CombatEnter && guarding {
            &bank.combat_enter_after_guard
        } else {
            &bank.feedback[cue as usize]
        };
        if mix.gain(clip.bus) == 0.0 {
            continue;
        }
        let priority = match cue {
            CombatEnter | CombatExit | WarningGrowl | ChargeSnap => VoicePriority::Combat,
            CraftStart | CraftWork | CraftFinish | CraftFailure | AlertRustle | AlarmCall => {
                VoicePriority::Ambience
            }
        };
        voices.play_effect(
            &mut commands,
            priority,
            now,
            ALL.len() as u32 + cue as u32,
            clip,
            PlaybackSettings::DESPAWN,
        );
    }
    let wet = shade.as_deref().map_or_else(
        || matches!(sky.0.weather, Weather::Rain | Weather::Storm),
        |s| s.wet >= WET_COBBLE_THRESHOLD,
    );
    let surface = player.single().ok().map_or(
        if wet {
            Surface::WetCobble
        } else {
            Surface::DryCobble
        },
        |pose| {
            let houses = valley.as_deref().map_or(&[][..], |v| v.houses.as_slice());
            detect_surface(pose.translation, houses, paving.as_deref(), wet)
        },
    );
    for cue in cues.read() {
        // `blows` already plays the strike that earned this cue, which still
        // drives the camera shake and sparks.
        if blows.snapshot.is_some() && priority(*cue) == VoicePriority::Combat {
            continue;
        }
        let (clip, settings) = if *cue == Step {
            let (speed, gain) = step_variation(*step_count);
            *step_count = step_count.wrapping_add(1);
            (
                &bank.steps[surface as usize],
                PlaybackSettings::DESPAWN
                    .with_speed(speed)
                    .with_volume(Volume::Linear(gain)),
            )
        } else {
            (&bank.cues[*cue as usize], PlaybackSettings::DESPAWN)
        };
        if mix.gain(clip.bus) == 0.0 {
            continue;
        }
        voices.play_effect(
            &mut commands,
            priority(*cue),
            now,
            *cue as u32,
            clip,
            settings,
        );
    }
    for blow in blows.read.read() {
        let (cue, speed, gain) = blow.kind.clip();
        let clip = &bank.cues[cue as usize];
        if mix.gain(clip.bus) == 0.0 {
            continue;
        }
        // In the middle, mono sounds the same and needs no clip of its own.
        let placed = (blow.ears != [1.; 2])
            .then(|| blows.clips.get(&clip.voice).map(|v| v.placed(blow.ears)))
            .flatten()
            .map(|voice| Clip {
                voice: blows.clips.add(voice),
                ..*clip
            });
        voices.play_effect(
            &mut commands,
            // At `Ambience`, other players' blows never silence the player's own
            // `Combat` or `Critical` sounds. They can replace other ambience
            // or foley.
            if blow.own {
                VoicePriority::Combat
            } else {
                VoicePriority::Ambience
            },
            now,
            (ALL.len() + FEEDBACK.len()) as u32 + cue as u32,
            placed.as_ref().unwrap_or(clip),
            PlaybackSettings::DESPAWN
                .with_speed(speed)
                .with_volume(Volume::Linear(gain * blow.gain)),
        );
    }
    voices.limit(&mix, |entity, settings| match playing.get_mut(entity) {
        Ok((Some(mut sink), ..)) => sink.set_volume(settings.volume),
        // Admitted this frame. Bevy opens its sink from these settings.
        _ => {
            commands.entity(entity).try_insert(settings);
        }
    });
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::live::{QueuedIntent, tests as live};
    use bevy::ecs::system::RunSystemOnce;
    use elnath_sim::{
        Atlas, MM_PER_TICK, PRIMITIVE_GUARD_STANCE, PRIMITIVE_LIGHT_STRIKE, RegionIntent,
        SkillPrimitiveId, combat::CombatActionState, fighter::SpiritPhase,
    };

    /// A living region with the actor standing at the training clearing.
    pub(crate) fn clearing_atlas() -> Atlas {
        let mut atlas = Atlas::new(crate::REGION.seed, 1, elnath_worldgen::generate).unwrap();
        atlas.step(&[RegionIntent::Move([0; 3])]).unwrap();
        atlas.enable_living();
        let clearing = atlas.region([0, 0]).unwrap().training_clearing().unwrap();
        for _ in 0..2_000 {
            let at = atlas.region([0, 0]).unwrap().actor(0).unwrap();
            let dx = i64::from(clearing.0[0] - at.0[0]);
            let dz = i64::from(clearing.0[2] - at.0[2]);
            let dist = (dx * dx + dz * dz).isqrt() + 1;
            if dist <= 100 {
                return atlas;
            }
            let step = dist.min(i64::from(MM_PER_TICK));
            let toward = [(dx * step / dist) as i16, 0, (dz * step / dist) as i16];
            atlas.step(&[RegionIntent::Move(toward)]).unwrap();
        }
        panic!("did not reach the clearing");
    }

    fn skill(skill: SkillPrimitiveId, aim: [i16; 2]) -> RegionIntent {
        RegionIntent::UseSkill {
            skill,
            target: None,
            aim,
        }
    }

    /// [`clearing_atlas`] one strike later, with the Training Spirit awake.
    pub(super) fn awake_atlas() -> Atlas {
        let mut atlas = clearing_atlas();
        atlas
            .step(&[skill(PRIMITIVE_LIGHT_STRIKE, [1_000, 0])])
            .unwrap();
        atlas
    }

    #[test]
    fn damaging_region_strike_emits_once_and_replays() {
        let mut app = live::client_from(awake_atlas());
        record(&mut app);
        for _ in 0..60 {
            let strike = skill(PRIMITIVE_LIGHT_STRIKE, [1_000, 0]);
            if live::sim(&app).check(0, strike).is_ok() {
                app.world_mut().resource_mut::<QueuedIntent>().0 = Some(strike);
            }
            live::frame(&mut app, 17);
            if live::sim(&app)
                .disciplines(0)
                .unwrap()
                .xp(elnath_core::DISCIPLINE_COMBAT)
                > 0
            {
                break;
            }
        }
        live::frame(&mut app, 50);
        let heard = app.world().resource::<Heard>();
        assert_eq!(heard.cues.iter().filter(|c| **c == LightStrike).count(), 1);
        live::assert_replay_from(&app, awake_atlas());
    }

    /// [`clearing_atlas`] with the spirit awake and nobody yet touched. It
    /// wakes uphill of the swing that called it, and a few steps up and to the
    /// west then bring the player within its reach.
    pub(crate) fn missed_atlas() -> Atlas {
        let mut atlas = clearing_atlas();
        atlas
            .step(&[skill(PRIMITIVE_LIGHT_STRIKE, [0, -1_000])])
            .unwrap();
        for _ in 0..40 {
            atlas.step(&[RegionIntent::Move([-53, 0, -53])]).unwrap();
        }
        atlas
    }

    #[derive(Resource, Default)]
    struct Heard {
        cues: Vec<Cue>,
        feedback: Vec<Feedback>,
    }

    fn record(app: &mut App) {
        app.init_resource::<Heard>().add_systems(
            Last,
            |mut cues: MessageReader<Cue>,
             mut feedback: MessageReader<Feedback>,
             mut heard: ResMut<Heard>| {
                heard.cues.extend(cues.read().copied());
                heard.feedback.extend(feedback.read().copied());
            },
        );
    }

    /// (`Cue::Guard` messages, `CombatEnter` edges) so far.
    fn guards_and_enters(app: &App) -> (usize, usize) {
        let heard = app.world().resource::<Heard>();
        let guards = heard.cues.iter().filter(|c| **c == Cue::Guard).count();
        let enters = heard
            .feedback
            .iter()
            .filter(|f| **f == Feedback::CombatEnter)
            .count();
        (guards, enters)
    }

    fn intensity(app: &App) -> f32 {
        app.world().resource::<EncounterAudio>().intensity()
    }

    fn combat_stem(app: &App) -> f32 {
        app.world().resource::<MusicBusControls>().all_targets()[3]
    }

    /// Runs one fixed step with `intent` queued for it.
    fn step(app: &mut App, intent: RegionIntent) {
        app.world_mut().resource_mut::<QueuedIntent>().0 = Some(intent);
        live::frame(app, 17);
    }

    #[test]
    fn a_blocked_spirit_strike_sounds_guard_and_a_staggered_combat_enter() {
        let start = missed_atlas();
        let mut app = live::client_from(missed_atlas());
        install_fake_mixer(&mut app);
        app.world_mut().run_system_once(prepare).unwrap();
        record(&mut app);
        // Raise the guard a few ticks before the telegraphed strike lands.
        let spirit = loop {
            live::frame(&mut app, 17);
            let fighter = live::sim(&app).fighter(0).unwrap();
            let spirit = fighter.training_spirit.unwrap();
            let SpiritPhase::Telegraph {
                remaining_ticks, ..
            } = spirit.phase
            else {
                panic!("the spirit was not winding up");
            };
            if remaining_ticks <= 12 {
                break spirit;
            }
        };
        let fighter = live::sim(&app).fighter(0).unwrap();
        assert_eq!((fighter.hp, spirit.hp), (fighter.max_hp, spirit.max_hp));
        assert_eq!(guards_and_enters(&app), (0, 0));
        assert_eq!(intensity(&app), 0., "no contact yet");
        let before = combat_stem(&app);

        let at = live::sim(&app).actor(0).unwrap().0;
        let [dx, dz] = [0, 2].map(|i| i64::from(spirit.body.position.0[i] - at[i]));
        let length = (dx * dx + dz * dz).isqrt().max(1);
        let toward = [dx, dz].map(|c| (c * 1_000 / length) as i16);
        step(&mut app, skill(PRIMITIVE_GUARD_STANCE, toward));
        for _ in 0..30 {
            if guards_and_enters(&app).0 > 0 {
                break;
            }
            live::frame(&mut app, 17);
        }
        assert_eq!(guards_and_enters(&app), (1, 1), "same frame");
        assert_eq!(intensity(&app), 1.);
        // Sinks attach a frame after their players spawn.
        live::frame(&mut app, 17);
        let played = sounding(&mut app);
        let mut late = vec![0.; 2_160];
        late.extend(synth_feedback(Feedback::CombatEnter));
        assert!(played.contains(&synth(Cue::Guard)));
        assert!(played.contains(&late));
        for _ in 0..30 {
            live::frame(&mut app, 17);
        }
        assert!(combat_stem(&app) > before);
        assert_eq!(guards_and_enters(&app), (1, 1), "once per block");
        live::assert_replay_from(&app, start);
    }

    /// Steps until the spirit's strike is at most `ticks` away, then returns
    /// the aim from the player to it.
    fn await_strike(app: &mut App, ticks: u16) -> [i16; 2] {
        let spirit = loop {
            live::frame(app, 17);
            let spirit = live::sim(app).fighter(0).unwrap().training_spirit.unwrap();
            let SpiritPhase::Telegraph {
                remaining_ticks, ..
            } = spirit.phase
            else {
                panic!("the spirit was not winding up");
            };
            if u16::from(remaining_ticks) <= ticks {
                break spirit;
            }
        };
        let at = live::sim(app).actor(0).unwrap().0;
        let [dx, dz] = [0, 2].map(|i| i64::from(spirit.body.position.0[i] - at[i]));
        let length = (dx * dx + dz * dz).isqrt().max(1);
        [dx, dz].map(|c| (c * 1_000 / length) as i16)
    }

    /// A client about to be struck by the spirit, with a fake mixer and
    /// everything heard recorded.
    fn missed_client() -> App {
        let mut app = live::client_from(missed_atlas());
        install_fake_mixer(&mut app);
        app.world_mut().run_system_once(prepare).unwrap();
        record(&mut app);
        app
    }

    #[test]
    fn a_hit_from_behind_a_raised_guard_sounds_no_block() {
        let mut app = missed_client();
        let toward = await_strike(&mut app, 12);
        let stagger = app
            .world()
            .resource::<Bank>()
            .combat_enter_after_guard
            .voice
            .clone();
        step(&mut app, skill(PRIMITIVE_GUARD_STANCE, toward.map(|c| -c)));
        let mut guarding = false;
        for _ in 0..30 {
            let fighter = live::sim(&app).fighter(0).unwrap();
            if fighter.hp < fighter.max_hp {
                break;
            }
            guarding = matches!(fighter.action, CombatActionState::Guard { .. });
            live::frame(&mut app, 17);
        }
        assert!(guarding, "the guard was up until the hit");
        // The hit lands in full and knocks the guard down into a flinch.
        let fighter = live::sim(&app).fighter(0).unwrap();
        assert!(fighter.hp < fighter.max_hp && fighter.hitstop_ticks > 0);
        assert_eq!(fighter.action, CombatActionState::Neutral);
        assert!(fighter.flinch_ticks > 0);
        for _ in 0..30 {
            live::frame(&mut app, 17);
            let world = app.world_mut();
            assert!(
                world
                    .query::<&AudioPlayer<Voice>>()
                    .iter(world)
                    .all(|p| p.0 != stagger)
            );
        }
        assert_eq!(guards_and_enters(&app), (0, 1));
    }

    #[test]
    fn a_just_guard_that_ends_inside_one_slow_frame_still_enters_combat() {
        let start = missed_atlas();
        let mut app = missed_client();
        let toward = await_strike(&mut app, 3);
        step(&mut app, skill(PRIMITIVE_GUARD_STANCE, toward));
        assert_eq!(guards_and_enters(&app), (0, 0));
        assert_eq!(intensity(&app), 0., "no contact yet");
        let tick = live::sim(&app).tick();
        live::frame(&mut app, 200);
        assert!(live::sim(&app).tick() >= tick + 8);
        // Nothing left in the state for `Update` to see.
        let fighter = live::sim(&app).fighter(0).unwrap();
        let spirit = fighter.training_spirit.unwrap();
        assert_eq!(
            (fighter.hp, fighter.poise_damage, fighter.hitstop_ticks),
            (fighter.max_hp, 0, 0)
        );
        assert_eq!(
            (spirit.hp, spirit.poise_damage, fighter.spirit_hitstop_ticks),
            (spirit.max_hp, 0, 0)
        );
        assert_eq!(guards_and_enters(&app), (1, 1));
        assert_eq!(intensity(&app), 1.);
        live::frame(&mut app, 17);
        let mut late = vec![0.; 2_160];
        late.extend(synth_feedback(Feedback::CombatEnter));
        let played = sounding(&mut app);
        assert!(played.contains(&synth(Cue::Guard)));
        assert!(played.contains(&late));
        live::assert_replay_from(&app, start);
    }

    #[test]
    fn sanctuary_dummy_guards_never_enter_combat() {
        let mut app = live::client();
        install_fake_mixer(&mut app);
        app.world_mut().run_system_once(prepare).unwrap();
        record(&mut app);
        live::frame(&mut app, 17);
        for _ in 0..600 {
            let at = live::sim(&app).actor(0).unwrap().0;
            let world = app.world_mut();
            let dummy = world
                .query::<(&Name, &Transform)>()
                .iter(world)
                .find(|(name, _)| name.as_str() == "Practice dummy")
                .map(|(_, t)| t.translation)
                .expect("dummy");
            let dx = dummy.x * 1_000. - at[0] as f32;
            let dz = dummy.z * 1_000. - at[2] as f32;
            let dist = dx.hypot(dz);
            if dist < 1_500. {
                break;
            }
            let scale = f32::from(MM_PER_TICK as i16) / dist;
            step(
                &mut app,
                RegionIntent::Move([(dx * scale) as i16, 0, (dz * scale) as i16]),
            );
        }
        let stagger = app
            .world()
            .resource::<Bank>()
            .combat_enter_after_guard
            .voice
            .clone();
        let mut staggered = 0;
        for key in [KeyCode::KeyH, KeyCode::KeyJ, KeyCode::KeyN] {
            live::press(&mut app, key);
            for _ in 0..60 {
                live::frame(&mut app, 17);
                let world = app.world_mut();
                staggered += world
                    .query::<&AudioPlayer<Voice>>()
                    .iter(world)
                    .filter(|p| p.0 == stagger)
                    .count();
            }
        }
        let (guards, enters) = guards_and_enters(&app);
        assert!(guards >= 1);
        assert_eq!((enters, staggered), (0, 0));
        assert!(app.world().resource::<EncounterAudio>().in_sanctuary);
        assert_eq!(intensity(&app), 0.);
    }

    fn rms(samples: &[f32]) -> f32 {
        let energy: f32 = samples.iter().map(|&x| x * x).sum();
        (energy / samples.len() as f32).sqrt()
    }

    // Mean sign changes per second, a plain measure of brightness.
    fn crossings_hz(samples: &[f32]) -> f32 {
        let flips = samples.windows(2).filter(|w| w[0] * w[1] < 0.).count();
        flips as f32 * SFX_RATE_F32 / samples.len() as f32
    }

    #[test]
    fn sfx_rate_is_48khz_decoupled_from_16khz_viseme_and_preserves_cutoffs() {
        use bevy::audio::Source;
        assert_eq!(SFX_RATE_HZ, 48_000);
        assert_eq!(crate::viseme::RATE_HZ, 16_000);

        // Matched-Z 1-pole cutoff invariance: feeding the same continuous-time
        // cutoff `fc` at 16 kHz and 48 kHz yields the same continuous-time pole
        // `-fs * ln(1 - alpha) / (2 * pi) == fc`.
        for cutoff_hz in [
            NOCTURNE_AIR_CUTOFF_HZ,
            LOW_NOISE_CUTOFF_HZ,
            RAIN_MUFFLE_CUTOFF_HZ,
            GRASS_LP_CUTOFF_HZ,
            MID_NOISE_CUTOFF_HZ,
        ] {
            let a16 = one_pole_alpha(cutoff_hz, 16_000);
            let a48 = one_pole_alpha(cutoff_hz, 48_000);
            assert!(a48 < a16, "48 kHz alpha must shrink relative to 16 kHz");
            let recovered_16 = -16_000.0 * (1.0 - a16).ln() / TAU;
            let recovered_48 = -48_000.0 * (1.0 - a48).ln() / TAU;
            assert!(
                (recovered_16 - cutoff_hz).abs() < 1e-3,
                "16 kHz cutoff mismatch: got {recovered_16} vs {cutoff_hz}"
            );
            assert!(
                (recovered_48 - cutoff_hz).abs() < 1e-3,
                "48 kHz cutoff mismatch: got {recovered_48} vs {cutoff_hz}"
            );
            assert!(
                (recovered_48 - recovered_16).abs() < 1e-3,
                "16 kHz vs 48 kHz cutoff drift: {recovered_16} vs {recovered_48}"
            );
        }

        // Verify Voice wrapper carries 48 kHz rate for SFX clips without altering 16 kHz viseme.
        let clip = Voice::pcm(synth(Forge), SFX_RATE_HZ);
        assert_eq!(clip.decoder().sample_rate().get(), 48_000);
    }

    #[test]
    fn pcm_is_repeatable_finite_and_has_headroom() {
        for cue in ALL {
            let samples = synth(cue);
            assert_eq!(samples, synth(cue));
            assert!(samples.iter().all(|x| x.is_finite() && x.abs() < 0.7));
            assert!(samples.iter().any(|x| x.abs() > 0.012));
            if matches!(cue, Wind | Rain) {
                assert!((samples[0] - samples.last().unwrap()).abs() < 0.12);
            } else {
                assert_eq!(samples[0], 0.);
                assert_eq!(samples.last(), Some(&0.));
            }
            let voice = Voice::pcm(samples.clone(), SFX_RATE_HZ);
            assert!(voice.decoder().eq(samples));
        }
        for samples in [synth_rain_muffled(), synth_nocturne()] {
            assert!(samples.iter().all(|x| x.is_finite() && x.abs() < 0.7));
            assert!(samples.iter().any(|x| x.abs() > 0.012));
            assert!((samples[0] - samples.last().unwrap()).abs() < 0.12);
        }
    }

    #[test]
    fn surface_footsteps_are_bounded_non_silent_and_spectrally_distinct() {
        let clips = Surface::ALL.map(synth_step);
        for (surface, pcm) in Surface::ALL.into_iter().zip(&clips) {
            assert_eq!(pcm, &synth_step(surface));
            let peak = pcm.iter().fold(0_f32, |peak, x| peak.max(x.abs()));
            let level = rms(pcm);
            assert!(
                pcm.iter()
                    .all(|x| x.is_finite() && (-1.0..=1.0).contains(x))
            );
            assert!(peak < 0.7, "{surface:?} headroom peak {peak}");
            assert!(
                peak > 0.04 && level > 0.01,
                "{surface:?} too quiet: peak={peak} rms={level}"
            );
            assert_eq!((pcm[0], pcm[pcm.len() - 1]), (0., 0.), "{surface:?} click");
        }
        let [dry, wet, grass, timber] = clips.each_ref().map(|pcm| crossings_hz(pcm));
        let [dry_rms, wet_rms, grass_rms, timber_rms] = clips.each_ref().map(|pcm| rms(pcm));
        let [dry_peak, wet_peak, grass_peak, timber_peak] = clips
            .each_ref()
            .map(|pcm| pcm.iter().fold(0_f32, |p, x| p.max(x.abs())));
        // Hollow timber has the lowest zero-crossing rate; cobble surfaces are bright.
        assert!(
            timber < grass && grass < dry && dry < wet,
            "expected timber < grass < dry < wet ZCR, got timber={timber:.1} grass={grass:.1} dry={dry:.1} wet={wet:.1}"
        );
        assert!(dry > 2. * timber && wet > 2. * timber);
        // Meadow grass is softer than stone and hollow timber.
        assert!(
            grass_rms < dry_rms && grass_rms < timber_rms && grass_rms < wet_rms,
            "expected grass softest RMS, got dry={dry_rms:.4} wet={wet_rms:.4} grass={grass_rms:.4} timber={timber_rms:.4}"
        );
        // Wet cobble carries a substantially longer splash tail after 60 ms than dry cobble.
        let tail_start = SFX_RATE_USIZE * 60 / 1000;
        assert!(clips[1].len() > clips[0].len());
        let dry_tail = rms(&clips[0][tail_start..]);
        let wet_tail = rms(&clips[1][tail_start..]);
        assert!(
            wet_tail > 2.5 * dry_tail,
            "expected wet splash tail > 2.5x dry tail: wet={wet_tail:.4} dry={dry_tail:.4}"
        );
        println!(
            "surfaces: DryCobble(peak={dry_peak:.3}, rms={dry_rms:.4}, zcr={dry:.1}Hz, tail={dry_tail:.4}) \
             WetCobble(peak={wet_peak:.3}, rms={wet_rms:.4}, zcr={wet:.1}Hz, tail={wet_tail:.4}) \
             MeadowGrass(peak={grass_peak:.3}, rms={grass_rms:.4}, zcr={grass:.1}Hz) \
             TimberPorch(peak={timber_peak:.3}, rms={timber_rms:.4}, zcr={timber:.1}Hz)"
        );
    }

    #[test]
    fn step_micro_variation_is_deterministic_bounded_and_non_robotic() {
        let mut previous = None;
        let mut min_speed = f32::INFINITY;
        let mut max_speed = f32::NEG_INFINITY;
        let mut min_gain = f32::INFINITY;
        let mut max_gain = f32::NEG_INFINITY;
        for step in 0..64 {
            let (speed, gain) = step_variation(step);
            assert_eq!((speed, gain), step_variation(step));
            assert!(speed.is_finite() && (0.90..=1.10).contains(&speed));
            assert!(gain.is_finite() && (0.85..=1.).contains(&gain));
            assert_ne!(previous, Some((speed, gain)));
            previous = Some((speed, gain));
            min_speed = min_speed.min(speed);
            max_speed = max_speed.max(speed);
            min_gain = min_gain.min(gain);
            max_gain = max_gain.max(gain);
        }
        assert!(max_speed - min_speed > 0.08);
        assert!(max_gain - min_gain > 0.14);
    }

    /// Milliseconds from 10% to 90% of the largest 10 ms moving RMS.
    fn attack_ms(pcm: &[f32]) -> f64 {
        const WINDOW: usize = SFX_RATE_USIZE / 100;
        let mut energy = 0_f64;
        let envelope: Vec<f64> = (0..pcm.len())
            .map(|i| {
                energy += f64::from(pcm[i]).powi(2);
                if i >= WINDOW {
                    energy -= f64::from(pcm[i - WINDOW]).powi(2);
                }
                (energy.max(0.) / WINDOW as f64).sqrt()
            })
            .collect();
        let top = envelope.iter().copied().fold(0., f64::max);
        let first = |share: f64| envelope.iter().position(|&x| x >= share * top).unwrap();
        (first(0.9) - first(0.1)) as f64 * 1000. / f64::from(SFX_RATE_HZ)
    }

    /// DFT magnitude-weighted mean frequency of the whole clip.
    fn centroid_hz(pcm: &[f32]) -> f64 {
        let n = pcm.len().next_power_of_two();
        let mut bins = vec![(0_f64, 0_f64); n];
        for (i, &x) in pcm.iter().enumerate() {
            bins[i.reverse_bits() >> (usize::BITS - n.trailing_zeros())].0 = f64::from(x);
        }
        // Iterative radix-2 transform.
        let mut size = 2;
        while size <= n {
            for k in 0..size / 2 {
                let (sin, cos) = (-std::f64::consts::TAU * k as f64 / size as f64).sin_cos();
                for start in (k..n).step_by(size) {
                    let (a, b) = (bins[start], bins[start + size / 2]);
                    let turned = (b.0 * cos - b.1 * sin, b.0 * sin + b.1 * cos);
                    bins[start] = (a.0 + turned.0, a.1 + turned.1);
                    bins[start + size / 2] = (a.0 - turned.0, a.1 - turned.1);
                }
            }
            size *= 2;
        }
        let (mut weighted, mut total) = (0., 0.);
        for (k, (re, im)) in bins.iter().take(n / 2 + 1).enumerate() {
            let magnitude = re.hypot(*im);
            weighted += k as f64 * f64::from(SFX_RATE_HZ) / n as f64 * magnitude;
            total += magnitude;
        }
        weighted / total
    }

    #[test]
    fn work_cues_separate_by_attack_and_brightness_at_matched_loudness() {
        let clips = [Gather, Forge, Order].map(synth);
        for (cue, pcm) in [Gather, Forge, Order].into_iter().zip(&clips) {
            assert_eq!(pcm, &synth(cue), "{cue:?}");
            assert_eq!(pcm.len(), SFX_RATE_USIZE * WORK_MS / 1000);
            assert_eq!((pcm[0], pcm[pcm.len() - 1]), (0., 0.), "{cue:?}");
            assert!(pcm.iter().all(|x| x.is_finite() && x.abs() < 0.7));
        }
        let levels = clips.each_ref().map(|pcm| rms(pcm));
        let peaks = clips
            .each_ref()
            .map(|pcm| pcm.iter().fold(0_f32, |p, x| p.max(x.abs())));
        let attacks = clips.each_ref().map(|pcm| attack_ms(pcm));
        let centroids = clips.each_ref().map(|pcm| centroid_hz(pcm));
        for (i, name) in ["Gather", "Forge", "Order"].into_iter().enumerate() {
            println!(
                "{name}: attack {:.3} ms, centroid {:.1} Hz, rms {:.6}, peak {:.6}",
                attacks[i], centroids[i], levels[i], peaks[i]
            );
        }
        // Within 0.5 dB of each other.
        let quietest = levels.into_iter().fold(f32::INFINITY, f32::min);
        let loudest = levels.into_iter().fold(0., f32::max);
        assert!(loudest / quietest < 1.059, "{levels:?}");
        assert!(
            levels.iter().all(|x| (0.040..0.044).contains(x)),
            "{levels:?}"
        );
        // Each step is at least a threefold attack and 2.5-fold brightness gap.
        let [gather, forge, order] = attacks;
        assert!(forge < 12. && (25.0..80.).contains(&order) && gather > 120.);
        assert!(order > 3. * forge && gather > 3. * order, "{attacks:?}");
        let [gather, forge, order] = centroids;
        assert!(
            gather > 2.5 * order && forge > 2.5 * gather,
            "{centroids:?}"
        );
    }

    #[test]
    fn action_cues_are_bounded_click_free_and_distinct() {
        const EDGE: usize = SFX_RATE_USIZE / 1000;
        let clips = [Dodge, LightStrike, HeavyStrike, Guard, TeaSip].map(synth);
        for pcm in &clips {
            let peak = pcm.iter().fold(0_f32, |peak, x| peak.max(x.abs()));
            assert!(pcm.iter().all(|x| x.is_finite()));
            assert!((0.05..=0.95).contains(&peak), "peak {peak}");
            // Silent at both ends, and quiet for the first and last millisecond.
            assert_eq!((pcm[0], pcm[pcm.len() - 1]), (0., 0.));
            let (start, end) = (&pcm[..EDGE], &pcm[pcm.len() - EDGE..]);
            assert!(start.iter().all(|x| x.abs() < 0.4 * peak));
            assert!(end.iter().all(|x| x.abs() < 0.02 * peak));
            assert!(pcm.len() < SFX_RATE_USIZE / 2);
        }
        let [dodge, light, heavy, guard, tea] = clips.each_ref().map(|pcm| crossings_hz(pcm));
        assert!(light > 2. * heavy && guard > 2. * heavy && tea > guard);
        assert!(light > dodge && dodge > heavy);
        assert!(clips[1].len() < clips[2].len());
    }

    /// Amplitude of the `hz` component of `samples` under a Hann window.
    fn partial(samples: &[f32], hz: f32) -> f32 {
        let n = samples.len() as f32;
        let (re, im) = samples
            .iter()
            .enumerate()
            .fold((0., 0.), |(re, im), (i, x)| {
                let hann = 0.5 - 0.5 * (TAU * i as f32 / n).cos();
                let (sin, cos) = (TAU * hz * i as f32 / SFX_RATE_F32).sin_cos();
                (re + x * hann * cos, im + x * hann * sin)
            });
        4. * f32::hypot(re, im) / n
    }

    fn window_ms(pcm: &[f32], from: usize, to: usize) -> &[f32] {
        &pcm[SFX_RATE_USIZE * from / 1000..SFX_RATE_USIZE * to / 1000]
    }

    #[test]
    fn a_guard_chokes_its_bright_partials_and_keeps_the_low_ring() {
        let pcm = synth(Guard);
        assert_eq!(pcm, synth(Guard));
        assert!(pcm.iter().all(|x| x.is_finite() && x.abs() < 0.7));
        assert_eq!((pcm[0], pcm[pcm.len() - 1]), (0., 0.));
        let ratio = |from, to| {
            let window = window_ms(&pcm, from, to);
            partial(window, 4231.) / partial(window, 1760.)
        };
        // Undamped, the two partials stand at 0.09 and 0.15 and part at 10 a second.
        let free = |ms: f32| 0.6 * (-10. * ms / 1000.).exp();
        let early = ratio(10, 45);
        assert!(
            early > 0.7 * free(27.5) && early < 1.3 * free(27.5),
            "{early}"
        );
        let late = ratio(150, 210);
        assert!(late < 0.35 * free(180.), "{late}");
        // The low ring still follows its own decay of 9 a second.
        let ring = partial(window_ms(&pcm, 150, 210), 1760.);
        let expected = 0.15 * (-9_f32 * 0.18).exp();
        assert!((ring / expected - 1.).abs() < 0.1, "{ring} {expected}");
        let levels: Vec<f32> = window_ms(&pcm, 50, 450)
            .chunks(SFX_RATE_USIZE / 20)
            .map(rms)
            .collect();
        assert!(levels.windows(2).all(|w| w[1] < w[0]), "{levels:?}");
    }

    #[test]
    fn a_landing_scuffs_first_and_settles_its_weight_after() {
        let pcm = synth(Land);
        assert_eq!(pcm, synth(Land));
        assert!(pcm.iter().all(|x| x.is_finite() && x.abs() < 0.7));
        assert_eq!((pcm[0], pcm[pcm.len() - 1]), (0., 0.));
        // First differences weigh the noise far above the low body tones.
        let grit = |from, to| {
            let steps: Vec<f32> = window_ms(&pcm, from, to)
                .windows(2)
                .map(|w| w[1] - w[0])
                .collect();
            rms(&steps)
        };
        let (contact, settling) = (grit(0, 30), grit(80, 120));
        assert!(contact > 4. * settling, "{contact} {settling}");
        // The settled body is louder than the thump's own decay would leave it.
        let free: Vec<f32> = (0..pcm.len())
            .map(|i| {
                let t = i as f32 / SFX_RATE_F32;
                0.23 * (TAU * (112. - 164. * t) * t).sin() * (-19. * t).exp()
            })
            .collect();
        let weight = rms(window_ms(&pcm, 80, 120)) / rms(window_ms(&free, 80, 120));
        assert!(weight > 1.4, "{weight}");
        let levels = [(0, 55), (55, 110), (110, 165), (165, 220)]
            .map(|(from, to)| rms(window_ms(&pcm, from, to)));
        println!("land: grit {contact} {settling}, weight {weight}, levels {levels:?}");
        assert!(levels.windows(2).all(|w| w[1] < w[0]), "{levels:?}");
    }

    #[test]
    fn porcelain_rings_out_in_continuous_exponential_decay() {
        let pcm = synth(TeaSip);
        assert_eq!(pcm.len(), 15_360);
        assert!(pcm.iter().all(|x| x.is_finite()));
        assert_eq!((pcm[0], pcm[pcm.len() - 1]), (0., 0.));
        // The second touch lands at 85 ms. From 90 ms every 10 ms is quieter.
        let levels: Vec<f32> = pcm[SFX_RATE_USIZE * 9 / 100..]
            .chunks(SFX_RATE_USIZE / 100)
            .map(rms)
            .collect();
        assert!(levels.windows(2).all(|w| w[1] < w[0]), "{levels:?}");
        // The release has neither a jump nor a corner.
        let gains: Vec<f32> = (0..pcm.len())
            .map(|i| ring_out_envelope(i as f32 / SFX_RATE_F32, pcm.len() - i - 1))
            .skip(SFX_RATE_USIZE / 100)
            .collect();
        for w in gains.windows(3) {
            assert!((w[1] - w[0]).abs() < 0.005, "{w:?}");
            assert!((w[2] - 2. * w[1] + w[0]).abs() < 3e-5, "{w:?}");
        }
    }

    const SKIES: [Weather; 4] = [
        Weather::Clear,
        Weather::Breeze,
        Weather::Rain,
        Weather::Storm,
    ];
    const TIMES: [TimeOfDay; 5] = [
        TimeOfDay::Dawn,
        TimeOfDay::Morning,
        TimeOfDay::Midday,
        TimeOfDay::Dusk,
        TimeOfDay::Night,
    ];
    const FRAME: Duration = Duration::from_millis(16);

    fn settled(weather: Weather) -> Fade {
        Fade {
            beds: target_gains(weather, TimeOfDay::Midday, 0.),
            level: 1.,
            basin: 0.,
        }
    }

    #[test]
    fn weather_crossfades_are_bounded_smooth_and_survive_a_stall() {
        for from in SKIES {
            for to in SKIES {
                for elapsed in [Duration::ZERO, FRAME, Duration::from_secs(9), Duration::MAX] {
                    let mut fade = settled(from);
                    let start = target_gains(from, TimeOfDay::Midday, 0.);
                    let end = target_gains(to, TimeOfDay::Midday, 0.);
                    let low = start.element_sum().min(end.element_sum()) - 1e-4;
                    let high = start.element_sum().max(end.element_sum()) + 1e-4;
                    for _ in 0..200 {
                        let old = fade.gains();
                        fade.advance(to, TimeOfDay::Midday, 0., false, elapsed);
                        let new = fade.gains();
                        assert!(new.is_finite() && new.cmpge(Vec4::ZERO).all());
                        assert!(new.cmple(Vec4::ONE).all());
                        assert!((low..=high).contains(&new.element_sum()));
                        assert!(new.distance(old) <= 0.0351);
                    }
                    let goal = if elapsed.is_zero() { start } else { end };
                    assert_eq!(fade.gains(), goal);
                }
            }
        }
        // Weather that turns again halfway continues from the current gains.
        let mut fade = settled(Weather::Clear);
        for i in 0..400 {
            let old = fade.gains();
            fade.advance(SKIES[i / 20 % 4], TimeOfDay::Midday, 0., false, FRAME);
            assert!(fade.gains().distance(old) < 0.012);
        }
    }

    #[test]
    fn roof_muffled_rain_is_low_passed_and_ducks_smoothly_under_shelter() {
        let open_rain = synth(Rain);
        let muffled_rain = synth_rain_muffled();
        let nocturne = synth_nocturne();
        let open_zcr = crossings_hz(&open_rain);
        let muffled_zcr = crossings_hz(&muffled_rain);
        let nocturne_zcr = crossings_hz(&nocturne);
        println!(
            "beds: Rain(rms={:.4}, zcr={open_zcr:.1}Hz) RainMuffled(rms={:.4}, zcr={muffled_zcr:.1}Hz) Nocturne(rms={:.4}, zcr={nocturne_zcr:.1}Hz)",
            rms(&open_rain),
            rms(&muffled_rain),
            rms(&nocturne),
        );
        assert!(
            muffled_zcr < 0.45 * open_zcr,
            "expected muffled rain ZCR < 45% of open rain: muffled={muffled_zcr:.1} open={open_zcr:.1}"
        );

        // Verify all target_gains combinations stay in [0, 1] and sum <= 1, even on bad inputs.
        for weather in SKIES {
            for time in TIMES {
                for shelter in [-1., 0., 0.4, EAVE_SHELTER, 1., 2., f32::NAN, f32::INFINITY] {
                    let g = target_gains(weather, time, shelter);
                    assert!(g.is_finite() && g.cmpge(Vec4::ZERO).all() && g.cmple(Vec4::ONE).all());
                    assert!(
                        g.element_sum() <= 1. + 1e-5,
                        "{weather:?} {time:?} {shelter}: {g}"
                    );
                }
            }
        }

        // Shelter shifts rain from open to muffled and ducks overall rain level.
        let open = target_gains(Weather::Rain, TimeOfDay::Midday, 0.);
        let eave = target_gains(Weather::Rain, TimeOfDay::Midday, EAVE_SHELTER);
        let indoor = target_gains(Weather::Rain, TimeOfDay::Midday, 1.);
        assert!(open.y > eave.y && eave.y > indoor.y && indoor.y == 0.);
        assert!(open.z == 0. && eave.z > 0. && indoor.z > eave.z);
        assert!(indoor.y + indoor.z < eave.y + eave.z && eave.y + eave.z < open.y + open.z);

        // Dusk and Night fade in the nocturnal wind-chime bed; daytime stays at 0.
        let day = target_gains(Weather::Clear, TimeOfDay::Midday, 0.);
        let dusk = target_gains(Weather::Clear, TimeOfDay::Dusk, 0.);
        let night = target_gains(Weather::Clear, TimeOfDay::Night, 0.);
        assert_eq!(day.w, 0.);
        assert!(dusk.w > 0. && night.w > dusk.w);

        // Smooth crossfade when stepping under eaves during a night storm.
        let mut fade = Fade {
            beds: target_gains(Weather::Storm, TimeOfDay::Night, 0.),
            level: 1.,
            basin: 0.,
        };
        for _ in 0..200 {
            let old = fade.gains();
            fade.advance(Weather::Storm, TimeOfDay::Night, EAVE_SHELTER, false, FRAME);
            assert!(fade.gains().distance(old) < 0.012);
        }
        assert_eq!(
            fade.gains(),
            target_gains(Weather::Storm, TimeOfDay::Night, EAVE_SHELTER)
        );
    }

    fn test_house() -> Building {
        let bundle = elnath_worldgen::generate(elnath_core::RegionId {
            seed: 42,
            x: 0,
            z: 0,
        })
        .expect("seed 42 region");
        let mut house = bundle.region.settlement.buildings[0].clone();
        house.base = elnath_core::PositionMm([10_000, 0, 10_000]);
        house.size_mm = [4_000, 5_000, 4_000];
        house
    }

    #[test]
    fn surface_and_shelter_detection_matches_settlement_geometry() {
        let houses = [test_house()];
        let mut paving = Paving::default();
        paving.slab(Vec3::new(10., 0.012, 16.), Vec2::new(6., 4.));

        // Front porch steps (+Z face): timber porch & sheltered under hood.
        let porch = Vec3::new(10., 0.1, 12.5);
        assert_eq!(
            detect_surface(porch, &houses, Some(&paving), false),
            Surface::TimberPorch
        );
        assert_eq!(
            detect_surface(porch, &houses, Some(&paving), true),
            Surface::TimberPorch
        );
        assert!(shelter_factor(porch, &houses) >= EAVE_SHELTER - 1e-4);

        // Inside building footprint: timber floor & full indoor shelter.
        let indoor = Vec3::new(10., 0.2, 10.);
        assert_eq!(
            detect_surface(indoor, &houses, Some(&paving), true),
            Surface::TimberPorch
        );
        assert_eq!(shelter_factor(indoor, &houses), 1.);

        // Under side eave: sheltered.
        let eave = Vec3::new(12.4, 0.2, 10.);
        assert!(shelter_factor(eave, &houses) >= EAVE_SHELTER - 1e-4);

        // On top of the roof: exposed to open sky.
        let roof = Vec3::new(10., 5.0, 10.);
        assert_eq!(shelter_factor(roof, &houses), 0.);

        // Open paved cobble: DryCobble vs WetCobble, unsheltered.
        let road = Vec3::new(10., 0.02, 16.);
        assert_eq!(
            detect_surface(road, &houses, Some(&paving), false),
            Surface::DryCobble
        );
        assert_eq!(
            detect_surface(road, &houses, Some(&paving), true),
            Surface::WetCobble
        );
        assert_eq!(shelter_factor(road, &houses), 0.);

        // Open meadow outside paving & houses: MeadowGrass, unsheltered.
        let meadow = Vec3::new(25., 0., 25.);
        assert_eq!(
            detect_surface(meadow, &houses, Some(&paving), false),
            Surface::MeadowGrass
        );
        assert_eq!(
            detect_surface(meadow, &houses, Some(&paving), true),
            Surface::MeadowGrass
        );
        assert_eq!(shelter_factor(meadow, &houses), 0.);

        // Non-finite coordinates are sanitized without panic.
        assert_eq!(shelter_factor(Vec3::NAN, &houses), 0.);
        assert_eq!(
            detect_surface(Vec3::NAN, &houses, Some(&paving), false),
            Surface::DryCobble
        );
    }

    #[test]
    fn hot_path_audio_evaluation_never_allocates() {
        use std::hint::black_box;
        let mut paving = Paving::default();
        paving.slab(Vec3::new(10., 0.012, 16.), Vec2::new(6., 4.));
        let houses = [test_house()];
        let mut fade = settled(Weather::Rain);
        let allocations = crate::heap::allocs(|| {
            for i in 0..256_u32 {
                let at = Vec3::new(10. + (i % 7) as f32 * 0.5, 0.1, 12. + (i % 5) as f32);
                let shelter = shelter_factor(black_box(at), &houses);
                let surface = detect_surface(black_box(at), &houses, Some(&paving), i % 2 == 0);
                let var = step_variation(i);
                fade.advance(
                    SKIES[(i as usize) % 4],
                    TIMES[(i as usize) % 5],
                    shelter,
                    false,
                    FRAME,
                );
                black_box((surface, var, fade.gains()));
            }
        });
        assert_eq!(
            allocations, 0,
            "hot audio path allocated {allocations} times"
        );
    }

    #[test]
    fn mute_fades_to_exact_silence_and_back() {
        let mut fade = settled(Weather::Storm);
        for muted in [true, false] {
            for _ in 0..20 {
                let old = fade.gains();
                fade.advance(Weather::Storm, TimeOfDay::Midday, 0., muted, FRAME);
                assert!(fade.gains().distance(old) < 0.08);
            }
            assert_eq!(fade.silent(muted), muted);
            let goal = if muted {
                Vec4::ZERO
            } else {
                target_gains(Weather::Storm, TimeOfDay::Midday, 0.)
            };
            assert_eq!(fade.gains(), goal);
        }
        // Weather keeps moving while muted, so unmuting resumes the current sky.
        for _ in 0..200 {
            fade.advance(Weather::Clear, TimeOfDay::Night, 0., true, FRAME);
        }
        assert!(fade.silent(true) && fade.gains() == Vec4::ZERO);
        assert_eq!(
            fade.beds,
            target_gains(Weather::Clear, TimeOfDay::Night, 0.)
        );
    }

    #[test]
    fn capture_plays_nothing_and_ignores_the_mute_key() {
        let mut app = App::new();
        app.add_plugins((
            MinimalPlugins,
            AssetPlugin::default(),
            bevy::audio::AudioPlugin::default(),
        ))
        .init_resource::<ButtonInput<KeyCode>>()
        .insert_resource(Sky(elnath_sim::WorldClock::at(42, 0)));
        controls(&mut app);
        register(&mut app, true);
        for cue in ALL {
            app.world_mut().write_message(cue);
            live::press(&mut app, KeyCode::F3);
            app.world_mut()
                .resource_mut::<ButtonInput<KeyCode>>()
                .press(KeyCode::KeyM);
            app.update();
            app.world_mut()
                .resource_mut::<ButtonInput<KeyCode>>()
                .reset_all();
        }
        let world = app.world_mut();
        assert!(world.contains_resource::<Assets<crate::mp3::Mp3Clip>>());
        assert!(world.resource::<Mix>().muted);
        assert_eq!(world.resource::<Mix>().gain(AudioBus::Movement), 1.0);
        assert_eq!(world.query::<&AudioPlayer<Voice>>().iter(world).count(), 0);
        assert_eq!(world.query::<&Bed>().iter(world).count(), 0);
        assert!(!world.contains_resource::<Bank>());
    }

    #[test]
    #[ignore = "requires a local audio output, runs at zero volume"]
    fn mixer_routes_and_mutes_live_sinks() {
        use bevy::{audio::AudioPlugin, time::TimeUpdateStrategy};
        let mut app = App::new();
        app.add_plugins((
            MinimalPlugins,
            AssetPlugin::default(),
            AudioPlugin {
                global_volume: GlobalVolume::new(Volume::Linear(0.)),
                ..default()
            },
        ))
        .init_resource::<ButtonInput<KeyCode>>()
        .insert_resource(TimeUpdateStrategy::ManualDuration(
            std::time::Duration::ZERO,
        ))
        .insert_resource(Sky(elnath_sim::WorldClock::at(42, 0)));
        register(&mut app, false);
        controls(&mut app);
        app.finish();
        app.cleanup();
        app.update();
        for cue in [Order, Dodge, LightStrike, HeavyStrike, Guard, TeaSip] {
            app.world_mut().write_message(cue);
        }
        app.update();
        let world = app.world_mut();
        assert_eq!(
            world.query::<&AudioSink>().iter(world).count(),
            // The beds, the score and six cues.
            BedKind::ALL.len() + 1 + 6
        );
        world
            .resource_mut::<ButtonInput<KeyCode>>()
            .press(KeyCode::KeyM);
        world.write_message(Forge);
        app.update();
        let world = app.world_mut();
        let mut sinks = world.query::<&AudioSink>();
        // Forge was dropped. Short cues may already have finished.
        let held = BedKind::ALL.len() + 1;
        assert!((held..=held + 6).contains(&sinks.iter(world).count()));
        assert!(sinks.iter(world).all(|sink| sink.is_muted()));
    }

    #[test]
    fn missing_output_drops_cues_and_bounds_pending_players() {
        let mut app = App::new();
        app.init_resource::<Assets<Voice>>()
            .init_resource::<Time>()
            .init_resource::<Mix>()
            .insert_resource(Sky(elnath_sim::WorldClock::at(42, 0)))
            .add_message::<Cue>()
            .add_message::<Feedback>()
            .add_message::<encounter::Blow>()
            .add_systems(Startup, prepare)
            .add_systems(
                PostUpdate,
                (blend::<AudioSink>, playback::<AudioSink>).chain(),
            );
        for cue in ALL {
            app.world_mut().write_message(cue);
            app.update();
        }
        let world = app.world_mut();
        assert_eq!(
            world.query::<&AudioPlayer<Voice>>().iter(world).count(),
            BedKind::ALL.len()
        );
        assert_eq!(
            world.query::<&Bed>().iter(world).count(),
            BedKind::ALL.len()
        );
    }

    /// Stands in for Bevy's sink where there is no output device. Like that
    /// sink, it remembers its volume while muted.
    #[derive(Component)]
    struct FakeSink {
        volume: Volume,
        muted: bool,
        finished: bool,
    }

    impl FakeSink {
        fn heard(&self) -> f32 {
            if self.muted {
                0.
            } else {
                self.volume.to_linear()
            }
        }
    }

    impl AudioSinkPlayback for FakeSink {
        fn volume(&self) -> Volume {
            self.volume
        }
        fn set_volume(&mut self, volume: Volume) {
            self.volume = volume;
        }
        fn speed(&self) -> f32 {
            1.
        }
        fn set_speed(&self, _: f32) {}
        fn play(&self) {}
        fn position(&self) -> Duration {
            Duration::ZERO
        }
        fn try_seek(&self, _: Duration) -> Result<(), bevy::audio::SeekError> {
            Ok(())
        }
        fn pause(&self) {}
        fn is_paused(&self) -> bool {
            false
        }
        fn stop(&self) {}
        fn empty(&self) -> bool {
            self.finished
        }
        fn is_muted(&self) -> bool {
            self.muted
        }
        fn mute(&mut self) {
            self.muted = true;
        }
        fn unmute(&mut self) {
            self.muted = false;
        }
    }

    /// The live score and mixer on fake sinks, which every player gets a frame
    /// after it spawns.
    fn install_fake_mixer(app: &mut App) {
        app.init_resource::<Assets<Voice>>()
            .init_resource::<Assets<MusicBusSource>>();
        score(app);
        mixer::<FakeSink>(app);
        app.add_systems(
            First,
            |mut commands: Commands,
             queued: Query<(Entity, &PlaybackSettings), Added<PlaybackSettings>>| {
                for (entity, settings) in &queued {
                    commands.entity(entity).insert(FakeSink {
                        volume: settings.volume,
                        muted: false,
                        finished: false,
                    });
                }
            },
        );
    }

    fn fake_mixer() -> App {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .init_resource::<ButtonInput<KeyCode>>()
            .insert_resource(Sky(elnath_sim::WorldClock::at(42, 0)));
        controls(&mut app);
        install_fake_mixer(&mut app);
        live::frame(&mut app, 0);
        app
    }

    fn heard<F: bevy::ecs::query::QueryFilter>(app: &mut App) -> Vec<f32> {
        let world = app.world_mut();
        world
            .query_filtered::<&FakeSink, F>()
            .iter(world)
            .map(FakeSink::heard)
            .collect()
    }

    fn tap_mute(app: &mut App) {
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .reset_all();
        live::press(app, KeyCode::KeyM);
    }

    type OneShot = (Without<Music>, Without<Bed>);

    #[test]
    fn each_bus_can_solo_its_cues_and_feedback_without_changing_priorities() {
        use AudioBus::*;
        let mut app = fake_mixer();
        live::frame(&mut app, 16);
        let cases: [(AudioBus, &[Cue], &[Feedback]); 4] = [
            (Environmental, &[Wind, Rain], &[]),
            (Movement, &[Step, Jump, Land, Dodge], &[]),
            (
                Crafting,
                &[Gather, Forge, Order, TeaSip],
                &[CraftStart, CraftWork, CraftFinish, CraftFailure],
            ),
            (
                Warning,
                &[LightStrike, HeavyStrike, Guard],
                &[
                    CombatEnter,
                    CombatExit,
                    AlertRustle,
                    WarningGrowl,
                    ChargeSnap,
                    AlarmCall,
                ],
            ),
        ];
        for (bus, cues, feedback) in cases {
            let world = app.world_mut();
            for (row, ..) in cases {
                world.resource_mut::<Mix>().bus_mut(row).muted = row != bus;
            }
            for cue in ALL {
                world.write_message(cue);
            }
            for cue in FEEDBACK {
                world.write_message(cue);
            }
            live::frame(&mut app, 16);
            let governor = &app.world().resource::<Voices>().governor;
            assert_eq!(
                governor.active_count(),
                BedKind::ALL.len() + 1 + cues.len() + feedback.len()
            );
            for &cue in cues {
                assert!(
                    governor
                        .active_slots()
                        .any(|s| s.tag == cue as u32 && s.priority == priority(cue))
                );
            }
            for &cue in feedback {
                let tag = ALL.len() as u32 + cue as u32;
                let slot = governor.active_slots().find(|s| s.tag == tag).unwrap();
                if matches!(cue, AlertRustle | AlarmCall) {
                    assert_eq!(slot.priority, VoicePriority::Ambience);
                }
            }
            // Mute before the next update attaches sinks to these players.
            app.world_mut().resource_mut::<Mix>().bus_mut(bus).muted = true;
            live::frame(&mut app, 16);
            assert!(heard::<OneShot>(&mut app).is_empty());
            assert_eq!(
                app.world().resource::<Voices>().governor.active_count(),
                BedKind::ALL.len() + 1
            );
        }
    }

    #[test]
    fn split_controls_preserve_row_memory_and_master_override() {
        use AudioBus::*;
        use KeyCode::{Delete, F2, F3, F4, F5, Insert, KeyM};
        let mut app = fake_mixer();
        for _ in 0..50 {
            live::frame(&mut app, 50);
        }
        let beds = heard::<With<Bed>>(&mut app);
        assert!(beds.iter().any(|v| *v > 0.0));
        let edit = |app: &mut App, keys: &[KeyCode]| {
            app.world_mut()
                .resource_mut::<ButtonInput<KeyCode>>()
                .reset_all();
            for &key in keys {
                live::press(app, key);
            }
            live::frame(app, 16);
        };
        let rows = [
            (F2, Environmental),
            (F3, Movement),
            (F4, Crafting),
            (F5, Warning),
        ];
        for (key, bus) in rows {
            edit(&mut app, &[Delete, key]);
            for (_, other) in rows {
                assert_eq!(
                    app.world().resource::<Mix>().gain(other),
                    if bus == other { 0.95 } else { 1.0 }
                );
            }
            if bus == Environmental {
                assert_eq!(
                    heard::<With<Bed>>(&mut app),
                    beds.iter().map(|x| x * 0.95).collect::<Vec<_>>()
                );
            }
            edit(&mut app, &[key]);
            assert_eq!(app.world().resource::<Mix>().gain(bus), 0.0);
            assert_eq!(heard::<With<Music>>(&mut app), [1.0]);
            if bus == Environmental {
                assert_eq!(heard::<With<Bed>>(&mut app), [0.0; BedKind::ALL.len()]);
            }
            edit(&mut app, &[key]);
            assert_eq!(app.world().resource::<Mix>().gain(bus), 0.95);
            edit(&mut app, &[Insert, key]);
            assert_eq!(app.world().resource::<Mix>().gain(bus), 1.0);
        }
        edit(&mut app, &[Delete, F3, F4]);
        edit(&mut app, &[F4]);
        edit(&mut app, &[KeyM]);
        for _ in 0..20 {
            for cue in ALL {
                app.world_mut().write_message(cue);
            }
            for cue in FEEDBACK {
                app.world_mut().write_message(cue);
            }
            live::frame(&mut app, 16);
        }
        assert_eq!(heard::<()>(&mut app), [0.0; 1 + BedKind::ALL.len()]);
        edit(&mut app, &[KeyM]);
        edit(&mut app, &[Insert, Delete, F4]);
        assert!(heard::<OneShot>(&mut app).is_empty());
        let mix = app.world().resource::<Mix>();
        assert_eq!(mix.gain(Movement), 0.95);
        assert_eq!(mix.gain(Crafting), 1.0);
    }

    #[test]
    fn warning_gain_recovers_the_capped_level() {
        let mut m = Mix::default();
        m.bus_mut(AudioBus::Environmental).level = 37;
        for (level, g) in [
            (0u8, 0.0f32),
            (1, 0.01),
            (99, 0.99),
            (100, 1.0),
            (101, 1.0),
            (255, 1.0),
        ] {
            m.bus_mut(AudioBus::Warning).level = level;
            for (muted, want_warn) in [(false, g), (true, 0.0), (false, g)] {
                m.bus_mut(AudioBus::Warning).muted = muted;
                assert!((m.gain(AudioBus::Warning) - want_warn).abs() <= 1e-6);
                assert!((m.gain(AudioBus::Environmental) - 0.37).abs() <= 1e-6);
            }
            assert_eq!(m.bus_mut(AudioBus::Warning).level, level);
        }
    }

    #[test]
    fn split_gains_reach_pending_and_running_effects_without_compounding() {
        use AudioBus::*;
        let mut app = fake_mixer();
        live::frame(&mut app, 16);
        for (bus, level) in [
            (Environmental, 10),
            (Movement, 20),
            (Crafting, 30),
            (Warning, 40),
        ] {
            app.world_mut().resource_mut::<Mix>().bus_mut(bus).level = level;
        }
        for cue in [Rain, Step, Dodge, Order] {
            app.world_mut().write_message(cue);
        }
        app.world_mut().write_message(CraftFinish);
        app.world_mut().write_message(AlarmCall);
        live::frame(&mut app, 16);
        let world = app.world();
        let voices = world.resource::<Voices>();
        let mut targets = Vec::new();
        for slot in voices.governor.active_slots() {
            let gain = match slot.tag {
                MUSIC_TAG | BED_TAG => continue,
                t if t == Rain as u32 => 0.1,
                t if t == Step as u32 => 0.2 * step_variation(0).1,
                t if t == Dodge as u32 => 0.2,
                t if t == Order as u32 || t == ALL.len() as u32 + CraftFinish as u32 => 0.3,
                t if t == ALL.len() as u32 + AlarmCall as u32 => 0.4,
                _ => panic!("unexpected cue"),
            };
            let entity = voices
                .players
                .iter()
                .flatten()
                .find(|p| p.id == slot.id)
                .unwrap()
                .entity;
            let settings = world.get::<PlaybackSettings>(entity).unwrap();
            assert_eq!(settings.volume.to_linear(), gain);
            if slot.tag == Step as u32 {
                assert_eq!(settings.speed, step_variation(0).0);
            }
            targets.push((entity, slot.tag, gain));
        }
        assert_eq!(targets.len(), 6);
        for level in [20, 10, 10, 20] {
            app.world_mut()
                .resource_mut::<Mix>()
                .bus_mut(Movement)
                .level = level;
            live::frame(&mut app, 16);
            for &(entity, tag, gain) in &targets {
                let movement = tag == Step as u32 || tag == Dodge as u32;
                let expected = if movement && level == 10 {
                    gain * 0.5
                } else {
                    gain
                };
                assert_eq!(
                    app.world().get::<FakeSink>(entity).unwrap().heard(),
                    expected
                );
            }
        }
        // A zero level retires only this row. Returning to it never resumes old clips.
        for level in [0, 30] {
            app.world_mut()
                .resource_mut::<Mix>()
                .bus_mut(Crafting)
                .level = level;
            live::frame(&mut app, 16);
            assert_eq!(heard::<OneShot>(&mut app).len(), 4);
            assert_eq!(
                app.world().resource::<Voices>().governor.active_count(),
                BedKind::ALL.len() + 1 + 4
            );
        }
    }

    #[test]
    fn muted_flood_cannot_steal_or_age_slots_and_unmuted_edits_keep_the_budget() {
        use AudioBus::*;
        let mut app = fake_mixer();
        live::frame(&mut app, 16);
        let mix = &mut *app.world_mut().resource_mut::<Mix>();
        mix.bus_mut(Crafting).level = 5;
        mix.bus_mut(Movement).muted = true;
        mix.bus_mut(Warning).muted = true;
        for _ in 0..11 {
            app.world_mut().write_message(Order);
        }
        live::frame(&mut app, 16);
        let slots = |app: &App| {
            app.world()
                .resource::<Voices>()
                .governor
                .active_slots()
                .collect::<Vec<_>>()
        };
        let before = slots(&app);
        assert_eq!(before.len(), 16);
        for _ in 0..100 {
            app.world_mut().write_message(Step);
            app.world_mut().write_message(Dodge);
            app.world_mut().write_message(Guard);
            app.world_mut().write_message(WarningGrowl);
        }
        live::frame(&mut app, 16);
        assert_eq!(slots(&app), before);
        for level in [100, 25, 100] {
            app.world_mut()
                .resource_mut::<Mix>()
                .bus_mut(Crafting)
                .level = level;
            live::frame(&mut app, 16);
            let clips = effects(&mut app);
            assert_eq!(clips.len(), MAX_ACTIVE_VOICES - BedKind::ALL.len() - 1);
            let peak = mixed_peak(&clips);
            assert!(peak <= EFFECTS_BUDGET + 1e-6);
            assert!((peak - EFFECTS_BUDGET * f32::from(level) / 100.0).abs() < 1e-5);
        }
        app.world_mut().resource_mut::<Mix>().bus_mut(Warning).muted = false;
        app.world_mut().write_message(Guard);
        live::frame(&mut app, 16);
        assert_eq!(slots(&app).len(), 16);
        assert!(slots(&app).iter().any(|s| s.tag == Guard as u32));
        let mix = &mut *app.world_mut().resource_mut::<Mix>();
        mix.bus_mut(Crafting).muted = true;
        mix.bus_mut(Movement).muted = false;
        app.world_mut().write_message(Step);
        live::frame(&mut app, 16);
        assert_eq!(slots(&app).len(), BedKind::ALL.len() + 1 + 2);
        let world = app.world();
        let step = world
            .resource::<Voices>()
            .players
            .iter()
            .flatten()
            .find(|p| p.effect.as_ref().is_some_and(|e| e.bus == Movement))
            .unwrap();
        let settings = world.get::<PlaybackSettings>(step.entity).unwrap();
        assert_eq!(
            (settings.speed, settings.volume.to_linear()),
            step_variation(100)
        );
    }

    #[test]
    fn craft_and_wildlife_cues_follow_resolved_steps_and_individual_edges() {
        for (step, expected) in [
            (CraftStep::Start, Some(CraftStart)),
            (CraftStep::Work, Some(CraftWork)),
            (CraftStep::Refine, Some(CraftWork)),
            (CraftStep::Temper, Some(CraftWork)),
            (CraftStep::Finish, Some(CraftFinish)),
            (CraftStep::Cancel, None),
        ] {
            assert_eq!(Feedback::craft(step, true), expected);
            assert_eq!(Feedback::craft(step, false), Some(CraftFailure));
        }
        let mut previous = Some(AcousticCue::Silent);
        for (now, expected) in [
            (AcousticCue::AlertRustle, Some(AlertRustle)),
            (AcousticCue::WarningGrowl, Some(WarningGrowl)),
            (AcousticCue::ChargeSnap, Some(ChargeSnap)),
            (AcousticCue::AlarmCall, Some(AlarmCall)),
            (AcousticCue::Silent, None),
        ] {
            assert_eq!(Feedback::wildlife(None, now), None);
            assert_eq!(Feedback::wildlife(previous, now), expected);
            assert_eq!(Feedback::wildlife(Some(now), now), None);
            previous = Some(now);
        }
        for (index, cue) in FEEDBACK.into_iter().enumerate() {
            assert_eq!(cue as usize, index);
            let pcm = synth_feedback(cue);
            assert_eq!(pcm, synth_feedback(cue));
            assert!(pcm.iter().all(|v| v.is_finite() && v.abs() < 0.7));
            assert!(pcm.iter().any(|v| v.abs() > 0.012));
            assert_eq!((pcm[0], pcm[pcm.len() - 1]), (0., 0.));
        }
    }

    #[test]
    fn storm_combat_and_sanctuary_crossfade_back_to_dusk() {
        use crate::music_bus::{HEADROOM_LINEAR, MAX_GAIN_STEP_PER_SAMPLE, StemKind};
        let mut app = fake_mixer();
        app.insert_resource(EncounterAudio::default());
        let mut bus = {
            let world = app.world();
            world
                .resource::<Assets<MusicBusSource>>()
                .get(&world.resource::<Score>().0)
                .unwrap()
                .decoder()
        };
        let controls = bus.controls();
        let render = |bus: &mut MusicBusSource, frames| {
            let mut gains = StemKind::ALL.map(|s| bus.current_stem_gain(s));
            for _ in 0..frames {
                let frame = bus.mix_frame().unwrap();
                assert!(
                    frame
                        .iter()
                        .all(|v| v.is_finite() && v.abs() <= HEADROOM_LINEAR)
                );
                let next = StemKind::ALL.map(|s| bus.current_stem_gain(s));
                for (a, b) in gains.into_iter().zip(next) {
                    assert!((a - b).abs() <= MAX_GAIN_STEP_PER_SAMPLE);
                }
                gains = next;
            }
            gains
        };
        app.world_mut().resource_mut::<Sky>().0.time = TimeOfDay::Dusk;
        app.world_mut().resource_mut::<Sky>().0.weather = Weather::Clear;
        live::frame(&mut app, 16);
        let dusk = controls.all_targets();
        assert_eq!(dusk[3], 0.);
        render(&mut bus, 4096);
        app.world_mut().resource_mut::<Sky>().0.weather = Weather::Storm;
        live::frame(&mut app, 16);
        let storm = controls.all_targets();
        assert!(storm[3] > dusk[3]);
        app.world_mut()
            .resource_mut::<EncounterAudio>()
            .combat_intensity = 2.;
        live::frame(&mut app, 16);
        assert!(controls.all_targets()[3] > storm[3]);
        assert!(render(&mut bus, 12000)[3] > 0.);
        live::frame(&mut app, 16);
        assert_eq!(heard::<OneShot>(&mut app).len(), 1);
        app.world_mut()
            .resource_mut::<EncounterAudio>()
            .in_sanctuary = true;
        live::frame(&mut app, 16);
        assert_eq!(controls.all_targets(), storm);
        app.world_mut().resource_mut::<Sky>().0.weather = Weather::Clear;
        live::frame(&mut app, 16);
        assert_eq!(controls.all_targets(), dusk);
        assert_eq!(render(&mut bus, 2 * controls.ramp_samples()), dusk);
        assert_eq!(heard::<OneShot>(&mut app).len(), 2);
        for invalid in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -1.] {
            app.insert_resource(EncounterAudio {
                combat_intensity: invalid,
                in_sanctuary: false,
            });
            live::frame(&mut app, 16);
            assert_eq!(controls.all_targets(), dusk);
        }
        app.world_mut().remove_resource::<EncounterAudio>();
        live::frame(&mut app, 16);
        assert_eq!(heard::<OneShot>(&mut app).len(), 2);
    }

    #[test]
    fn completed_and_lost_sinks_free_slots_before_admission_and_muted_edges_stay_discarded() {
        let mut app = fake_mixer();
        app.insert_resource(EncounterAudio::default());
        live::frame(&mut app, 16);
        let held = BedKind::ALL.len() + 1;
        for _ in held..MAX_ACTIVE_VOICES {
            app.world_mut().write_message(ChargeSnap);
        }
        live::frame(&mut app, 16);
        live::frame(&mut app, 16);
        let world = app.world_mut();
        assert_eq!(world.resource::<Voices>().governor.active_count(), 16);
        let effects: Vec<_> = world
            .query_filtered::<Entity, (With<FakeSink>, Without<Music>, Without<Bed>)>()
            .iter(world)
            .collect();
        world.get_mut::<FakeSink>(effects[0]).unwrap().finished = true;
        world.entity_mut(effects[1]).remove::<FakeSink>();
        // Lower priority than a charge, so neither could steal its slot.
        world.write_message(CraftStart);
        world.write_message(CraftWork);
        live::frame(&mut app, 16);
        let world = app.world_mut();
        assert_eq!(world.resource::<Voices>().governor.active_count(), 16);
        for entity in &effects[..2] {
            assert!(world.get_entity(*entity).is_err());
        }
        for cue in [CraftStart, CraftWork] {
            let clip = world.resource::<Bank>().feedback[cue as usize]
                .voice
                .clone();
            assert_eq!(
                world
                    .query::<&AudioPlayer<Voice>>()
                    .iter(world)
                    .filter(|p| p.0 == clip)
                    .count(),
                1
            );
        }
        tap_mute(&mut app);
        app.world_mut()
            .resource_mut::<EncounterAudio>()
            .combat_intensity = 1.;
        for cue in [CraftFinish, CraftFailure, WarningGrowl, AlarmCall] {
            app.world_mut().write_message(cue);
        }
        live::frame(&mut app, 16);
        assert_eq!(
            app.world().resource::<Voices>().governor.active_count(),
            held
        );
        tap_mute(&mut app);
        live::frame(&mut app, 16);
        live::frame(&mut app, 16);
        assert!(heard::<OneShot>(&mut app).is_empty());
        assert_eq!(
            app.world().resource::<Voices>().governor.active_count(),
            held
        );
    }

    #[test]
    fn forge_low_ring_is_damped_after_80_ms() {
        let pcm = synth(Forge);
        for (from, to) in [(100, 160), (170, 230), (240, 300)] {
            let t = (from + to) as f32 / 2000.;
            let ring = partial(window_ms(&pcm, from, to), 784.);
            let free = FORGE_GAIN * 0.05 * (-5. * t).exp();
            let expected = free * (-10. * (t - FORGE_KNEE_S)).exp();
            println!("Forge 784 Hz at {t:.3} s: {ring:.5}, expected {expected:.5}");
            assert!((ring / expected - 1.).abs() < 0.2, "{ring} {expected}");
        }
    }

    #[test]
    fn craft_finish_keeps_its_ring() {
        let pcm = synth_feedback(CraftFinish);
        let len = SFX_RATE_USIZE * 480 / 1000;
        assert_eq!(pcm.len(), len);
        for (i, &now) in pcm.iter().enumerate() {
            let t = i as f32 / SFX_RATE_F32;
            let tone = |hz: f32| (TAU * hz * t).sin();
            let ring = (0.15 * tone(880.) + 0.08 * tone(2310.)) * (-9. * t).exp();
            assert_eq!(now, ring * one_shot_envelope(t, len - i - 1), "sample {i}");
        }
    }

    #[test]
    fn two_forge_strikes_close_together_are_both_admitted() {
        for gap_ms in [120, 180, 240] {
            let mut app = fake_mixer();
            live::frame(&mut app, 16);
            app.world_mut().write_message(Forge);
            live::frame(&mut app, 16);
            app.world_mut().write_message(Forge);
            live::frame(&mut app, gap_ms);
            let governor = &app.world().resource::<Voices>().governor;
            let mut started: Vec<_> = governor
                .active_slots()
                .filter(|slot| slot.tag == Forge as u32)
                .map(|slot| slot.started_sample)
                .collect();
            started.sort_unstable();
            assert_eq!(started.len(), 2, "{gap_ms} ms");
            assert_eq!(
                started[1] - started[0],
                gap_ms * u64::from(SFX_RATE_HZ) / 1000
            );
            // Sinks open a frame after admission. The limiter lowers neither.
            live::frame(&mut app, 16);
            assert_eq!(heard::<OneShot>(&mut app), [1., 1.], "{gap_ms} ms");
        }
    }

    /// The effects sounding now, as the gain and PCM of each.
    fn effects(app: &mut App) -> Vec<(f32, Vec<f32>)> {
        let world = app.world_mut();
        let clips: Vec<_> = world
            .query_filtered::<(&FakeSink, &AudioPlayer<Voice>), OneShot>()
            .iter(world)
            .map(|(sink, player)| (sink.heard(), player.0.clone()))
            .collect();
        let voices = world.resource::<Assets<Voice>>();
        clips
            .into_iter()
            .map(|(gain, clip)| (gain, voices.get(&clip).unwrap().clone().collect()))
            .collect()
    }

    #[test]
    fn a_connected_strike_plays_one_sound_and_keeps_its_cue_for_the_camera() {
        use elnath_net::Who;
        use elnath_sim::{ActionKind, StrikeWeight};
        // The player holds slot 1, and slot 0 stands a metre to the east.
        let strike = |app: &mut App, slot| {
            let mut snapshot = app.world_mut().resource_mut::<Snapshot>();
            let action = snapshot.actions.entry(Who::Actor(slot)).or_default();
            action.kind = ActionKind::Active(StrikeWeight::Light);
            action.seq += 1;
        };
        let mut app = fake_mixer();
        let mut snapshot = live::network_snapshot();
        for slot in [0, 1] {
            snapshot.actions.insert(Who::Actor(slot), default());
        }
        app.insert_resource(snapshot);
        record(&mut app);
        live::frame(&mut app, 16);
        // The server's experience award and the action arrive together.
        strike(&mut app, 1);
        app.world_mut().write_message(LightStrike);
        for _ in 0..3 {
            live::frame(&mut app, 16);
        }
        assert_eq!(sounding(&mut app), [synth(LightStrike)]);
        assert_eq!(app.world().resource::<Heard>().cues, [LightStrike]);

        // The award alone, a frame later, adds nothing.
        app.world_mut().write_message(LightStrike);
        live::frame(&mut app, 16);
        live::frame(&mut app, 16);
        assert_eq!(effects(&mut app).len(), 1);

        // Another player to one side is quieter, and in stereo. No cue is
        // written, so nothing shakes or sparks around this player.
        let side = Transform::default().looking_to(Vec3::NEG_Z, Vec3::Y);
        let chase = crate::Chase {
            yaw: 0.,
            distance: 4.,
        };
        app.world_mut().spawn((chase, side));
        let mut snapshot = app.world_mut().resource_mut::<Snapshot>();
        let [x, y, z] = snapshot.me.0;
        let east = elnath_core::PositionMm([x + 8_000, y, z]);
        snapshot.poses.insert(Who::Actor(0), east);
        strike(&mut app, 0);
        live::frame(&mut app, 16);
        live::frame(&mut app, 16);
        let mono = synth(LightStrike);
        let (gain, pcm) = effects(&mut app)
            .into_iter()
            .find(|(_, pcm)| pcm.len() == 2 * mono.len())
            .unwrap();
        assert!((0.05..0.9).contains(&gain), "{gain}");
        for (frame, sample) in pcm.as_chunks::<2>().0.iter().zip(mono) {
            assert_eq!(frame[1], sample);
            assert!(frame[0].abs() <= 0.5 * sample.abs());
        }
        assert!(mixed_peak(&effects(&mut app)) <= EFFECTS_BUDGET + 1e-6);
        assert_eq!(app.world().resource::<Heard>().cues.len(), 2);

        // Muted, a blow is dropped and not kept for later.
        tap_mute(&mut app);
        strike(&mut app, 1);
        live::frame(&mut app, 16);
        tap_mute(&mut app);
        live::frame(&mut app, 16);
        live::frame(&mut app, 16);
        assert!(effects(&mut app).is_empty());
    }

    #[test]
    fn solo_play_hears_its_cues_and_writes_no_blows() {
        let mut app = live::client_from(missed_atlas());
        install_fake_mixer(&mut app);
        app.world_mut().run_system_once(prepare).unwrap();
        record(&mut app);
        live::frame(&mut app, 17);
        step(&mut app, RegionIntent::Dodge([1_000, 0]));
        for _ in 0..4 {
            live::frame(&mut app, 17);
        }
        let heard = &app.world().resource::<Heard>().cues;
        assert_eq!(heard.iter().filter(|cue| **cue == Dodge).count(), 1);
        let whoosh = synth(Dodge);
        let played = sounding(&mut app);
        assert_eq!(played.iter().filter(|pcm| **pcm == whoosh).count(), 1);
        let blows = app.world().resource::<Messages<encounter::Blow>>();
        assert!(blows.is_empty());
    }

    /// Peak of the summed PCM when every clip starts on the same sample.
    fn mixed_peak(effects: &[(f32, Vec<f32>)]) -> f32 {
        let longest = effects.iter().map(|(_, pcm)| pcm.len()).max().unwrap_or(0);
        (0..longest)
            .map(|i| {
                let at = |(gain, pcm): &(f32, Vec<f32>)| gain * pcm.get(i).copied().unwrap_or(0.);
                effects.iter().map(at).sum::<f32>().abs()
            })
            .fold(0., f32::max)
    }

    /// The PCM of each effect sounding now, shortest first.
    fn sounding(app: &mut App) -> Vec<Vec<f32>> {
        let mut clips: Vec<_> = effects(app).into_iter().map(|(_, pcm)| pcm).collect();
        clips.sort_by_key(Vec::len);
        clips
    }

    #[test]
    fn combat_enter_alone_plays_the_unmodified_clip() {
        let mut app = fake_mixer();
        live::frame(&mut app, 16);
        app.world_mut().write_message(CombatEnter);
        live::frame(&mut app, 16);
        live::frame(&mut app, 16);
        assert_eq!(sounding(&mut app), [synth_feedback(CombatEnter)]);
    }

    #[test]
    fn a_guard_in_the_same_update_holds_combat_enter_back_45_ms() {
        let lead = SFX_RATE_USIZE * 45 / 1000;
        assert_eq!(lead, 2160);
        let mut app = fake_mixer();
        app.insert_resource(EncounterAudio::default());
        live::frame(&mut app, 16);
        // The real combat edge, in the same update as a blocked strike.
        app.world_mut()
            .resource_mut::<EncounterAudio>()
            .combat_intensity = 1.;
        app.world_mut().write_message(Guard);
        live::frame(&mut app, 16);
        live::frame(&mut app, 16);
        let clips = effects(&mut app);
        assert!(mixed_peak(&clips) <= EFFECTS_BUDGET + 1e-6);
        let summed: f32 = clips
            .iter()
            .map(|(gain, pcm)| gain * mixed_peak(&[(1., pcm.clone())]))
            .sum();
        assert!(summed <= EFFECTS_BUDGET + 1e-6, "{summed}");
        let [first, second] = <[_; 2]>::try_from(sounding(&mut app)).unwrap();
        let (guard, enter) = if first == synth(Guard) {
            (first, second)
        } else {
            (second, first)
        };
        // `Guard` is untouched, so its attack starts at sample 0.
        assert_eq!(guard, synth(Guard));
        assert!(guard[1..48].iter().any(|&x| x != 0.));
        assert!(enter[..lead].iter().all(|&x| x == 0.));
        assert_eq!(enter[lead..], synth_feedback(CombatEnter));

        // The guard of an earlier update does not delay a later entry.
        let mut app = fake_mixer();
        live::frame(&mut app, 16);
        app.world_mut().write_message(Guard);
        live::frame(&mut app, 16);
        app.world_mut().write_message(CombatEnter);
        live::frame(&mut app, 16);
        live::frame(&mut app, 16);
        assert!(sounding(&mut app).contains(&synth_feedback(CombatEnter)));

        // Nor does one dropped while muted.
        let mut app = fake_mixer();
        live::frame(&mut app, 16);
        tap_mute(&mut app);
        app.world_mut().write_message(Guard);
        live::frame(&mut app, 16);
        tap_mute(&mut app);
        app.world_mut().write_message(CombatEnter);
        live::frame(&mut app, 16);
        live::frame(&mut app, 16);
        assert_eq!(sounding(&mut app), [synth_feedback(CombatEnter)]);
    }

    #[test]
    fn a_staggered_flood_takes_the_same_voices_as_the_plain_clip() {
        let flood = |staggered: bool| {
            let mut app = fake_mixer();
            live::frame(&mut app, 16);
            if !staggered {
                let mut bank = app.world_mut().resource_mut::<Bank>();
                bank.combat_enter_after_guard = bank.feedback[CombatEnter as usize].clone();
            }
            for _ in 0..3 {
                for _ in 0..MAX_ACTIVE_VOICES {
                    app.world_mut().write_message(CombatEnter);
                    app.world_mut().write_message(Guard);
                    app.world_mut().write_message(Step);
                }
                live::frame(&mut app, 16);
            }
            let voices = app.world().resource::<Voices>();
            voices.governor.active_slots().collect::<Vec<_>>()
        };
        assert_eq!(flood(true), flood(false));
    }

    #[test]
    fn muting_or_resetting_leaves_no_staggered_tail() {
        // Muted on the frame the sinks open, and a frame later, with the master
        // key or the warning row. Both frames are inside the leading silence.
        for frames_before_mute in [0, 1] {
            for row in [false, true] {
                let mut app = fake_mixer();
                live::frame(&mut app, 16);
                app.world_mut().write_message(Guard);
                app.world_mut().write_message(CombatEnter);
                live::frame(&mut app, 16);
                for _ in 0..frames_before_mute {
                    live::frame(&mut app, 16);
                }
                let set = |app: &mut App, muted| {
                    if row {
                        app.world_mut()
                            .resource_mut::<Mix>()
                            .bus_mut(AudioBus::Warning)
                            .muted = muted;
                    } else {
                        tap_mute(app);
                    }
                    live::frame(app, 16);
                };
                let held = BedKind::ALL.len() + 1;
                let active = |app: &App| app.world().resource::<Voices>().governor.active_count();
                assert_eq!(active(&app), held + 2);
                set(&mut app, true);
                assert!(heard::<OneShot>(&mut app).is_empty());
                assert_eq!(active(&app), held);
                set(&mut app, false);
                live::frame(&mut app, 16);
                assert!(heard::<OneShot>(&mut app).is_empty());
                assert_eq!(active(&app), held);
            }
        }
    }

    #[test]
    fn concurrent_effects_never_sum_past_full_scale() {
        let slots = MAX_ACTIVE_VOICES - BedKind::ALL.len() - 1;
        let mut app = fake_mixer();
        live::frame(&mut app, 16);
        // One effect alone keeps its authored level.
        app.world_mut().write_message(CombatEnter);
        live::frame(&mut app, 16);
        live::frame(&mut app, 16);
        assert_eq!(heard::<OneShot>(&mut app), [1.]);

        // Identical clips add up in phase, the loudest mix they can make.
        for _ in 1..slots {
            app.world_mut().write_message(CombatEnter);
        }
        live::frame(&mut app, 16);
        live::frame(&mut app, 16);
        let first = effects(&mut app);
        assert_eq!(first.len(), slots);
        let raw: Vec<_> = first.iter().map(|(_, pcm)| (1., pcm.clone())).collect();
        assert!(mixed_peak(&raw) > 1.5, "raw {}", mixed_peak(&raw));
        let peak = mixed_peak(&first);
        assert!((0.9..=1.).contains(&peak), "limited {peak}");

        // Later strikes, steps and cues take slots and share the same budget.
        for _ in 0..4 {
            app.world_mut().write_message(HeavyStrike);
            app.world_mut().write_message(Guard);
            app.world_mut().write_message(Step);
            app.world_mut().write_message(ChargeSnap);
            live::frame(&mut app, 16);
            let now = effects(&mut app);
            assert!(now.iter().all(|(gain, _)| *gain > 0.));
            live::frame(&mut app, 16);
            let now = effects(&mut app);
            assert_eq!(now.len(), slots);
            assert!(mixed_peak(&now) <= 1., "limited {}", mixed_peak(&now));
            // The bound also holds for clips that peak on different samples.
            let sum: f32 = now
                .iter()
                .map(|(gain, pcm)| gain * mixed_peak(&[(1., pcm.clone())]))
                .sum();
            assert!(sum <= 1., "summed peaks {sum}");
        }

        // A finished voice never lets the others swell.
        let before = heard::<OneShot>(&mut app);
        let world = app.world_mut();
        let ended = world
            .query_filtered::<Entity, (With<FakeSink>, OneShot)>()
            .iter(world)
            .last()
            .unwrap();
        world.get_mut::<FakeSink>(ended).unwrap().finished = true;
        live::frame(&mut app, 16);
        assert_eq!(heard::<OneShot>(&mut app), before[..slots - 1]);
    }

    #[test]
    fn mute_silences_music_and_effects() {
        let mut app = fake_mixer();
        for _ in 0..40 {
            live::frame(&mut app, 16);
        }
        assert_eq!(heard::<With<Music>>(&mut app), [1.]);
        assert!(heard::<With<Bed>>(&mut app).iter().any(|gain| *gain > 0.));
        for cue in [Guard, Step, Order] {
            app.world_mut().write_message(cue);
        }
        live::frame(&mut app, 16);
        live::frame(&mut app, 16);
        let effects = heard::<OneShot>(&mut app);
        assert!(effects.len() == 3 && effects.iter().all(|gain| *gain > 0.));

        // Effects stop on the frame of the key. The score fades without a jump.
        tap_mute(&mut app);
        app.world_mut().write_message(Forge);
        live::frame(&mut app, 16);
        assert!(app.world().resource::<Mix>().muted);
        assert!(heard::<OneShot>(&mut app).is_empty());
        let mut last = heard::<With<Music>>(&mut app)[0];
        assert!((0.9..1.).contains(&last));
        for _ in 0..20 {
            live::frame(&mut app, 16);
            let now = heard::<With<Music>>(&mut app)[0];
            assert!(now <= last && last - now < 0.081);
            last = now;
        }
        assert_eq!(heard::<()>(&mut app), [0.; 1 + BedKind::ALL.len()]);
        let world = app.world_mut();
        assert!(
            world
                .query::<&FakeSink>()
                .iter(world)
                .all(|sink| sink.muted)
        );

        // The director keeps time while muted, so the score resumes in place.
        let before = app.world().resource::<MaDirector>().elapsed_samples();
        live::frame(&mut app, 1000);
        let after = app.world().resource::<MaDirector>().elapsed_samples();
        assert_eq!(after - before, u64::from(SFX_RATE_HZ));

        tap_mute(&mut app);
        for _ in 0..20 {
            live::frame(&mut app, 16);
        }
        assert!(!app.world().resource::<Mix>().muted);
        assert_eq!(heard::<With<Music>>(&mut app), [1.]);
        // Neither the interrupted effects nor the muted Forge can play late.
        assert!(heard::<OneShot>(&mut app).is_empty());
    }

    #[test]
    fn capture_mode_opens_no_music_sink() {
        let mut app = App::new();
        app.add_plugins((
            MinimalPlugins,
            AssetPlugin::default(),
            bevy::audio::AudioPlugin::default(),
        ))
        .init_resource::<ButtonInput<KeyCode>>()
        .insert_resource(Sky(elnath_sim::WorldClock::at(42, 0)));
        controls(&mut app);
        register(&mut app, true);
        app.finish();
        app.cleanup();
        for cue in ALL {
            app.world_mut().write_message(cue);
            tap_mute(&mut app);
            app.update();
        }
        let world = app.world_mut();
        assert!(!world.contains_resource::<Assets<MusicBusSource>>());
        assert!(!world.contains_resource::<Score>());
        assert!(!world.contains_resource::<MusicBusControls>());
        assert!(!world.contains_resource::<MaDirector>());
        assert!(!world.contains_resource::<Voices>());
        assert_eq!(world.query::<&Music>().iter(world).count(), 0);
        assert_eq!(world.query::<&PlaybackSettings>().iter(world).count(), 0);
        assert_eq!(world.query::<&AudioSink>().iter(world).count(), 0);
    }

    /// Checks the score against `clock`, which comes from the HUD's source.
    /// Returns the hour and weather if the phrase is sounding.
    fn follows(app: &App, clock: elnath_sim::WorldClock) -> Option<(TimeOfDay, Weather)> {
        use crate::music::{MaPhase, stem_targets_for_context};
        let director = app.world().resource::<MaDirector>();
        let targets = app.world().resource::<MusicBusControls>().all_targets();
        let (time, weather) = (clock.time, clock.weather);
        assert_eq!(director.scale(), ScaleMode::for_context(time, weather, 0.));
        assert_eq!(targets, director.current_stem_targets());
        if director.phase() == MaPhase::MaSilence {
            assert_eq!(targets, [0.; MAX_STEMS]);
        }
        (director.phase() == MaPhase::ActivePhrase).then(|| {
            let context = MusicContext {
                time,
                weather,
                combat_intensity: 0.,
            };
            assert_eq!(targets, stem_targets_for_context(context));
            (time, weather)
        })
    }

    #[test]
    fn music_context_follows_world_clock_and_weather() {
        use crate::{REGION, online::Snapshot};
        use elnath_sim::{Atlas, RegionIntent, TICKS_PER_SECOND};
        const OPENING: (TimeOfDay, Weather) = (TimeOfDay::Dawn, Weather::Breeze);
        const CLEARED: (TimeOfDay, Weather) = (TimeOfDay::Dawn, Weather::Clear);
        const MORNING: (TimeOfDay, Weather) = (TimeOfDay::Morning, Weather::Clear);

        // Solo: seed 42 clears after 30 s and reaches morning after 60 s.
        let mut solo = live::client();
        solo.init_resource::<Assets<MusicBusSource>>();
        score(&mut solo);
        let mut heard = Vec::new();
        for _ in 0..480 {
            live::frame(&mut solo, 250);
            let clock = live::sim(&solo).clock();
            if let Some(sky) = follows(&solo, clock)
                && heard.last() != Some(&sky)
            {
                heard.push(sky);
            }
            if heard.last() == Some(&MORNING) {
                break;
            }
        }
        assert_eq!(heard, [OPENING, CLEARED, MORNING]);

        // Online: join a zone shortly before each of those two changes.
        for (second, before, after) in [(30, OPENING, CLEARED), (60, CLEARED, MORNING)] {
            let mut atlas = Atlas::new(REGION.seed, 1, elnath_worldgen::generate).unwrap();
            for _ in 0..(second - 3) * TICKS_PER_SECOND {
                atlas.step(&[RegionIntent::Move([0; 3])]).unwrap();
            }
            let (mut app, mut server) = live::connect(atlas, "en-US");
            app.init_resource::<Assets<MusicBusSource>>();
            score(&mut app);
            assert!(!app.world().contains_resource::<crate::RegionJournal>());
            let mut heard = Vec::new();
            for _ in 0..600 {
                live::frame(&mut app, 17);
                server.update();
                let clock = app.world().resource::<Snapshot>().clock();
                let sky = follows(&app, clock).expect("the first phrase outlasts this test");
                if heard.last() != Some(&sky) {
                    heard.push(sky);
                }
                if heard.last() == Some(&after) {
                    break;
                }
            }
            assert_eq!(heard, [before, after]);
        }
    }

    #[test]
    fn music_leaves_replay_unchanged() {
        let mut app = live::client();
        let mut plain = live::client();
        let start = live::sim(&app).actor(0);
        install_fake_mixer(&mut app);
        // The client has already run its startup systems.
        app.world_mut().run_system_once(prepare).unwrap();
        let keys = [KeyCode::KeyW, KeyCode::Space, KeyCode::KeyF, KeyCode::KeyD];
        let mut targets = Vec::new();
        // 35 s crosses a weather change and the end of the first phrase.
        for step in 0..140 {
            let key = keys[step / 5 % 4];
            for session in [&mut app, &mut plain] {
                live::press(session, key);
            }
            if step % 20 == 0 {
                live::press(&mut app, KeyCode::KeyM);
            }
            for cue in ALL {
                app.world_mut().write_message(cue);
            }
            live::frame(&mut app, 250);
            live::frame(&mut plain, 250);
            // Lift only these keys, so one pressed by the score would show.
            for session in [&mut app, &mut plain] {
                let mut input = session.world_mut().resource_mut::<ButtonInput<KeyCode>>();
                input.release(key);
                input.release(KeyCode::KeyM);
                assert_eq!(input.get_pressed().count(), 0);
            }
            let now = app.world().resource::<MusicBusControls>().all_targets();
            if targets.last() != Some(&now) {
                targets.push(now);
            }
        }
        // The phrase sounded, then rested.
        assert_eq!(targets.len(), 2, "{targets:?}");
        assert!(targets[0][0] > 0. && targets[1] == [0.; MAX_STEMS]);
        assert!(!plain.world().contains_resource::<MaDirector>());
        assert_ne!(live::sim(&app).actor(0), start);
        assert_eq!(
            live::sim(&app).digest().unwrap(),
            live::sim(&plain).digest().unwrap()
        );
        live::assert_replay(&app);
    }

    #[test]
    fn a_flood_of_cues_keeps_music_beds_and_combat_within_the_voice_cap() {
        let mut app = fake_mixer();
        let held = BedKind::ALL.len() + 1;
        let playing = |app: &mut App| {
            let world = app.world_mut();
            let players = world.query::<&PlaybackSettings>().iter(world).count();
            let voices = world.resource::<Voices>();
            assert_eq!(voices.governor.active_count(), players);
            assert_eq!(voices.players.iter().flatten().count(), players);
            assert_eq!(
                world.query::<&Bed>().iter(world).count(),
                BedKind::ALL.len()
            );
            assert_eq!(world.query::<&Music>().iter(world).count(), 1);
            players
        };
        live::frame(&mut app, 16);
        assert_eq!(playing(&mut app), held);
        // More than the cap in one frame, then in frames of their own.
        for _ in 0..40 {
            app.world_mut().write_message(Step);
        }
        live::frame(&mut app, 16);
        assert_eq!(playing(&mut app), MAX_ACTIVE_VOICES);
        for _ in 0..40 {
            app.world_mut().write_message(Guard);
            live::frame(&mut app, 16);
            assert_eq!(playing(&mut app), MAX_ACTIVE_VOICES);
        }
        // Guards took every free slot, so a footstep is refused.
        let guard = app.world().resource::<Bank>().cues[Guard as usize]
            .voice
            .clone();
        app.world_mut().write_message(Step);
        live::frame(&mut app, 16);
        let world = app.world_mut();
        let guards: Vec<Entity> = world
            .query::<(Entity, &AudioPlayer<Voice>)>()
            .iter(world)
            .filter(|(_, player)| player.0 == guard)
            .map(|(entity, _)| entity)
            .collect();
        assert_eq!(guards.len(), MAX_ACTIVE_VOICES - held);
        // Bevy despawns finished players, and their slots come back.
        for entity in guards {
            world.despawn(entity);
        }
        live::frame(&mut app, 16);
        assert_eq!(playing(&mut app), held);
        app.world_mut().write_message(Step);
        live::frame(&mut app, 16);
        assert_eq!(playing(&mut app), held + 1);
    }

    #[test]
    fn stems_are_repeatable_seamless_and_leave_headroom() {
        let stems = [
            ("pad", &PAD, &PAD_NOTES[..]),
            ("pluck", &PLUCK, &PLUCK_NOTES[..]),
            ("melody", &FLUTE, &MELODY_NOTES[..]),
            ("percussion", &DRUM, &DRUM_NOTES[..]),
        ];
        for (name, timbre, notes) in stems {
            let pcm = synth_stem(timbre, notes);
            assert_eq!(pcm, synth_stem(timbre, notes));
            assert_eq!(pcm.len(), MUSIC_LOOP_FRAMES * 2);
            assert!(pcm.iter().all(|x| x.is_finite()));
            let peak = pcm.iter().fold(0_f32, |peak, x| peak.max(x.abs()));
            assert!((peak - timbre.peak).abs() < 1e-6, "{name} peak {peak}");
            let mean = pcm.iter().sum::<f32>() / pcm.len() as f32;
            assert!(mean.abs() < 1e-3, "{name} offset {mean}");
            // The wrap is no rougher than the roughest step inside the loop.
            let step = |a: usize, b: usize| (pcm[a] - pcm[b]).abs();
            let inside = (2..pcm.len()).map(|i| step(i, i - 2)).fold(0., f32::max);
            let seam = step(0, pcm.len() - 2).max(step(1, pcm.len() - 1));
            assert!(seam <= inside, "{name} seam {seam} inside {inside}");
            println!(
                "stem {name}: rms={:.4} peak={peak:.3} seam={seam:.5} roughest={inside:.5}",
                rms(&pcm)
            );
        }
        // Every stem at full gain stays under the bus limiter's knee.
        let mut bus = compose().unwrap();
        bus.controls().set_all_targets([1.; MAX_STEMS]);
        let mixed: Vec<f32> = bus.by_ref().take(MUSIC_LOOP_FRAMES * 4).collect();
        let peak = mixed.iter().fold(0_f32, |peak, x| peak.max(x.abs()));
        println!("mix: rms={:.4} peak={peak:.3}", rms(&mixed));
        assert!(peak > 0.1 && peak < crate::music_bus::HEADROOM_LINEAR);
    }

    #[test]
    fn frame_times_add_up_to_exact_samples() {
        let (mut carry, mut samples) = (0, 0);
        for _ in 0..60_000 {
            samples += whole_samples(Duration::from_nanos(16_666_667), &mut carry);
        }
        // 1000.00002 s at 48 kHz.
        assert_eq!(samples, 48_000_000);
        assert_eq!(whole_samples(Duration::ZERO, &mut carry), 0);
    }

    /// See `live::profile` for the command.
    #[test]
    #[ignore = "release timing profile"]
    fn profile_mixer() {
        use crate::live::profile::{FRAMES, Samples, single_threaded};
        let mut startup = Samples::new();
        for _ in 0..8 {
            startup.take(|| drop(fake_mixer()));
        }
        startup.print("sound: synthesize all clips at startup");
        for busy in [false, true] {
            let mut app = fake_mixer();
            single_threaded(&mut app);
            let mut samples = Samples::new();
            for n in 0..FRAMES + 60 {
                if busy && n % 8 == 0 {
                    app.world_mut().write_message(Dodge);
                }
                if n < 60 {
                    live::frame(&mut app, 16);
                } else {
                    samples.take(|| live::frame(&mut app, 16));
                }
            }
            samples.print(if busy {
                "sound: mixer frame, all voices busy"
            } else {
                "sound: mixer frame, idle"
            });
        }
    }

    #[derive(Resource, Default)]
    struct SinkWrites(usize);

    fn count_sink_writes(changed: Query<(), Changed<FakeSink>>, mut writes: ResMut<SinkWrites>) {
        writes.0 += changed.iter().count();
    }

    fn writes_over(app: &mut App, frames: usize) -> usize {
        app.world_mut().resource_mut::<SinkWrites>().0 = 0;
        for _ in 0..frames {
            live::frame(app, 16);
        }
        app.world().resource::<SinkWrites>().0
    }

    #[test]
    fn settled_volumes_are_not_written_again() {
        let mut app = fake_mixer();
        app.init_resource::<SinkWrites>()
            .add_systems(Last, count_sink_writes);
        app.world_mut().resource_mut::<Sky>().0.weather = Weather::Storm;
        assert!(writes_over(&mut app, 4) > 0, "a fade writes");
        writes_over(&mut app, 200);
        assert_eq!(writes_over(&mut app, 60), 0);
        tap_mute(&mut app);
        writes_over(&mut app, 40);
        assert_eq!(writes_over(&mut app, 60), 0, "muted and silent");
        assert!(
            app.world_mut()
                .query::<&FakeSink>()
                .iter(app.world())
                .all(|sink| sink.volume.to_linear() == 0.)
        );
    }

    #[test]
    fn basin_proximity_eases_from_rim_to_silence() {
        let pool = Vec3::new(3., 0., -4.);
        let at = |d: f32| basin_proximity(pool + Vec3::new(d, 5., 0.), pool);
        assert_eq!(at(0.), 1.);
        assert_eq!(at(BASIN_NEAR_M), 1.);
        assert_eq!(at(BASIN_FAR_M), 0.);
        assert_eq!(at(100.), 0.);
        assert_eq!(basin_proximity(Vec3::splat(f32::NAN), pool), 0.);
        let mut last = 1.;
        for i in 0..=200 {
            let next = at(i as f32 * 0.1);
            assert!(next <= last && last - next < 0.02, "{i}: {last} -> {next}");
            last = next;
        }
    }

    #[test]
    fn basin_rain_takes_a_share_of_open_rain_and_fades_with_distance() {
        let mut fade = settled(Weather::Rain);
        let open = fade.gains().y;
        assert_eq!(fade.split_rain(), Vec2::new(open, 0.));
        for _ in 0..100 {
            let old = fade.split_rain();
            fade.approach_basin(1., FRAME);
            assert!(fade.split_rain().distance(old) < 0.02);
            assert!((fade.split_rain().element_sum() - open).abs() < 1e-6);
        }
        assert_eq!(fade.basin, 1.);
        assert!((fade.split_rain().y - open * BASIN_SHARE).abs() < 1e-6);
        let stalled = fade.basin;
        fade.approach_basin(0., Duration::MAX);
        assert!(stalled - fade.basin <= BASIN_SLEW_PER_S * MAX_FADE_STEP.as_secs_f32() + 1e-6);
        assert_eq!(settled(Weather::Clear).split_rain(), Vec2::ZERO);
    }

    #[test]
    fn the_pool_bed_follows_the_player_and_settles_without_writes() {
        let mut app = fake_mixer();
        app.init_resource::<SinkWrites>()
            .add_systems(Last, count_sink_writes);
        app.world_mut().resource_mut::<Sky>().0.weather = Weather::Rain;
        app.world_mut().spawn((
            MeshMaterial3d(Handle::<WaterOptics>::default()),
            Transform::default(),
        ));
        let player = app.world_mut().spawn((Player, Transform::default())).id();
        let pool_gain = |app: &mut App| {
            let world = app.world_mut();
            world
                .query::<(&Bed, &FakeSink)>()
                .iter(world)
                .find(|(bed, _)| bed.0 == BedKind::Basin)
                .map(|(_, sink)| sink.heard())
                .unwrap()
        };
        writes_over(&mut app, 200);
        let beside = pool_gain(&mut app);
        assert!(beside > 0.2, "{beside}");
        assert_eq!(writes_over(&mut app, 60), 0);
        let mut last = beside;
        for step in 1..=14 {
            app.world_mut()
                .get_mut::<Transform>(player)
                .unwrap()
                .translation
                .x = step as f32;
            writes_over(&mut app, 30);
            let next = pool_gain(&mut app);
            assert!(next <= last, "{step}: {last} -> {next}");
            last = next;
        }
        assert_eq!(last, 0.);
        assert_eq!(writes_over(&mut app, 60), 0);
    }
}
