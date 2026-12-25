//! Original 48 kHz mono PCM SFX, synthesized once at startup, plus 48 kHz MP3 asset wiring.
use crate::{
    Player, RegionJournal, Valley,
    atmosphere::Sky,
    facade::EAVE_M,
    scenery::{Paving, Shade},
    secondary::Response,
    voice::Voice,
};
use bevy::{
    audio::{AddAudioSource, Volume},
    prelude::*,
};
use elnath_core::{Building, ItemKind, Skill};
use elnath_net::OwnerState;
use elnath_sim::{TimeOfDay, Weather};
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
}

impl BedKind {
    const ALL: [Self; 4] = [Self::Wind, Self::Rain, Self::RainMuffled, Self::Nocturne];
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
const STEP_GAIN_VARIATION: f32 = 0.11;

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

fn synth(cue: Cue) -> Vec<f32> {
    if cue == Step {
        return synth_step(Surface::DryCobble);
    }
    let ms = match cue {
        Step => DRY_COBBLE_MS,
        Jump => 160,
        Land => 220,
        Gather => 340,
        Forge => 950,
        Order => 1600,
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
            Land => (0.23 * tone(112. - 164. * t) + 0.32 * mid) * (-19. * t).exp(),
            Gather => (mid - low) * (0.18 + 0.11 * tone(11.)) * (TAU * t / 0.68).sin(),
            Forge => {
                0.19 * tone(784.) * (-5. * t).exp()
                    + (0.12 * tone(2121.) + 0.08 * tone(3263.)) * (-13. * t).exp()
            }
            Order => [523.25, 659.25, 784., 1046.5]
                .into_iter()
                .enumerate()
                .map(|(i, hz)| {
                    let dt = (t - i as f32 * 0.075).max(0.);
                    0.105 * (TAU * hz * dt).sin() * (-3.3 * dt).exp() * (100. * dt).min(1.)
                })
                .sum(),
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
                struck(
                    0.,
                    [
                        (1760., 0.15, 9.),
                        (2894., 0.12, 13.),
                        (4231., 0.09, 19.),
                        (5873., 0.06, 30.),
                    ],
                ) + 0.12 * above * (-190. * t).exp()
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
        } else {
            (t * 400.).min(1.) * ((len - i - 1) as f32 / (SFX_RATE_F32 * 0.025)).min(1.)
        };
        pcm.push(sample * envelope);
    }
    if overlap > 0 {
        blend_loop(&mut pcm, len, overlap);
    }
    pcm
}

/// Deterministic per-step `(speed, gain)` micro-variation so consecutive
/// footsteps never sound robotic while staying repeatable and bounded.
fn step_variation(step_index: u32) -> (f32, f32) {
    let mut z = step_index.wrapping_add(0x9e37_79b9);
    z = (z ^ (z >> 16)).wrapping_mul(0x7feb_352d);
    z = (z ^ (z >> 15)).wrapping_mul(0x846c_a68b);
    z ^= z >> 16;
    let u_pitch = (z & 0xffff) as f32 / 32767.5 - 1.;
    let u_gain = ((z >> 16) & 0xffff) as f32 / 32767.5 - 1.;
    let parity = if step_index.is_multiple_of(2) {
        STEP_FOOT_PARITY_PITCH
    } else {
        -STEP_FOOT_PARITY_PITCH
    };
    let speed = 1. + u_pitch * STEP_PITCH_VARIATION + parity;
    let gain = 1. + u_gain * STEP_GAIN_VARIATION;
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

fn sanitize_unit(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(0., 1.)
    } else {
        0.
    }
}

/// Target gains for `[wind, rain_open, rain_muffled, nocturne]`.
/// All lanes are in `[0, 1]` and their sum never exceeds `1`.
fn target_gains(weather: Weather, time: TimeOfDay, shelter: f32) -> Vec4 {
    let shelter = sanitize_unit(shelter);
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

const CROSSFADE_PER_S: f32 = 0.7;
const MUTE_FADE_PER_S: f32 = 5.;
/// A stalled frame advances the fades by no more than this, so gain never jumps.
pub(crate) const MAX_FADE_STEP: Duration = Duration::from_millis(50);

#[derive(Default)]
struct Fade {
    /// Bed gains `[wind, rain, rain_muffled, nocturne]` move on a straight line and arrive together.
    beds: Vec4,
    level: f32,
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

    fn silent(&self, muted: bool) -> bool {
        muted && self.level == 0.
    }
}

#[derive(Resource)]
struct Bank {
    cues: [Handle<Voice>; ALL.len()],
    steps: [Handle<Voice>; Surface::ALL.len()],
    rain_muffled: Handle<Voice>,
    nocturne: Handle<Voice>,
}

#[derive(Component)]
struct Bed(BedKind);

#[derive(Resource, Default)]
pub(crate) struct Mix {
    pub muted: bool,
    capture: bool,
}

#[derive(Component)]
pub(crate) struct AudioLabel;

pub fn controls(app: &mut App) {
    app.init_resource::<crate::dialogue::Speech>()
        .init_resource::<Mix>()
        .add_message::<Cue>()
        .add_systems(PreUpdate, toggle.after(bevy::input::InputSystems))
        .add_systems(PostUpdate, movement);
}

pub fn register(app: &mut App, capture: bool) {
    app.add_audio_source::<Voice>().insert_resource(Mix {
        muted: capture,
        capture,
    });
    crate::mp3::register(app);
    if !capture {
        app.add_systems(Startup, prepare).add_systems(
            PostUpdate,
            (blend, playback)
                .chain()
                .after(movement)
                .before(TransformSystems::Propagate),
        );
    }
}

fn prepare(mut commands: Commands, mut assets: ResMut<Assets<Voice>>) {
    let steps =
        Surface::ALL.map(|surface| assets.add(Voice::pcm(synth_step(surface), SFX_RATE_HZ)));
    let cues = ALL.map(|cue| {
        if cue == Step {
            steps[Surface::DryCobble as usize].clone()
        } else {
            assets.add(Voice::pcm(synth(cue), SFX_RATE_HZ))
        }
    });
    let rain_muffled = assets.add(Voice::pcm(synth_rain_muffled(), SFX_RATE_HZ));
    let nocturne = assets.add(Voice::pcm(synth_nocturne(), SFX_RATE_HZ));
    let bank = Bank {
        cues,
        steps,
        rain_muffled,
        nocturne,
    };
    for kind in BedKind::ALL {
        let clip = match kind {
            BedKind::Wind => bank.cues[Wind as usize].clone(),
            BedKind::Rain => bank.cues[Rain as usize].clone(),
            BedKind::RainMuffled => bank.rain_muffled.clone(),
            BedKind::Nocturne => bank.nocturne.clone(),
        };
        commands.spawn((
            Bed(kind),
            AudioPlayer(clip),
            PlaybackSettings::LOOP.with_volume(Volume::Linear(0.)),
        ));
    }
    commands.insert_resource(bank);
}

fn toggle(
    speech: Res<crate::dialogue::Speech>,
    keys: Res<ButtonInput<KeyCode>>,
    mut mix: ResMut<Mix>,
    mut labels: Query<&mut Text, With<AudioLabel>>,
) {
    if !mix.capture && keys.just_pressed(KeyCode::KeyM) {
        mix.muted = !mix.muted;
    }
    if mix.is_changed() || speech.is_changed() {
        for mut label in &mut labels {
            label.0 = speech.label(if mix.muted { "audio-off" } else { "audio-on" });
        }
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

fn blend(
    mix: Res<Mix>,
    sky: Res<Sky>,
    time: Res<Time>,
    player: Query<&Transform, With<Player>>,
    valley: Option<Res<Valley>>,
    mut fade: Local<Fade>,
    mut sinks: Query<(&mut AudioSink, Option<&Bed>)>,
) {
    let shelter = match (player.single().ok(), valley.as_deref()) {
        (Some(pose), Some(valley)) => shelter_factor(pose.translation, &valley.houses),
        _ => 0.,
    };
    if sinks.iter().any(|(_, bed)| bed.is_some()) {
        fade.advance(sky.0.weather, sky.0.time, shelter, mix.muted, time.delta());
    }
    let gains = fade.gains();
    for (mut sink, bed) in &mut sinks {
        let silent = if let Some(bed) = bed {
            let gain = match bed.0 {
                BedKind::Wind => gains.x,
                BedKind::Rain => gains.y,
                BedKind::RainMuffled => gains.z,
                BedKind::Nocturne => gains.w,
            };
            sink.set_volume(Volume::Linear(gain));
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

#[allow(clippy::too_many_arguments)]
fn playback(
    mut commands: Commands,
    mut cues: MessageReader<Cue>,
    bank: Res<Bank>,
    mix: Res<Mix>,
    sky: Res<Sky>,
    shade: Option<Res<Shade>>,
    valley: Option<Res<Valley>>,
    paving: Option<Res<Paving>>,
    player: Query<&Transform, With<Player>>,
    beds: Query<(), (With<Bed>, With<AudioSink>)>,
    mut step_count: Local<u32>,
) {
    let wet = shade.as_deref().map_or_else(
        || matches!(sky.0.weather, Weather::Rain | Weather::Storm),
        |s| s.wet >= WET_COBBLE_THRESHOLD,
    );
    let surface = player.single().ok().map_or_else(
        || {
            if wet {
                Surface::WetCobble
            } else {
                Surface::DryCobble
            }
        },
        |pose| {
            let houses = valley.as_deref().map_or(&[][..], |v| v.houses.as_slice());
            detect_surface(pose.translation, houses, paving.as_deref(), wet)
        },
    );
    // With no output Bevy never attaches a sink. Keep only the pending beds,
    // never accumulate unplayable one-shots or replay them after unmuting.
    for cue in cues.read() {
        if !beds.is_empty() && !mix.muted {
            if *cue == Step {
                let (speed, gain) = step_variation(*step_count);
                *step_count = step_count.wrapping_add(1);
                commands.spawn((
                    AudioPlayer(bank.steps[surface as usize].clone()),
                    PlaybackSettings::DESPAWN
                        .with_speed(speed)
                        .with_volume(Volume::Linear(gain)),
                ));
            } else {
                commands.spawn((
                    AudioPlayer(bank.cues[*cue as usize].clone()),
                    PlaybackSettings::DESPAWN,
                ));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
            assert!(gain.is_finite() && (0.85..=1.15).contains(&gain));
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
            BedKind::ALL.len() + 6
        );
        world
            .resource_mut::<ButtonInput<KeyCode>>()
            .press(KeyCode::KeyM);
        world.write_message(Forge);
        app.update();
        let world = app.world_mut();
        let mut sinks = world.query::<&AudioSink>();
        // Forge was dropped. Short cues may already have finished.
        assert!((BedKind::ALL.len()..=BedKind::ALL.len() + 6).contains(&sinks.iter(world).count()));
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
            .add_systems(Startup, prepare)
            .add_systems(PostUpdate, (blend, playback).chain());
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
}
