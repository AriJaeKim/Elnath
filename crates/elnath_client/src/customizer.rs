//! Local appearance editor. I/J/L and U leave camera and journal inputs alone.
//! `framing` moves the camera while the editor is open.
use crate::dialogue::Speech;
use crate::hud::{AQUA, DIM_INK, DIM_SELECT_BG, DIM_SELECT_FG, INK, LIME, MUTED, panel, row};
use bevy::{gltf::GltfMaterialName, mesh::morph::MorphWeights, prelude::*};
use bevy_vrm1::prelude::{Initialized, SpringJointProps};
use elnath_core::{AnimePalette, CharacterProfile};
use std::{io::Read, path::Path};

/// Upper bound on a `--profile` JSON file. A v1 `CharacterProfile` is under 1 KiB.
pub(crate) const MAX_PROFILE_BYTES: usize = 64 * 1024;

fn read_profile_file(path: &Path) -> Result<CharacterProfile, &'static str> {
    let file = std::fs::File::open(path).map_err(|_| "Cannot read profile")?;
    let meta = file.metadata().map_err(|_| "Cannot read profile")?;
    if !meta.is_file() {
        return Err("Cannot read profile");
    }
    if meta.len() > MAX_PROFILE_BYTES as u64 {
        return Err("Profile file exceeds 64 KiB limit");
    }
    decode_profile(file)
}

fn decode_profile(reader: impl Read) -> Result<CharacterProfile, &'static str> {
    let mut bytes = Vec::new();
    reader
        .take(MAX_PROFILE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "Cannot read profile")?;
    if bytes.len() > MAX_PROFILE_BYTES {
        return Err("Profile file exceeds 64 KiB limit");
    }
    CharacterProfile::parse(&bytes).map_err(|_| "Invalid v1 character profile")
}

pub fn load(file: Option<&Path>, overlay: Option<&Path>) -> Result<CharacterProfile, &'static str> {
    let mut profile = if let Some(path) = file {
        read_profile_file(path)?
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

const ALL_ACTIVE: [bool; LABELS.len()] = [true; LABELS.len()];
/// Non-Aster default before VRM initialization settles: Preset, Palette,
/// Height, Stiffness and Drag apply; Aster-only morphs and layers do not.
const CUSTOM_DEFAULT_ACTIVE: [bool; LABELS.len()] = [
    true,  // Preset
    true,  // Palette
    true,  // Height
    false, // Shoulders
    false, // Hips
    false, // Waist
    false, // Chest
    false, // Limbs
    false, // Softness
    true,  // Stiffness
    true,  // Drag
    false, // Jacket
    false, // Scarf
    false, // Headgear
];

#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct RigCaps<'w, 's> {
    wardrobe: Option<Res<'w, crate::avatar::Wardrobe>>,
    meshes: Option<Res<'w, Assets<Mesh>>>,
    rigs: Query<
        'w,
        's,
        (Entity, Has<crate::silk::Aster>, Has<Initialized>),
        With<crate::avatar::PlayerRig>,
    >,
    children: Query<'w, 's, &'static Children>,
    parts: Query<
        'w,
        's,
        (
            Option<&'static GltfMaterialName>,
            Option<&'static MorphWeights>,
            Has<SpringJointProps>,
        ),
    >,
}

impl RigCaps<'_, '_> {
    fn key(&self) -> Option<(Entity, bool, bool)> {
        self.rigs.iter().next()
    }

    fn wardrobe_changed(&self) -> bool {
        self.wardrobe.as_ref().is_some_and(|w| w.is_changed())
    }

    fn active_rows(&self) -> [bool; LABELS.len()] {
        if let Some((root, is_aster, initialized)) = self.rigs.iter().next() {
            if is_aster {
                return ALL_ACTIVE;
            }
            if !initialized {
                return CUSTOM_DEFAULT_ACTIVE;
            }
            let mut caps = [false; LABELS.len()];
            // Preset and root Height scale apply to every VRM rig.
            caps[0] = true;
            caps[2] = true;
            let default_palette = AnimePalette::default();
            for entity in self.children.iter_descendants(root) {
                let Ok((mat_name, morphs, has_spring)) = self.parts.get(entity) else {
                    continue;
                };
                if has_spring {
                    caps[9] = true;
                    caps[10] = true;
                }
                if let Some(weights) = morphs
                    && let Some(meshes) = self.meshes.as_deref()
                    && let Some(names) = weights
                        .first_mesh()
                        .and_then(|h| meshes.get(h))
                        .and_then(|m| m.try_morph_target_names().ok().flatten())
                {
                    for name in names {
                        match name.as_str() {
                            "shoulders" => caps[3] = true,
                            "hips" => caps[4] = true,
                            "waist" => caps[5] = true,
                            "chest" => caps[6] = true,
                            "limbs" => caps[7] = true,
                            "softness" => caps[8] = true,
                            _ => {}
                        }
                    }
                }
                if let Some(mat_name) = mat_name {
                    let raw = mat_name.0.as_str();
                    let group = raw.split_once('.').map_or(raw, |(g, _)| g);
                    match group {
                        "jacket" | "outerwear" => caps[11] = true,
                        "scarf" | "accessories" => caps[12] = true,
                        "headgear" => caps[13] = true,
                        _ => {}
                    }
                    if crate::fitting::colors(crate::silk::paint_name(raw), default_palette)
                        .is_some()
                    {
                        caps[1] = true;
                    }
                }
            }
            return caps;
        }
        if let Some(wardrobe) = self.wardrobe.as_deref() {
            if wardrobe.player_is_aster() {
                return ALL_ACTIVE;
            }
            if wardrobe.player_path().is_some() {
                return CUSTOM_DEFAULT_ACTIVE;
            }
        }
        ALL_ACTIVE
    }
}

#[derive(Default)]
pub(crate) struct EditCache {
    rig: Option<(Entity, bool, bool)>,
    caps: Option<[bool; LABELS.len()]>,
    populated: bool,
}

pub fn edit(
    (speech, keys): (Res<Speech>, Res<ButtonInput<KeyCode>>),
    mut studio: ResMut<Studio>,
    rig_caps: RigCaps,
    mut cache: Local<EditCache>,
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
    let rig_key = rig_caps.key();
    let caps_changed =
        if cache.caps.is_none() || cache.rig != rig_key || rig_caps.wardrobe_changed() {
            let next = rig_caps.active_rows();
            cache.rig = rig_key;
            let changed = cache.caps != Some(next);
            cache.caps = Some(next);
            changed
        } else {
            false
        };
    let caps = cache.caps.unwrap_or(ALL_ACTIVE);

    let axis = |minus, plus| i8::from(keys.just_pressed(plus)) - i8::from(keys.just_pressed(minus));
    let delta = axis(KeyU, KeyI);
    if delta != 0 {
        studio.row = (studio.row as i8 + delta).rem_euclid(LABELS.len() as i8) as usize;
    }
    let dir = axis(KeyJ, KeyL);
    if dir != 0 && caps[studio.row] {
        studio.adjust(dir);
    }
    if !studio.is_changed() && !caps_changed && !speech.is_changed() && cache.populated {
        return;
    }
    cache.populated = true;
    let values = studio.values(&speech);
    for (Row(i), mut text, mut color, mut bg) in &mut rows {
        let selected = studio.row == *i;
        let active = caps[*i];
        bg.0 = match (active, selected) {
            (true, true) => LIME,
            (true, false) => Color::srgb_u8(36, 39, 55),
            (false, true) => DIM_SELECT_BG,
            (false, false) => DIM_INK,
        };
        color.0 = match (active, selected) {
            (true, true) => INK,
            (true, false) => Color::WHITE,
            (false, true) => DIM_SELECT_FG,
            (false, false) => MUTED,
        };
        let marker = if selected { ">" } else { " " };
        let label = speech.label(LABELS[*i]);
        text.0 = if active {
            format!("{marker}   {label:<12}  /   {:>5}", values[*i])
        } else {
            format!("{marker}   {label:<12}  -   {:>5}", "N/A")
        };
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
    #[test]
    fn profile_read_is_bounded_at_64_kib() {
        let mut bytes = br#"{"version":1}"#.to_vec();
        bytes.resize(MAX_PROFILE_BYTES, b' ');
        assert!(decode_profile(bytes.as_slice()).is_ok());

        // One byte over the limit must fail without reading the whole stream.
        bytes.extend_from_slice(b"  ");
        let mut reader = bytes.as_slice();
        assert_eq!(
            decode_profile(&mut reader),
            Err("Profile file exceeds 64 KiB limit")
        );
        assert_eq!(reader.len(), 1);

        let dir = std::env::temp_dir().join(format!("elnath-profile-cap-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert!(load(Some(&dir), None).is_err());

        let exact = dir.join("exact.json");
        std::fs::write(&exact, &bytes[..MAX_PROFILE_BYTES]).unwrap();
        assert!(load(Some(&exact), None).is_ok());

        let oversized = dir.join("oversized.json");
        std::fs::write(&oversized, &bytes).unwrap();
        assert_eq!(
            load(Some(&oversized), None),
            Err("Profile file exceeds 64 KiB limit")
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
    #[test]
    fn inactive_rows_are_dimmed_for_yura_and_active_for_aster_and_partial_rigs() {
        let setup_app = || {
            let mut app = App::new();
            app.init_resource::<ButtonInput<KeyCode>>()
                .init_resource::<Speech>()
                .init_resource::<Assets<Mesh>>()
                .init_resource::<Studio>()
                .add_systems(Startup, spawn)
                .add_systems(Update, edit);
            app.world_mut().resource_mut::<Studio>().open = true;
            app
        };

        let read_rows = |app: &mut App| -> Vec<(usize, String, Color, Color)> {
            let world = app.world_mut();
            let mut rows: Vec<_> = world
                .query::<(&Row, &Text, &TextColor, &BackgroundColor)>()
                .iter(world)
                .map(|(Row(i), t, c, bg)| (*i, t.0.clone(), c.0, bg.0))
                .collect();
            rows.sort_by_key(|r| r.0);
            rows
        };

        // 1. Aster rig: all 14 rows are active and bright.
        let mut aster = setup_app();
        aster
            .world_mut()
            .spawn((crate::avatar::PlayerRig, crate::silk::Aster, Initialized));
        aster.update();
        for (i, text, color, bg) in read_rows(&mut aster) {
            assert!(text.contains('/'), "Aster row {i} should be active: {text}");
            assert!(!text.contains("N/A"), "Aster row {i}: {text}");
            if i == 0 {
                assert_eq!((color, bg), (INK, LIME));
            } else {
                assert_eq!(color, Color::WHITE);
            }
        }

        // 2. Yura-like initialized rig: skin/hair materials + springs, no body morphs or layers.
        let mut yura = setup_app();
        let root = yura
            .world_mut()
            .spawn((crate::avatar::PlayerRig, Initialized))
            .id();
        yura.world_mut().spawn((
            ChildOf(root),
            GltfMaterialName("CS.face".into()),
            SpringJointProps::default(),
        ));
        yura.update();
        let yura_rows = read_rows(&mut yura);
        for (i, text, color, bg) in &yura_rows {
            let expected_active = matches!(i, 0 | 1 | 2 | 9 | 10);
            assert_eq!(
                !text.contains("N/A"),
                expected_active,
                "Yura row {i}: {text}"
            );
            if !expected_active {
                assert_eq!((*color, *bg), (MUTED, DIM_INK), "Yura inactive row {i}");
            }
        }
        // Selecting an inactive row shows muted highlight and ignores J/L edits.
        yura.world_mut().resource_mut::<Studio>().row = 3; // Shoulders
        let before_profile = yura.world().resource::<Studio>().profile.clone();
        yura.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .press(KeyCode::KeyL);
        yura.update();
        assert_eq!(yura.world().resource::<Studio>().profile, before_profile);
        let shoulders = &read_rows(&mut yura)[3];
        assert_eq!((shoulders.2, shoulders.3), (DIM_SELECT_FG, DIM_SELECT_BG));
        assert!(shoulders.1.contains("N/A"));

        // 3. Partial custom rig: only chest morph + jacket layer, no springs.
        let mut partial = setup_app();
        let mesh = partial.world_mut().resource_mut::<Assets<Mesh>>().add(
            Mesh::from(Cuboid::default())
                .with_morph_target_names(vec!["chest".into(), "blink".into()]),
        );
        let root = partial
            .world_mut()
            .spawn((crate::avatar::PlayerRig, Initialized))
            .id();
        partial.world_mut().spawn((
            ChildOf(root),
            GltfMaterialName("jacket.primary".into()),
            MorphWeights::new(vec![0., 0.], Some(mesh)).unwrap(),
        ));
        partial.update();
        for (i, text, ..) in read_rows(&mut partial) {
            let expected_active = matches!(i, 0 | 1 | 2 | 6 | 11);
            assert_eq!(
                !text.contains("N/A"),
                expected_active,
                "Partial rig row {i}: {text}"
            );
        }
    }
}
