//! Original two-formant spectral classifier. No device, renderer or simulation clock.
use std::f32::consts::TAU;

#[path = "lipsync_cues.rs"]
mod lipsync_cues;
pub use lipsync_cues::CueTrack;

#[derive(Clone, Copy)]
pub enum VoiceFrame {
    Spectrum(Weights),
    Cued(Weights),
}

impl VoiceFrame {
    pub fn weights(self) -> Weights {
        match self {
            Self::Spectrum(w) | Self::Cued(w) => w,
        }
    }
}

pub const RATE_HZ: usize = 16_000;
pub const FRAME: usize = RATE_HZ / 40; // 25 ms
pub const NAMES: [&str; 5] = ["aa", "ih", "ou", "ee", "oh"];
pub type Weights = [f32; 5];
const SILENT: Weights = [0.; 5];

// Rough F1/F2 centres in Hz. Measure each broad resonance independently:
// a louder fundamental should not win just because it carries more power.
const FORMANTS: [(f32, f32); 5] = [
    (800., 1200.),
    (420., 2050.),
    (320., 850.),
    (300., 2450.),
    (520., 980.),
];

pub fn spectrum(samples: &[f32]) -> Weights {
    if samples.len() != FRAME || !samples.iter().all(|x| x.is_finite()) {
        return SILENT;
    }
    let mut window = [0.; FRAME];
    let mut energy = 0.;
    for (i, (&s, out)) in samples.iter().zip(&mut window).enumerate() {
        let x = s.clamp(-1., 1.);
        energy += x * x;
        *out = x * (0.5 - 0.5 * (TAU * i as f32 / FRAME as f32).cos());
    }
    let level = (((energy / FRAME as f32).sqrt() - 0.008) * 14.).clamp(0., 1.);
    if level == 0. {
        return SILENT;
    }

    // Goertzel bins at 40 Hz intervals. Sum nearby bins with Gaussian
    // falloff, then require evidence in both bands of each vowel.
    let mut bands = [[0f32; 2]; 5];
    for bin in 6..=70 {
        let hz = bin as f32 * RATE_HZ as f32 / FRAME as f32;
        let coeff = 2. * (TAU * bin as f32 / FRAME as f32).cos();
        let (mut prev, mut older) = (0., 0.);
        for x in &window {
            (prev, older) = (x + coeff * prev - older, prev);
        }
        let power = (prev * prev + older * older - coeff * prev * older).max(0.);
        for (pair, (low, high)) in bands.iter_mut().zip(FORMANTS) {
            pair[0] += power * (-0.5 * ((hz - low) / 110.).powi(2)).exp();
            pair[1] += power * (-0.5 * ((hz - high) / 155.).powi(2)).exp();
        }
    }
    let scores = bands.map(|[a, b]| (a * b).powi(2));
    let total: f32 = scores.iter().sum();
    if total < 1e-6 {
        return SILENT;
    }
    scores.map(|s| level * s / total)
}

pub fn damp(current: &mut Weights, target: Weights, dt_s: f32) {
    if !dt_s.is_finite() || dt_s <= 0. {
        return;
    }
    // A single interpolation coefficient keeps the blend in the unit simplex.
    let tau_s = if target == SILENT { 0.085 } else { 0.042 };
    let blend = 1. - (-dt_s / tau_s).exp();
    for (value, goal) in current.iter_mut().zip(target) {
        *value += (goal - *value) * blend;
    }
}

// Latin-script dialogue approximation. Pauses and closed lips matter as much
// as the vowels. Read directly from the short HUD string without allocation.
fn sounds(text: &str) -> impl Iterator<Item = (Option<usize>, f32)> + '_ {
    let mut chars = text.chars().map(|c| c.to_ascii_lowercase()).peekable();
    std::iter::from_fn(move || {
        let c = chars.next()?;
        let shape = match (c, chars.peek().copied()) {
            ('o', Some('o' | 'u')) => {
                chars.next();
                Some(2)
            }
            ('e', Some('e' | 'a')) => {
                chars.next();
                Some(3)
            }
            ('a', _) => Some(0),
            ('i' | 'y', _) => Some(1),
            ('u', _) => Some(2),
            ('e', _) => Some(3),
            ('o', _) => Some(4),
            _ => None,
        };
        let duration_s = if shape.is_some() {
            0.135
        } else if c.is_ascii_punctuation() {
            0.16
        } else {
            0.055
        };
        Some((shape, duration_s))
    })
}

pub fn duration(text: &str) -> f32 {
    sounds(text).map(|(_, seconds)| seconds).sum()
}

pub fn syllable(text: &str, mut time_s: f32) -> Weights {
    for (shape, duration_s) in sounds(text) {
        if time_s < duration_s {
            let mut target = SILENT;
            if let Some(i) = shape {
                target[i] = 0.88;
            }
            return target;
        }
        time_s -= duration_s;
    }
    SILENT
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(weights: Weights) {
        assert!(weights.iter().all(|x| (0.0..=1.).contains(x)));
        assert!(weights.iter().sum::<f32>() <= 1.00001);
    }

    #[test]
    fn spectral_vowels_and_invalid_frames() {
        for (i, (low, high)) in [
            (760., 1260.),
            (450., 1990.),
            (340., 800.),
            (280., 2400.),
            (540., 1020.),
        ]
        .into_iter()
        .enumerate()
        {
            let pcm: [f32; FRAME] = std::array::from_fn(|j| {
                let t = TAU * j as f32 / RATE_HZ as f32;
                0.35 * (120. * t).sin() + 0.3 * (low * t).sin() + 0.2 * (high * t).sin()
            });
            let w = spectrum(&pcm);
            check(w);
            assert!(w[i] > 0.65, "{} {w:?}", NAMES[i]);
        }
        for samples in [
            [0.; FRAME],
            [f32::NAN; FRAME],
            [f32::INFINITY; FRAME],
            [0.001; FRAME],
        ] {
            assert_eq!(spectrum(&samples), SILENT);
        }
        assert_eq!(spectrum(&[]), SILENT);
    }

    #[test]
    fn dialogue_transitions_and_release() {
        let mut value = SILENT;
        for (line, t, i) in [
            ("Hello!", 0.1, 3),
            ("Hello!", 0.34, 4),
            ("Good!", 0.1, 2),
            ("Hi", 0.1, 1),
            ("Thanks!", 0.15, 0),
        ] {
            let target = syllable(line, t);
            assert_eq!(target[i], 0.88);
            for _ in 0..15 {
                let before = value;
                damp(&mut value, target, 0.016);
                check(value);
                assert!(value[i] >= before[i] && value[i] <= target[i]);
            }
        }
        let before = value;
        damp(&mut value, SILENT, f32::NAN);
        assert_eq!(value, before);
        damp(&mut value, syllable("Hello!", 2.), 0.016);
        assert!(value[0] > 0. && value[0] < before[0]);
        damp(&mut value, SILENT, 2.);
        assert!(value.iter().sum::<f32>() < 1e-5);
    }
}
