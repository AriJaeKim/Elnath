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

/// Five VRM 1.0 mouth vowel visemes aligned with [`NAMES`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(usize)]
pub enum Vowel {
    Aa = 0,
    Ih = 1,
    Ou = 2,
    Ee = 3,
    Oh = 4,
}

impl Vowel {
    pub const fn index(self) -> usize {
        self as usize
    }
}

/// Prolonged sound mark (chōonpu `ー`), which inherits the preceding vowel.
pub const PROLONGED_SOUND_MARK: char = 'ー';

/// Full Hiragana (`U+3041..=U+3096`) vowel LUT. Katakana `U+30A1..=U+30F6`
/// mirrors the exact same 86-entry layout at `+0x60`.
/// Sokuon (`っ`/`ッ`) and moraic nasal (`ん`/`ン`) map to `None` (closed lip).
const HIRAGANA_LUT: [Option<Vowel>; 86] = {
    use Vowel::*;
    [
        // U+3041..=U+304A: ぁ あ ぃ い ぅ う ぇ え ぉ お
        Some(Aa),
        Some(Aa),
        Some(Ih),
        Some(Ih),
        Some(Ou),
        Some(Ou),
        Some(Ee),
        Some(Ee),
        Some(Oh),
        Some(Oh),
        // U+304B..=U+3054: か が き ぎ く ぐ け げ こ ご
        Some(Aa),
        Some(Aa),
        Some(Ih),
        Some(Ih),
        Some(Ou),
        Some(Ou),
        Some(Ee),
        Some(Ee),
        Some(Oh),
        Some(Oh),
        // U+3055..=U+305E: さ ざ し じ す ず せ ぜ そ ぞ
        Some(Aa),
        Some(Aa),
        Some(Ih),
        Some(Ih),
        Some(Ou),
        Some(Ou),
        Some(Ee),
        Some(Ee),
        Some(Oh),
        Some(Oh),
        // U+305F..=U+3069: た だ ち ぢ っ つ づ て で と ど
        Some(Aa),
        Some(Aa),
        Some(Ih),
        Some(Ih),
        None,
        Some(Ou),
        Some(Ou),
        Some(Ee),
        Some(Ee),
        Some(Oh),
        Some(Oh),
        // U+306A..=U+306E: な に ぬ ね の
        Some(Aa),
        Some(Ih),
        Some(Ou),
        Some(Ee),
        Some(Oh),
        // U+306F..=U+307D: は ば ぱ ひ び ぴ ふ ぶ ぷ へ べ ぺ ほ ぼ ぽ
        Some(Aa),
        Some(Aa),
        Some(Aa),
        Some(Ih),
        Some(Ih),
        Some(Ih),
        Some(Ou),
        Some(Ou),
        Some(Ou),
        Some(Ee),
        Some(Ee),
        Some(Ee),
        Some(Oh),
        Some(Oh),
        Some(Oh),
        // U+307E..=U+3082: ま み む め も
        Some(Aa),
        Some(Ih),
        Some(Ou),
        Some(Ee),
        Some(Oh),
        // U+3083..=U+3088: ゃ や ゅ ゆ ょ よ
        Some(Aa),
        Some(Aa),
        Some(Ou),
        Some(Ou),
        Some(Oh),
        Some(Oh),
        // U+3089..=U+308D: ら り る れ ろ
        Some(Aa),
        Some(Ih),
        Some(Ou),
        Some(Ee),
        Some(Oh),
        // U+308E..=U+3093: ゎ わ ゐ ゑ を ん
        Some(Aa),
        Some(Aa),
        Some(Ih),
        Some(Ee),
        Some(Oh),
        None,
        // U+3094..=U+3096: ゔ ゕ ゖ
        Some(Ou),
        Some(Aa),
        Some(Ee),
    ]
};

/// Deterministic O(1) Hiragana and Katakana to VRM vowel viseme LUT.
///
/// Covers full Gojūon, dakuten/handakuten, small kana, voiced w-katakana
/// (`ヷ`/`ヸ`/`ヹ`/`ヺ`), and Katakana phonetic extensions (`U+31F0..=U+31FF`).
/// Returns `None` for non-kana, sokuon (`っ`/`ッ`), moraic nasal (`ん`/`ン`),
/// and standalone prolonged sound mark (`ー` — use [`kana_to_viseme_with_prev`]
/// or [`syllable`] to inherit the prior vowel).
pub const fn kana_to_viseme(ch: char) -> Option<Vowel> {
    let cp = ch as u32;
    if cp >= 0x3041 && cp <= 0x3096 {
        return HIRAGANA_LUT[(cp - 0x3041) as usize];
    }
    if cp >= 0x30A1 && cp <= 0x30F6 {
        return HIRAGANA_LUT[(cp - 0x30A1) as usize];
    }
    match ch {
        'ヷ' | 'ㇵ' | 'ㇻ' => Some(Vowel::Aa),
        'ヸ' | 'ㇱ' | 'ㇶ' | 'ㇼ' => Some(Vowel::Ih),
        'ㇰ' | 'ㇲ' | 'ㇴ' | 'ㇷ' | 'ㇺ' | 'ㇽ' => Some(Vowel::Ou),
        'ヹ' | 'ㇸ' | 'ㇾ' => Some(Vowel::Ee),
        'ヺ' | 'ㇳ' | 'ㇹ' | 'ㇿ' => Some(Vowel::Oh),
        _ => None,
    }
}

/// Like [`kana_to_viseme`], but resolves the prolonged sound mark (`ー`) by
/// inheriting `prev`.
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "ready for streaming Kana viseme callers alongside syllable()"
    )
)]
pub const fn kana_to_viseme_with_prev(ch: char, prev: Option<Vowel>) -> Option<Vowel> {
    if ch == PROLONGED_SOUND_MARK {
        prev
    } else {
        kana_to_viseme(ch)
    }
}

const fn is_combining_voicing_mark(ch: char) -> bool {
    matches!(ch, '\u{3099}' | '\u{309A}')
}

const fn is_small_yoon_kana(ch: char) -> bool {
    matches!(
        ch,
        'ぁ' | 'ぃ'
            | 'ぅ'
            | 'ぇ'
            | 'ぉ'
            | 'ゃ'
            | 'ゅ'
            | 'ょ'
            | 'ァ'
            | 'ィ'
            | 'ゥ'
            | 'ェ'
            | 'ォ'
            | 'ャ'
            | 'ュ'
            | 'ョ'
    )
}

const fn is_dialogue_pause(ch: char) -> bool {
    ch.is_ascii_punctuation()
        || matches!(
            ch,
            '、' | '。'
                | '，'
                | '．'
                | '・'
                | '：'
                | '；'
                | '？'
                | '！'
                | '「'
                | '」'
                | '『'
                | '』'
                | '（'
                | '）'
                | '…'
                | '‥'
                | '—'
                | '―'
        )
}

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
    // A recording's DC offset is not sound. Left in, it opens the level gate
    // on a quiet frame and the leftover noise picks a vowel.
    let offset = samples.iter().map(|s| s.clamp(-1., 1.)).sum::<f32>() / FRAME as f32;
    let mut window = [0.; FRAME];
    let mut energy = 0.;
    for (i, (&s, out)) in samples.iter().zip(&mut window).enumerate() {
        let x = s.clamp(-1., 1.) - offset;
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

// Latin-script and Japanese Kana dialogue approximation. Pauses and closed
// lips matter as much as the vowels. Read directly from the short HUD string
// without heap allocation.
fn sounds(text: &str) -> impl Iterator<Item = (Option<usize>, f32)> + '_ {
    let mut chars = text.chars().peekable();
    let mut last_vowel: Option<Vowel> = None;
    std::iter::from_fn(move || {
        let c = loop {
            let next = chars.next()?;
            if !is_combining_voicing_mark(next) {
                break next;
            }
        };
        let shape = if c == PROLONGED_SOUND_MARK {
            last_vowel.map(Vowel::index)
        } else if let Some(vowel) = kana_to_viseme(c) {
            while chars.peek().copied().is_some_and(is_combining_voicing_mark) {
                chars.next();
            }
            let resolved = match chars.peek().copied() {
                Some(next) if is_small_yoon_kana(next) => {
                    chars.next();
                    kana_to_viseme(next).unwrap_or(vowel)
                }
                _ => vowel,
            };
            last_vowel = Some(resolved);
            Some(resolved.index())
        } else {
            let lower = c.to_ascii_lowercase();
            let next_lower = chars.peek().map(|n| n.to_ascii_lowercase());
            let latin = match (lower, next_lower) {
                ('o', Some('o' | 'u')) => {
                    chars.next();
                    Some(Vowel::Ou)
                }
                ('e', Some('e' | 'a')) => {
                    chars.next();
                    Some(Vowel::Ee)
                }
                ('a', _) => Some(Vowel::Aa),
                ('i' | 'y', _) => Some(Vowel::Ih),
                ('u', _) => Some(Vowel::Ou),
                ('e', _) => Some(Vowel::Ee),
                ('o', _) => Some(Vowel::Oh),
                _ => None,
            };
            if let Some(v) = latin {
                last_vowel = Some(v);
                Some(v.index())
            } else {
                if matches!(c, 'っ' | 'ッ' | 'ん' | 'ン')
                    || c.is_whitespace()
                    || is_dialogue_pause(c)
                {
                    last_vowel = None;
                }
                None
            }
        };
        // A sokuon is a held mora, so a hesitation keeps its full beat.
        let duration_s = if shape.is_some() || matches!(c, 'っ' | 'ッ') {
            0.135
        } else if is_dialogue_pause(c) {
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
    fn a_recording_offset_does_not_bias_the_vowels() {
        let frame = |gain: f32, offset: f32, low: f32, high: f32| -> [f32; FRAME] {
            std::array::from_fn(|j| {
                let t = TAU * j as f32 / RATE_HZ as f32;
                offset + gain * ((low * t).sin() + 0.7 * (high * t).sin())
            })
        };
        for (low, high) in [(760., 1260.), (440., 2000.), (280., 2400.)] {
            for offset in [-0.2, 0.2] {
                // Quiet stays silent on an offset recording.
                assert_eq!(spectrum(&frame(0.004, offset, low, high)), SILENT);
                let clean = spectrum(&frame(0.05, 0., low, high));
                let biased = spectrum(&frame(0.05, offset, low, high));
                check(biased);
                assert!(clean.iter().sum::<f32>() > 0.3, "{clean:?}");
                for (a, b) in clean.into_iter().zip(biased) {
                    assert!((a - b).abs() < 1e-3, "{clean:?} {biased:?}");
                }
            }
        }
        assert_eq!(spectrum(&[0.5; FRAME]), SILENT);
    }

    #[test]
    fn japanese_hesitations_keep_their_beats_closed() {
        for pause in ['…', '‥', '—', '―', '、'] {
            let line = format!("あ{pause}ー");
            assert_eq!(
                sounds(&line).collect::<Vec<_>>(),
                vec![(Some(0), 0.135), (None, 0.16), (None, 0.055)],
                "{line}"
            );
        }
        assert!((duration("あ……") - 0.455).abs() < 1e-6);
        for line in ["あっあ", "アッア"] {
            assert_eq!(
                sounds(line).collect::<Vec<_>>(),
                vec![(Some(0), 0.135), (None, 0.135), (Some(0), 0.135)],
                "{line}"
            );
            assert_eq!(syllable(line, 0.2), SILENT);
        }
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

    #[test]
    fn kana_lut_covers_full_gojuon_dakuten_handakuten_and_small_kana() {
        let cases = [
            (
                Vowel::Aa,
                "ぁあかがさざただなはばぱまゃやらゎわゕァアカガサザタダナハバパマャヤラヮワヵヷ",
            ),
            (
                Vowel::Ih,
                "ぃいきぎしじちぢにひびぴみりゐィイキギシジチヂニヒビピミリヰヸ",
            ),
            (
                Vowel::Ou,
                "ぅうくぐすずつづぬふぶぷむゅゆるゔゥウクグスズツヅヌフブプムュユルヴ",
            ),
            (
                Vowel::Ee,
                "ぇえけげせぜてでねへべぺめれゑゖェエケゲセゼテデネヘベペメレヱヶヹ",
            ),
            (
                Vowel::Oh,
                "ぉおこごそぞとどのほぼぽもょよろをォオコゴソゾトドノホボポモョヨロヲヺ",
            ),
        ];
        let mut total_checked = 0usize;
        for (expected, chars) in cases {
            for ch in chars.chars() {
                assert_eq!(kana_to_viseme(ch), Some(expected), "kana {ch}");
                total_checked += 1;
            }
        }
        // 86 Hiragana - 2 (っ,ん) + 86 Katakana - 2 (ッ,ン) + 4 voiced w-katakana = 172.
        assert_eq!(total_checked, 172);
        for non_vowel in ['っ', 'ッ', 'ん', 'ン', 'ー', '漢', 'a', ' ', '。'] {
            assert_eq!(kana_to_viseme(non_vowel), None, "char {non_vowel}");
        }
    }

    #[test]
    fn kana_prolonged_sound_mark_and_yoon_drive_syllables_without_panics() {
        // Prolonged sound mark inherits prior vowel directly and in syllable().
        for vowel in [Vowel::Aa, Vowel::Ih, Vowel::Ou, Vowel::Ee, Vowel::Oh] {
            assert_eq!(
                kana_to_viseme_with_prev(PROLONGED_SOUND_MARK, Some(vowel)),
                Some(vowel)
            );
        }
        assert_eq!(kana_to_viseme_with_prev(PROLONGED_SOUND_MARK, None), None);

        // "ラーメン": ラ(Aa), ー(Aa), メ(Ee), ン(None)
        let ramen = "ラーメン";
        assert_eq!(syllable(ramen, 0.05)[Vowel::Aa.index()], 0.88);
        assert_eq!(syllable(ramen, 0.18)[Vowel::Aa.index()], 0.88);
        assert_eq!(syllable(ramen, 0.30)[Vowel::Ee.index()], 0.88);
        assert_eq!(syllable(ramen, 0.42), SILENT);

        // "コーヒー": コ(Oh), ー(Oh), ヒ(Ih), ー(Ih)
        let coffee = "コーヒー";
        assert_eq!(syllable(coffee, 0.05)[Vowel::Oh.index()], 0.88);
        assert_eq!(syllable(coffee, 0.18)[Vowel::Oh.index()], 0.88);
        assert_eq!(syllable(coffee, 0.30)[Vowel::Ih.index()], 0.88);
        assert_eq!(syllable(coffee, 0.44)[Vowel::Ih.index()], 0.88);

        // Leading or post-pause chōonpu stays silent (does not leak across pauses).
        assert_eq!(syllable("ー", 0.01), SILENT);
        assert_eq!(syllable("あ。ー", 0.31), SILENT);

        // Yōon contractions adopt the gliding small kana's vowel.
        assert_eq!(syllable("きゃ", 0.05)[Vowel::Aa.index()], 0.88);
        assert_eq!(syllable("しゅ", 0.05)[Vowel::Ou.index()], 0.88);
        assert_eq!(syllable("ちょー", 0.18)[Vowel::Oh.index()], 0.88);

        // Mixed Kana, Romaji, Kanji, and emoji remain bounded and panic-free.
        let mixed = "こんにちは、Hello! 品質58のケーク🍰";
        assert!(duration(mixed) > 0.0);
        for step in 0..80 {
            check(syllable(mixed, step as f32 * 0.05));
        }
    }

    #[test]
    fn decomposed_dakuten_and_handakuten_match_composed_timing_and_vowels() {
        let pairs = [
            ("ぎゃ", "き\u{3099}ゃ"),
            ("ぎゅ", "き\u{3099}ゅ"),
            ("ぎょ", "き\u{3099}ょ"),
            ("ぎゃー", "き\u{3099}ゃー"),
            ("じゃ", "し\u{3099}ゃ"),
            (
                "ぱぴぷぺぽ",
                "は\u{309A}ひ\u{309A}ふ\u{309A}へ\u{309A}ほ\u{309A}",
            ),
            (
                "がぎぐげご",
                "か\u{3099}き\u{3099}く\u{3099}け\u{3099}こ\u{3099}",
            ),
            ("びゃぴゅぽ", "ひ\u{3099}ゃひ\u{309A}ゅほ\u{309A}"),
            (
                "ギュジョピャヴァ",
                "キ\u{3099}ュシ\u{3099}ョヒ\u{309A}ャウ\u{3099}ァ",
            ),
            ("ヷヸヹヺ", "ワ\u{3099}ヰ\u{3099}ヱ\u{3099}ヲ\u{3099}"),
        ];

        for (composed, decomposed) in pairs {
            let composed_sounds: Vec<_> = sounds(composed).collect();
            let decomposed_sounds: Vec<_> = sounds(decomposed).collect();
            assert_eq!(
                decomposed_sounds, composed_sounds,
                "interval/vowel mismatch for {composed:?} vs {decomposed:?}"
            );
            let composed_dur = duration(composed);
            let decomposed_dur = duration(decomposed);
            assert!(
                (decomposed_dur - composed_dur).abs() < 1e-6,
                "duration mismatch for {composed:?}: {decomposed_dur} vs {composed_dur}"
            );
            let steps = ((composed_dur / 0.025).ceil() as usize) + 4;
            for step in 0..steps {
                let t = step as f32 * 0.025;
                assert_eq!(
                    syllable(decomposed, t),
                    syllable(composed, t),
                    "syllable mismatch at t={t} for {composed:?}"
                );
            }
        }

        // Decomposed ぎゃ contracts into a single Aa interval with no extra silence.
        assert_eq!(
            sounds("き\u{3099}ゃ").collect::<Vec<_>>(),
            vec![(Some(Vowel::Aa.index()), 0.135)]
        );
        // Orphan combining voicing marks produce zero duration and stay silent.
        assert_eq!(duration("\u{3099}\u{309A}"), 0.0);
        assert_eq!(syllable("\u{3099}", 0.0), SILENT);
    }

    #[test]
    fn clause_break_splits_latin_pairs() {
        for (text, vowel) in [
            ("oo", Vowel::Ou),
            ("ou", Vowel::Ou),
            ("ee", Vowel::Ee),
            ("ea", Vowel::Ee),
        ] {
            let mut expected = [0.0; 5];
            expected[vowel.index()] = 0.88;
            assert!((duration(text) - 0.135).abs() < 0.00001, "{text}");
            assert_eq!(syllable(text, 0.06), expected, "{text}");
        }

        for (text, first, second) in [
            ("o,o", Vowel::Oh, Vowel::Oh),
            ("o,u", Vowel::Oh, Vowel::Ou),
            ("e,e", Vowel::Ee, Vowel::Ee),
            ("e,a", Vowel::Ee, Vowel::Aa),
        ] {
            let mut first_expected = [0.0; 5];
            first_expected[first.index()] = 0.88;
            let mut second_expected = [0.0; 5];
            second_expected[second.index()] = 0.88;
            assert!((duration(text) - 0.430).abs() < 0.00001, "{text}");
            assert_eq!(syllable(text, 0.06), first_expected, "{text}");
            assert_eq!(syllable(text, 0.20), [0.0; 5], "{text}");
            assert_eq!(syllable(text, 0.35), second_expected, "{text}");
        }
    }

    #[test]
    fn first_and_fifth_share_a_mouth_trace() {
        let a = "open after the first bell";
        let b = "open after the fifth bell";
        let close = |x: Weights, y: Weights| x.iter().zip(y).all(|(x, y)| (x - y).abs() <= 1e-6);

        for line in [a, b] {
            assert!((duration(line) - 1.935).abs() <= 1e-5, "{line}");
        }
        for i in 0..=200 {
            let t = i as f32 * 0.01;
            assert!(close(syllable(a, t), syllable(b, t)), "t={t}");
        }

        let ih = [0.0, 0.88, 0.0, 0.0, 0.0];
        let ee = [0.0, 0.0, 0.0, 0.88, 0.0];
        for line in [a, b] {
            for (t, expected) in [
                (1.24, SILENT),
                (1.34, ih),
                (1.50, SILENT),
                (1.75, ee),
                (1.95, SILENT),
            ] {
                assert!(close(syllable(line, t), expected), "{line} t={t}");
            }
        }
    }
}
