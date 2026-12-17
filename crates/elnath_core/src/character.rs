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
            local_overlay: None,
        }
    }
}
impl CharacterProfile {
    pub fn parse(bytes: &[u8]) -> serde_json::Result<Self> {
        serde_json::from_slice(bytes)
    }
    pub fn clamp(&mut self) {
        self.body.clamp();
        self.springs.clamp();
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
}
