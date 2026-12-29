//! Presentation only. Never embed in commands, receipts or simulation state.
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

pub type Tint = [u8; 3];

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Proportions {
    pub height: f32,
    pub shoulders: f32,
    pub hips: f32,
    pub waist: f32,
    pub chest: f32,
    pub limbs: f32,
    pub softness: f32,
}
impl Default for Proportions {
    fn default() -> Self {
        Self {
            height: 1.,
            shoulders: 0.,
            hips: 0.,
            waist: 0.,
            chest: 0.,
            limbs: 0.,
            softness: 0.,
        }
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SpringProfile {
    pub stiffness: f32,
    pub drag: f32,
}
impl Default for SpringProfile {
    fn default() -> Self {
        Self {
            stiffness: 1.,
            drag: 1.,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct WardrobeLayers {
    pub jacket: bool,
    pub scarf: bool,
    pub headgear: bool,
}
impl Default for WardrobeLayers {
    fn default() -> Self {
        Self {
            jacket: true,
            scarf: true,
            headgear: true,
        }
    }
}

/// sRGB tints for painted textures and accents.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AnimePalette {
    pub skin: Tint,
    pub skin_shadow: Tint,
    pub hair: Tint,
    pub hair_shadow: Tint,
    pub hair_highlight: Tint,
    pub iris: Tint,
    pub catchlight: Tint,
    pub primary: Tint,
    pub secondary: Tint,
}
impl Default for AnimePalette {
    fn default() -> Self {
        Self {
            skin: [255; 3],
            skin_shadow: [252, 209, 215],
            hair: [57, 49, 83],
            hair_shadow: [177, 158, 214],
            hair_highlight: [153, 132, 233],
            iris: [255; 3],
            catchlight: [243, 250, 255],
            primary: [5, 139, 145],
            secondary: [255, 66, 91],
        }
    }
}

pub const IRIS_HUE_MIN_DEG: f32 = -180.0;
pub const IRIS_HUE_MAX_DEG: f32 = 180.0;
const IRIS_HUE_FULL_TURN_DEG: f32 = 360.0;
const IRIS_HETEROCHROMIA_EPSILON_DEG: f32 = 1e-3;
pub const PUPIL_SCALE_MIN: f32 = 0.5;
pub const PUPIL_SCALE_MAX: f32 = 1.5;
pub const WEAVE_SCALE_MIN: f32 = 0.25;
pub const WEAVE_SCALE_MAX: f32 = 4.0;

/// Procedural iris catchlight / pupil motif (presentation only).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[repr(u8)]
pub enum IrisMotif {
    #[default]
    None = 0,
    Star = 1,
    Ring = 2,
    Crescent = 3,
    Blossom = 4,
}

impl IrisMotif {
    pub const ALL: [Self; 5] = [
        Self::None,
        Self::Star,
        Self::Ring,
        Self::Crescent,
        Self::Blossom,
    ];

    pub const fn code(self) -> u8 {
        self as u8
    }

    pub const fn next(self, dir: i8) -> Self {
        let idx = (self.code() as i16 + dir as i16).rem_euclid(Self::ALL.len() as i16) as usize;
        Self::ALL[idx]
    }
}

/// Multi-layer iris & zero-draw sagittal heterochromia cosmetics (presentation only).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct IrisCosmetics {
    /// Left-eye hue rotation in degrees (`-180.0..=180.0`, neutral `0.0`).
    pub left_hue: f32,
    /// Right-eye hue rotation in degrees (`-180.0..=180.0`, neutral `0.0`).
    pub right_hue: f32,
    /// Limbal ring strength (`0.0..=1.0`, neutral `0.0`).
    pub limbal_ring: f32,
    /// Inner iris motif (`None` neutral).
    pub motif: IrisMotif,
    /// Pupil dilation scale (`0.5..=1.5`, neutral `1.0`).
    pub pupil_scale: f32,
}

impl Default for IrisCosmetics {
    fn default() -> Self {
        Self {
            left_hue: 0.0,
            right_hue: 0.0,
            limbal_ring: 0.0,
            motif: IrisMotif::None,
            pupil_scale: 1.0,
        }
    }
}

impl IrisCosmetics {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    pub fn is_heterochromia(&self) -> bool {
        if !self.left_hue.is_finite() || !self.right_hue.is_finite() {
            return false;
        }
        let wrapped = (self.left_hue - self.right_hue).rem_euclid(IRIS_HUE_FULL_TURN_DEG);
        let shortest_deg = wrapped.min(IRIS_HUE_FULL_TURN_DEG - wrapped);
        shortest_deg > IRIS_HETEROCHROMIA_EPSILON_DEG
    }

    pub fn validate(&self) -> Result<(), &'static str> {
        if !in_range(self.left_hue, IRIS_HUE_MIN_DEG, IRIS_HUE_MAX_DEG) {
            return Err("iris.left_hue out of range [-180, 180]");
        }
        if !in_range(self.right_hue, IRIS_HUE_MIN_DEG, IRIS_HUE_MAX_DEG) {
            return Err("iris.right_hue out of range [-180, 180]");
        }
        if !in_range(self.limbal_ring, 0.0, 1.0) {
            return Err("iris.limbal_ring out of range [0, 1]");
        }
        if !in_range(self.pupil_scale, PUPIL_SCALE_MIN, PUPIL_SCALE_MAX) {
            return Err("iris.pupil_scale out of range [0.5, 1.5]");
        }
        Ok(())
    }

    pub fn clamp(&mut self) {
        self.left_hue = bounded(self.left_hue, IRIS_HUE_MIN_DEG, IRIS_HUE_MAX_DEG, 0.0);
        self.right_hue = bounded(self.right_hue, IRIS_HUE_MIN_DEG, IRIS_HUE_MAX_DEG, 0.0);
        self.limbal_ring = bounded(self.limbal_ring, 0.0, 1.0, 0.0);
        self.pupil_scale = bounded(self.pupil_scale, PUPIL_SCALE_MIN, PUPIL_SCALE_MAX, 1.0);
    }
}

/// Single-pass UV facial cosmetics intensities (presentation only).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct FaceCosmetics {
    /// Lip tint blend (`0.0..=1.0`, neutral `0.0`).
    pub lip_tint: f32,
    /// Eyeliner wing and lash accent (`0.0..=1.0`, neutral `0.0`).
    pub eyeliner: f32,
    /// Nose and cheek freckles density (`0.0..=1.0`, neutral `0.0`).
    pub freckles: f32,
    /// Cheek blush strength (`0.0..=1.0`, neutral `0.0`).
    pub blush: f32,
}

impl Default for FaceCosmetics {
    fn default() -> Self {
        Self {
            lip_tint: 0.0,
            eyeliner: 0.0,
            freckles: 0.0,
            blush: 0.0,
        }
    }
}

impl FaceCosmetics {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    pub fn validate(&self) -> Result<(), &'static str> {
        for (value, err) in [
            (self.lip_tint, "face.lip_tint out of range [0, 1]"),
            (self.eyeliner, "face.eyeliner out of range [0, 1]"),
            (self.freckles, "face.freckles out of range [0, 1]"),
            (self.blush, "face.blush out of range [0, 1]"),
        ] {
            if !in_range(value, 0.0, 1.0) {
                return Err(err);
            }
        }
        Ok(())
    }

    pub fn clamp(&mut self) {
        for v in [
            &mut self.lip_tint,
            &mut self.eyeliner,
            &mut self.freckles,
            &mut self.blush,
        ] {
            *v = bounded(*v, 0.0, 1.0, 0.0);
        }
    }
}

/// Pre-filtered *Wagara* & Victorian textile micro-weave taxonomy.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[repr(u8)]
pub enum WagaraWeave {
    #[default]
    Plain = 0,
    Asanoha = 1,
    Seigaiha = 2,
    Ichimatsu = 3,
    Kikko = 4,
    Herringbone = 5,
}

impl WagaraWeave {
    pub const ALL: [Self; 6] = [
        Self::Plain,
        Self::Asanoha,
        Self::Seigaiha,
        Self::Ichimatsu,
        Self::Kikko,
        Self::Herringbone,
    ];

    pub const fn code(self) -> u8 {
        self as u8
    }

    pub const fn is_patterned(self) -> bool {
        !matches!(self, Self::Plain)
    }

    pub const fn next(self, dir: i8) -> Self {
        let idx = (self.code() as i16 + dir as i16).rem_euclid(Self::ALL.len() as i16) as usize;
        Self::ALL[idx]
    }
}

/// Garment micro-weave taxonomy, scale and contrast (presentation only).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct WeaveProfile {
    pub pattern: WagaraWeave,
    /// UV pattern scale multiplier (`0.25..=4.0`, neutral `1.0`).
    pub scale: f32,
    /// Micro-weave contrast (`0.0..=1.0`, neutral `0.0`).
    pub contrast: f32,
}

impl Default for WeaveProfile {
    fn default() -> Self {
        Self {
            pattern: WagaraWeave::Plain,
            scale: 1.0,
            contrast: 0.0,
        }
    }
}

impl WeaveProfile {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    pub fn validate(&self) -> Result<(), &'static str> {
        if !in_range(self.scale, WEAVE_SCALE_MIN, WEAVE_SCALE_MAX) {
            return Err("weave.scale out of range [0.25, 4.0]");
        }
        if !in_range(self.contrast, 0.0, 1.0) {
            return Err("weave.contrast out of range [0, 1]");
        }
        Ok(())
    }

    pub fn clamp(&mut self) {
        self.scale = bounded(self.scale, WEAVE_SCALE_MIN, WEAVE_SCALE_MAX, 1.0);
        self.contrast = bounded(self.contrast, 0.0, 1.0, 0.0);
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CharacterProfile {
    #[serde(deserialize_with = "version_one")]
    version: u8,
    #[serde(default, deserialize_with = "bounded_body")]
    pub body: Proportions,
    #[serde(default, deserialize_with = "bounded_springs")]
    pub springs: SpringProfile,
    #[serde(default)]
    pub palette: AnimePalette,
    #[serde(default)]
    pub layers: WardrobeLayers,
    #[serde(
        default,
        skip_serializing_if = "IrisCosmetics::is_default",
        deserialize_with = "validated_iris"
    )]
    pub iris: IrisCosmetics,
    #[serde(
        default,
        skip_serializing_if = "FaceCosmetics::is_default",
        deserialize_with = "validated_face"
    )]
    pub face: FaceCosmetics,
    #[serde(
        default,
        skip_serializing_if = "WeaveProfile::is_default",
        deserialize_with = "validated_weave"
    )]
    pub weave: WeaveProfile,
    /// Set only from an explicit local launch argument.
    #[serde(skip)]
    pub local_overlay: Option<PathBuf>,
}
fn version_one<'de, D: serde::Deserializer<'de>>(d: D) -> Result<u8, D::Error> {
    match u8::deserialize(d)? {
        1 => Ok(1),
        _ => Err(serde::de::Error::custom("unsupported profile version")),
    }
}
fn bounded_body<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Proportions, D::Error> {
    let mut body = Proportions::deserialize(d)?;
    body.clamp();
    Ok(body)
}
fn bounded_springs<'de, D: serde::Deserializer<'de>>(d: D) -> Result<SpringProfile, D::Error> {
    let mut springs = SpringProfile::deserialize(d)?;
    springs.clamp();
    Ok(springs)
}
fn validated_iris<'de, D: serde::Deserializer<'de>>(d: D) -> Result<IrisCosmetics, D::Error> {
    let iris = IrisCosmetics::deserialize(d)?;
    iris.validate().map_err(serde::de::Error::custom)?;
    Ok(iris)
}
fn validated_face<'de, D: serde::Deserializer<'de>>(d: D) -> Result<FaceCosmetics, D::Error> {
    let face = FaceCosmetics::deserialize(d)?;
    face.validate().map_err(serde::de::Error::custom)?;
    Ok(face)
}
fn validated_weave<'de, D: serde::Deserializer<'de>>(d: D) -> Result<WeaveProfile, D::Error> {
    let weave = WeaveProfile::deserialize(d)?;
    weave.validate().map_err(serde::de::Error::custom)?;
    Ok(weave)
}
fn in_range(value: f32, low: f32, high: f32) -> bool {
    value.is_finite() && value >= low && value <= high
}
fn bounded(value: f32, low: f32, high: f32, neutral: f32) -> f32 {
    if value.is_finite() {
        value.clamp(low, high)
    } else {
        neutral
    }
}
impl Proportions {
    fn clamp(&mut self) {
        self.height = bounded(self.height, 0.85, 1.15, 1.);
        for w in [
            &mut self.shoulders,
            &mut self.hips,
            &mut self.waist,
            &mut self.chest,
            &mut self.limbs,
            &mut self.softness,
        ] {
            *w = bounded(*w, 0., 1., 0.);
        }
    }
}
impl SpringProfile {
    fn clamp(&mut self) {
        self.stiffness = bounded(self.stiffness, 0.25, 2., 1.);
        self.drag = bounded(self.drag, 0.25, 2., 1.);
    }
}
impl Default for CharacterProfile {
    fn default() -> Self {
        Self {
            version: 1,
            body: Default::default(),
            springs: Default::default(),
            palette: Default::default(),
            layers: Default::default(),
            iris: Default::default(),
            face: Default::default(),
            weave: Default::default(),
            local_overlay: None,
        }
    }
}
impl CharacterProfile {
    pub fn parse(bytes: &[u8]) -> serde_json::Result<Self> {
        serde_json::from_slice(bytes)
    }
    pub fn validate(&self) -> Result<(), &'static str> {
        if !in_range(self.body.height, 0.85, 1.15) {
            return Err("body.height out of range [0.85, 1.15]");
        }
        for w in [
            self.body.shoulders,
            self.body.hips,
            self.body.waist,
            self.body.chest,
            self.body.limbs,
            self.body.softness,
        ] {
            if !in_range(w, 0.0, 1.0) {
                return Err("body proportion out of range [0, 1]");
            }
        }
        if !in_range(self.springs.stiffness, 0.25, 2.0) || !in_range(self.springs.drag, 0.25, 2.0) {
            return Err("spring parameter out of range [0.25, 2.0]");
        }
        self.iris.validate()?;
        self.face.validate()?;
        self.weave.validate()?;
        Ok(())
    }
    pub fn clamp(&mut self) {
        self.body.clamp();
        self.springs.clamp();
        self.iris.clamp();
        self.face.clamp();
        self.weave.clamp();
    }
    /// Stable across spawn order and solo/replicated entity allocation.
    pub fn for_home(home: crate::LotId) -> Self {
        let mut h = blake3::Hasher::new();
        h.update(&home.region.seed.to_le_bytes())
            .update(&home.region.x.to_le_bytes())
            .update(&home.region.z.to_le_bytes())
            .update(&[home.slot]);
        Self::from_seed(u64::from_le_bytes(
            h.finalize().as_bytes()[..8].try_into().unwrap(),
        ))
    }
    pub fn from_seed(seed: u64) -> Self {
        let h = blake3::hash(&seed.to_le_bytes());
        let b = h.as_bytes();
        let unit = |i: usize| f32::from(b[i]) / 255.;
        // Vary brightness within coordinated roots, streaks, eyes, coat and trim.
        let [hair, streak, iris, coat, trim] = [
            [0x542846u32, 0xec92bd, 0xffbf99, 0xb33f58, 0xffce83],
            [0x303558, 0x97baff, 0x9efaff, 0x405cba, 0x7ef8ea],
            [0x903639, 0xffaf83, 0xffcf72, 0x487548, 0xf6ac52],
            [0x483466, 0xc8a0ff, 0xff98ef, 0x804ca0, 0x7fe3fc],
            [0x55351e, 0xe49b56, 0x9effc8, 0x157d86, 0xf08b67],
        ][usize::from(b[0]) % 5];
        let tint = |rgb: u32, i| {
            let [_, r, g, b] = rgb.to_be_bytes();
            [r, g, b].map(|c| (f32::from(c) * (0.78 + 0.22 * unit(i))).round() as u8)
        };
        Self {
            body: Proportions {
                height: 0.93 + 0.14 * unit(1),
                shoulders: unit(2),
                hips: unit(3),
                waist: unit(4),
                chest: unit(5),
                limbs: unit(6),
                softness: unit(7),
            },
            palette: AnimePalette {
                hair: tint(hair, 8),
                hair_highlight: tint(streak, 9),
                iris: tint(iris, 10),
                primary: tint(coat, 11),
                secondary: tint(trim, 12),
                ..Default::default()
            },
            springs: SpringProfile {
                stiffness: 0.8 + unit(13) * 0.4,
                drag: 0.8 + unit(14) * 0.4,
            },
            layers: WardrobeLayers {
                jacket: b[15] > 48,
                scarf: b[16] > 90,
                headgear: b[17] > 80,
            },
            ..Default::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn validates_on_decode_and_edit() {
        let mut p=CharacterProfile::parse(br#"{"version":1,"body":{"height":5,"hips":-2,"softness":9},"springs":{"stiffness":-3,"drag":8}}"#).unwrap();
        assert_eq!(
            (p.body.height, p.body.hips, p.body.softness),
            (1.15, 0., 1.)
        );
        assert_eq!((p.springs.stiffness, p.springs.drag), (0.25, 2.));
        p.body.chest = f32::NAN;
        p.springs.drag = f32::INFINITY;
        p.clamp();
        assert_eq!((p.body.chest, p.springs.drag), (0., 1.));
        for bad in [
            r#"{}"#,
            r#"{"version":2}"#,
            r#"{"version":1,"local_overlay":"untrusted.vrm"}"#,
            r#"{"version":1,"palette":{"hair":[999,2,3]}}"#,
        ] {
            assert!(CharacterProfile::parse(bad.as_bytes()).is_err());
        }
    }
    #[test]
    fn seed_varies_profiles_and_json_never_carries_local_assets() {
        let mut seen = std::collections::HashSet::new();
        for seed in 0..256 {
            let mut p = CharacterProfile::from_seed(seed);
            assert!(seen.insert((
                p.palette.hair,
                p.palette.iris,
                p.palette.primary,
                p.body.height.to_bits()
            )));
            p.local_overlay = Some("private.vrm".into());
            let json = serde_json::to_string(&p).unwrap();
            assert!(!json.contains("private"));
            assert_eq!(
                CharacterProfile::parse(json.as_bytes()).unwrap(),
                CharacterProfile::from_seed(seed)
            );
        }
    }

    #[test]
    fn legacy_v1_json_deserializes_with_neutral_cosmetics_and_plain_weave() {
        let legacy = br#"{"version":1,"body":{"height":1.02,"shoulders":0.2,"hips":0.3,"waist":0.1,"chest":0.4,"limbs":0.5,"softness":0.25},"springs":{"stiffness":1.1,"drag":0.9},"palette":{"skin":[255,255,255],"skin_shadow":[252,209,215],"hair":[57,49,83],"hair_shadow":[177,158,214],"hair_highlight":[153,132,233],"iris":[255,255,255],"catchlight":[243,250,255],"primary":[5,139,145],"secondary":[255,66,91]},"layers":{"jacket":true,"scarf":false,"headgear":true}}"#;
        let parsed = CharacterProfile::parse(legacy).unwrap();
        assert_eq!(parsed.iris, IrisCosmetics::default());
        assert_eq!(parsed.face, FaceCosmetics::default());
        assert_eq!(parsed.weave, WeaveProfile::default());
        assert!(!parsed.iris.is_heterochromia());
        assert!(!parsed.weave.pattern.is_patterned());
        assert!(parsed.validate().is_ok());

        // Default cosmetics/weave omit cleanly from v1 JSON serialization.
        let encoded = serde_json::to_string(&parsed).unwrap();
        assert!(!encoded.contains("\"iris\":{"));
        assert!(!encoded.contains("\"face\""));
        assert!(!encoded.contains("\"weave\""));
        assert_eq!(CharacterProfile::parse(encoded.as_bytes()).unwrap(), parsed);
    }

    #[test]
    fn cosmetics_and_wagara_weave_roundtrip_and_reject_invalid_values() {
        for (i, pattern) in WagaraWeave::ALL.into_iter().enumerate() {
            assert_eq!(pattern.code(), i as u8);
            assert_eq!(pattern.next(1).next(-1), pattern);
            let p = CharacterProfile {
                iris: IrisCosmetics {
                    left_hue: -135.0,
                    right_hue: 60.0,
                    limbal_ring: 0.75,
                    motif: IrisMotif::ALL[i % IrisMotif::ALL.len()],
                    pupil_scale: 1.25,
                },
                face: FaceCosmetics {
                    lip_tint: 0.4,
                    eyeliner: 0.65,
                    freckles: 0.2,
                    blush: 0.55,
                },
                weave: WeaveProfile {
                    pattern,
                    scale: 1.5,
                    contrast: 0.8,
                },
                ..Default::default()
            };
            assert!(p.iris.is_heterochromia());
            assert!(p.validate().is_ok());
            let json = serde_json::to_vec(&p).unwrap();
            let decoded = CharacterProfile::parse(&json).unwrap();
            assert_eq!(decoded, p);
        }

        // Decode must cleanly reject out-of-range values, unknown variants, and unknown fields.
        for bad in [
            r#"{"version":1,"iris":{"left_hue":-181}}"#,
            r#"{"version":1,"iris":{"right_hue":181}}"#,
            r#"{"version":1,"iris":{"limbal_ring":-0.01}}"#,
            r#"{"version":1,"iris":{"limbal_ring":1.01}}"#,
            r#"{"version":1,"iris":{"pupil_scale":0.49}}"#,
            r#"{"version":1,"iris":{"pupil_scale":1.51}}"#,
            r#"{"version":1,"iris":{"motif":"Diamond"}}"#,
            r#"{"version":1,"iris":{"unknown":1}}"#,
            r#"{"version":1,"face":{"lip_tint":-0.1}}"#,
            r#"{"version":1,"face":{"eyeliner":1.1}}"#,
            r#"{"version":1,"face":{"freckles":2.0}}"#,
            r#"{"version":1,"face":{"blush":-1.0}}"#,
            r#"{"version":1,"face":{"extra":0.5}}"#,
            r#"{"version":1,"weave":{"pattern":"Tartan"}}"#,
            r#"{"version":1,"weave":{"scale":0.24}}"#,
            r#"{"version":1,"weave":{"scale":4.01}}"#,
            r#"{"version":1,"weave":{"contrast":-0.01}}"#,
            r#"{"version":1,"weave":{"contrast":1.01}}"#,
            r#"{"version":1,"weave":{"unknown":1}}"#,
        ] {
            assert!(CharacterProfile::parse(bad.as_bytes()).is_err(), "{bad}");
        }

        // Programmatic NaN / Inf / out-of-range edits fail validate() and sanitize cleanly on clamp().
        let mut p = CharacterProfile::default();
        p.iris.left_hue = f32::NAN;
        assert!(p.validate().is_err());
        p.iris.left_hue = 0.0;
        p.iris.pupil_scale = f32::INFINITY;
        assert!(p.validate().is_err());
        p.face.blush = f32::NAN;
        assert!(p.validate().is_err());
        p.weave.scale = f32::NEG_INFINITY;
        assert!(p.validate().is_err());
        p.weave.contrast = 9.0;
        assert!(p.validate().is_err());

        p.clamp();
        assert!(p.validate().is_ok());
        assert_eq!(p.iris.pupil_scale, 1.0);
        assert_eq!(p.face.blush, 0.0);
        assert_eq!(p.weave.scale, 1.0);
        assert_eq!(p.weave.contrast, 1.0);
    }

    #[test]
    fn cyclic_steppers_handle_all_i8_directions_without_overflow() {
        for (start_idx, variant) in IrisMotif::ALL.into_iter().enumerate() {
            for dir in i8::MIN..=i8::MAX {
                let expected = (start_idx as i32 + i32::from(dir))
                    .rem_euclid(IrisMotif::ALL.len() as i32)
                    as usize;
                assert_eq!(
                    variant.next(dir),
                    IrisMotif::ALL[expected],
                    "IrisMotif::{variant:?}.next({dir})"
                );
            }
        }
        for (start_idx, variant) in WagaraWeave::ALL.into_iter().enumerate() {
            for dir in i8::MIN..=i8::MAX {
                let expected = (start_idx as i32 + i32::from(dir))
                    .rem_euclid(WagaraWeave::ALL.len() as i32)
                    as usize;
                assert_eq!(
                    variant.next(dir),
                    WagaraWeave::ALL[expected],
                    "WagaraWeave::{variant:?}.next({dir})"
                );
            }
        }
    }

    #[test]
    fn heterochromia_wraps_hue_circle_at_180_degree_boundary() {
        let equivalent = IrisCosmetics {
            left_hue: -180.0,
            right_hue: 180.0,
            ..Default::default()
        };
        assert!(!equivalent.is_heterochromia());

        let equivalent_swapped = IrisCosmetics {
            left_hue: 180.0,
            right_hue: -180.0,
            ..Default::default()
        };
        assert!(!equivalent_swapped.is_heterochromia());

        let distinct = IrisCosmetics {
            left_hue: -180.0,
            right_hue: 170.0,
            ..Default::default()
        };
        assert!(distinct.is_heterochromia());

        let distinct_swapped = IrisCosmetics {
            left_hue: 170.0,
            right_hue: -180.0,
            ..Default::default()
        };
        assert!(distinct_swapped.is_heterochromia());
    }

    #[test]
    fn weave_edits_keep_the_other_limit_and_the_pattern() {
        const SCALE: Result<(), &str> = Err("weave.scale out of range [0.25, 4.0]");
        const CONTRAST: Result<(), &str> = Err("weave.contrast out of range [0, 1]");
        // (scale in, contrast in, first validate, scale out, contrast out) as f32 bits.
        for (scale, contrast, first, scale_out, contrast_out) in [
            (0x3e7fffff, 0x3f800001, SCALE, 0x3e800000, 0x3f800000),
            (0x3e800000, 0x00000000, Ok(()), 0x3e800000, 0x00000000),
            (0x3e800001, 0x3f7fffff, Ok(()), 0x3e800001, 0x3f7fffff),
            (0x407fffff, 0x3f800000, Ok(()), 0x407fffff, 0x3f800000),
            (0x40800000, 0x3f800001, CONTRAST, 0x40800000, 0x3f800000),
            (0x40800001, 0x3f000000, SCALE, 0x40800000, 0x3f000000),
            (0x3f800000, 0xbe800000, CONTRAST, 0x3f800000, 0x00000000),
            (0x7f800000, 0x7fc00000, SCALE, 0x3f800000, 0x00000000),
        ] {
            let mut weave = WeaveProfile {
                pattern: WagaraWeave::Herringbone,
                scale: f32::from_bits(scale),
                contrast: f32::from_bits(contrast),
            };
            let row = format!("scale {scale:#010x}, contrast {contrast:#010x}");
            assert_eq!(weave.validate(), first, "{row}");
            for pass in 1..=2 {
                weave.clamp();
                assert_eq!(weave.validate(), Ok(()), "{row}, pass {pass}");
                assert_eq!(
                    weave.pattern,
                    WagaraWeave::Herringbone,
                    "{row}, pass {pass}"
                );
                assert_eq!(
                    (weave.scale.to_bits(), weave.contrast.to_bits()),
                    (scale_out, contrast_out),
                    "{row}, pass {pass}"
                );
            }
        }
    }
}
