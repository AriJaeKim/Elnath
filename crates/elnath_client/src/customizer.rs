//! Local appearance editor. I/J/L and U leave camera and journal inputs alone.
//! `framing` moves the camera while the editor is open.
use crate::dialogue::Speech;
use crate::hud::{AQUA, INK, LIME, panel, row};
use bevy::prelude::*;
use elnath_core::CharacterProfile;
use std::path::Path;

pub fn load(file: Option<&Path>, overlay: Option<&Path>) -> Result<CharacterProfile, &'static str> {
    let mut profile = if let Some(path) = file {
        let bytes = std::fs::read(path).map_err(|_| "Cannot read profile")?;
        CharacterProfile::parse(&bytes).map_err(|_| "Invalid v1 character profile")?
    } else {
        CharacterProfile::default()
    };
    if let Some(path) = overlay {
        let path = path.canonicalize().map_err(|_| "Overlay unavailable")?;
        if !path.is_file() || path.ancestors().any(|p| p.join(".git").exists()) {
            return Err("Keep local overlays outside Git checkouts");
        }
        profile.local_overlay = Some(path);
    }
    Ok(profile)
}

#[derive(Resource, Default)]
pub struct Studio {
    pub profile: CharacterProfile,
    original: CharacterProfile,
    pub(crate) open: bool,
    row: usize,
    preset: u8,
    palette: u8,
}
impl Studio {
    pub fn new(profile: CharacterProfile) -> Self {
        Self {
            original: profile.clone(),
            profile,
            ..default()
        }
    }
    fn preset(&self, index: u8) -> CharacterProfile {
        if index == 0 {
            self.original.clone()
        } else {
            let mut p = CharacterProfile::from_seed(u64::from(index));
            p.local_overlay = self.original.local_overlay.clone();
            p
        }
    }
    fn adjust(&mut self, dir: i8) {
        let next = |n: u8| (n as i8 + dir).rem_euclid(9) as u8;
        let step = f32::from(dir) * 0.1;
        let p = &mut self.profile;
        match self.row {
            0 => {
                self.preset = next(self.preset);
                self.palette = self.preset;
                self.profile = self.preset(self.preset);
            }
            1 => {
                self.palette = next(self.palette);
                self.profile.palette = self.preset(self.palette).palette;
            }
            2 => p.body.height += step * 0.25,
            3 => p.body.shoulders += step,
            4 => p.body.hips += step,
            5 => p.body.waist += step,
            6 => p.body.chest += step,
            7 => p.body.limbs += step,
            8 => p.body.softness += step,
            9 => p.springs.stiffness += step,
            10 => p.springs.drag += step,
            11 => p.layers.jacket = !p.layers.jacket,
            12 => p.layers.scarf = !p.layers.scarf,
            13 => p.layers.headgear = !p.layers.headgear,
            _ => unreachable!(),
        }
        self.profile.clamp();
    }
    fn values(&self, speech: &Speech) -> [String; LABELS.len()] {
        let p = &self.profile;
        let b = p.body;
        let style = |i: u8| {
            if i == 0 {
                speech.label("studio-start")
            } else {
                format!("{i:02}")
            }
        };
        let pct = |n: f32| format!("{:.0}%", n * 100.);
        let layer = |on| speech.label(if on { "studio-on" } else { "studio-off" });
        [
            style(self.preset),
            style(self.palette),
            pct(b.height),
            pct(b.shoulders),
            pct(b.hips),
            pct(b.waist),
            pct(b.chest),
            pct(b.limbs),
            pct(b.softness),
            pct(p.springs.stiffness),
            pct(p.springs.drag),
            layer(p.layers.jacket),
            layer(p.layers.scarf),
            layer(p.layers.headgear),
        ]
    }
}

const LABELS: [&str; 14] = [
    "studio-preset",
    "studio-palette",
    "studio-height",
    "studio-shoulders",
    "studio-hips",
    "studio-waist",
    "studio-chest",
    "studio-limbs",
    "studio-softness",
    "studio-stiffness",
    "studio-drag",
    "studio-jacket",
    "studio-scarf",
    "studio-headgear",
];
#[derive(Component)]
pub struct Panel;
#[derive(Component)]
pub struct Row(usize);
#[derive(Component)]
pub struct Swatch(usize);

pub fn spawn(speech: Res<Speech>, mut commands: Commands) {
    commands
        .spawn((
            panel(366, 688, 16, px(16), Val::Auto, LIME),
            Panel,
            GlobalZIndex(50),
            Visibility::Hidden,
        ))
        .with_children(|parent| {
            parent.spawn(row(speech.label("studio-title"), 20., LIME, [17, 16], 332));
            parent.spawn(row(speech.label("studio-keys"), 14., AQUA, [18, 50], 331));
            for i in 0..5 {
                parent.spawn((
                    Node {
                        position_type: PositionType::Absolute,
                        left: px(19 + i * 65),
                        top: px(82),
                        width: px(60),
                        height: px(11),
                        ..default()
                    },
                    BackgroundColor(INK),
                    Swatch(i),
                ));
            }
            crate::framing::buttons(parent, &speech, 101);
            for i in 0..LABELS.len() {
                parent.spawn((
                    Node {
                        position_type: PositionType::Absolute,
                        left: px(16),
                        right: px(16),
                        top: px(139 + i * 38),
                        height: px(34),
                        padding: UiRect::axes(px(10), px(5)),
                        ..default()
                    },
                    Row(i),
                    BackgroundColor(INK),
                    Text::default(),
                    TextFont::from_font_size(17.),
                    TextColor(Color::WHITE),
                ));
            }
        });
}

pub fn edit(
    speech: Res<Speech>,
    keys: Res<ButtonInput<KeyCode>>,
    mut studio: ResMut<Studio>,
    mut panel: Single<&mut Visibility, With<Panel>>,
    mut rows: Query<(&Row, &mut Text, &mut TextColor, &mut BackgroundColor)>,
    mut swatches: Query<(&Swatch, &mut BackgroundColor), Without<Row>>,
) {
    use KeyCode::*;
    if keys.just_pressed(KeyK) {
        studio.open = !studio.open;
        **panel = if studio.open {
            Visibility::Inherited
        } else {
            Visibility::Hidden
        };
    }
    if !studio.open {
        return;
    }
    let axis = |minus, plus| i8::from(keys.just_pressed(plus)) - i8::from(keys.just_pressed(minus));
    let delta = axis(KeyU, KeyI);
    if delta != 0 {
        studio.row = (studio.row as i8 + delta).rem_euclid(LABELS.len() as i8) as usize;
    }
    let dir = axis(KeyJ, KeyL);
    if dir != 0 {
        studio.adjust(dir);
    }
    if !studio.is_changed() {
        return;
    }
    let values = studio.values(&speech);
    for (Row(i), mut text, mut color, mut bg) in &mut rows {
        let selected = studio.row == *i;
        bg.0 = if selected {
            LIME
        } else {
            Color::srgb_u8(36, 39, 55)
        };
        color.0 = if selected { INK } else { Color::WHITE };
        let marker = if selected { ">" } else { " " };
        let label = speech.label(LABELS[*i]);
        text.0 = format!("{marker}   {label:<12}  /   {:>5}", values[*i]);
    }
    let p = studio.profile.palette;
    for (Swatch(i), mut bg) in &mut swatches {
        let [r, g, b] = [p.hair, p.hair_highlight, p.iris, p.primary, p.secondary][*i];
        bg.0 = Color::srgb_u8(r, g, b);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn overlay_must_be_outside_git() {
        assert!(load(None, Some(Path::new("../../assets/avatars/traveler.vrm"))).is_err());
    }
    #[test]
    fn every_locale_keeps_the_columns_aligned() {
        for tag in ["en-US", "ja-JP"] {
            let speech = Speech::new(tag);
            for key in LABELS {
                let label = speech.label(key);
                assert!(label.chars().count() <= 12, "{tag} {label}");
            }
            for key in ["studio-start", "studio-on", "studio-off"] {
                let value = speech.label(key);
                assert!(value.chars().count() <= 5, "{tag} {value}");
            }
        }
    }
    #[test]
    fn all_rows_edit_and_start_restores_launch_profile() {
        let start = CharacterProfile::from_seed(81);
        let mut s = Studio::new(start.clone());
        for i in 0..LABELS.len() {
            s.row = i;
            s.adjust(1);
        }
        s.row = 0;
        s.adjust(-1);
        assert_eq!(s.profile, start);
    }
}
