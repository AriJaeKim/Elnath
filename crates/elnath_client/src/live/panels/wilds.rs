//! Read-only wilds ecology/wildlife HUD panel and solo low-poly wildlife
//! placeholders. Mirrors `stamina.rs` structure; presentation-only with zero
//! replay impact and zero steady-state heap allocations in `refresh`.
use crate::{
    RegionVisual,
    dialogue::{Speech, tr},
    hud,
    live::{Motion, RegionJournal},
};
use bevy::{ecs::change_detection::Tick, prelude::*};
use elnath_core::RegionId;
use elnath_sim::{
    ecology::{AbundanceTier, BiomeKind, CAPACITY_BP, RegionEcology},
    pve::{WildSpecies, WildlifeState},
};
use std::fmt::Write as _;

const TRACK_PX: i32 = 346;
/// Warm coral for scarce flora; matches `stamina.rs` WCAG 2.1 AA palette.
const SCARCE: Color = Color::srgb_u8(255, 142, 110);
/// Opaque dark slate recess for the flora bar track.
const TRACK: Color = Color::srgb_u8(44, 48, 64);
/// Resting alpha matching `stamina.rs` WCAG 2.1 AA bounds.
const RESTING_ALPHA: f32 = 0.72;
const PLACEHOLDER_A: &str = "\u{001f}";
const PLACEHOLDER_B: &str = "\u{001e}";
const PLACEHOLDER_C: &str = "\u{001d}";

#[derive(Component)]
struct Panel;
#[derive(Component)]
struct Fill;
#[derive(Component)]
enum Line {
    Header,
    Ecology,
}

#[derive(Component)]
struct WildlifeActor {
    id: u32,
    tint: u8,
}

#[derive(Component)]
struct WildlifeBodyPart;

pub(crate) fn register(app: &mut App) {
    if crate::qa::staged(app.world()) {
        return;
    }
    app.add_systems(Startup, spawn)
        .add_systems(Update, (refresh, sync_wildlife_meshes));
}

fn spawn(mut commands: Commands) {
    // Between the clock event badge and Craft at 720 px, hidden at living_rev == 0.
    commands
        .spawn((
            Panel,
            // Another unnamed panel has the same shape, and `introspect` would order
            // the two by spawn order, which varies between runs.
            Name::new("Wilds panel"),
            hud::panel(368, 58, 452, Val::Auto, px(32), hud::AQUA),
            Visibility::Hidden,
        ))
        .with_children(|p| {
            p.spawn((hud::row("", 14., Color::WHITE, [10, 4], 346), Line::Header));
            p.spawn((hud::row("", 13., hud::LIME, [10, 23], 346), Line::Ecology));
            p.spawn((
                Node {
                    position_type: PositionType::Absolute,
                    left: px(10),
                    top: px(43),
                    width: px(TRACK_PX),
                    height: px(7),
                    ..default()
                },
                BackgroundColor(TRACK),
            ))
            .with_child((
                Fill,
                Node {
                    height: percent(100),
                    ..default()
                },
                BackgroundColor(hud::LIME),
            ));
        });
}

fn bar_tone(tier: AbundanceTier, active: u8) -> Color {
    let base = match tier {
        AbundanceTier::Lush | AbundanceTier::Healthy => hud::LIME,
        AbundanceTier::Sparse => hud::AQUA,
        AbundanceTier::Scarce => SCARCE,
    };
    base.with_alpha(if active > 0 { 1.0 } else { RESTING_ALPHA })
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct WildsKey {
    biome: BiomeKind,
    total: u8,
    active: u8,
    flora_bp: u16,
    flora: AbundanceTier,
    prey: AbundanceTier,
    predator: AbundanceTier,
}

#[derive(Default)]
struct RefreshCache {
    speech_tick: Option<Tick>,
    title: String,
    biomes: [String; 4],
    tiers: [String; 4],
    count_parts: Option<(String, String, String)>,
    ecology_parts: Option<(String, String, String, String)>,
    last_key: Option<WildsKey>,
    /// Undisturbed stocks of the last biome shown. They depend on the biome
    /// alone, so the day they were settled for is irrelevant here.
    undisturbed: Option<(BiomeKind, RegionEcology)>,
}

impl RefreshCache {
    fn reload(&mut self, speech: &Speech, tick: Tick) {
        self.title = speech.label("wilds-panel-title");
        self.biomes = [
            speech.label("wilds-biome-meadow"),
            speech.label("wilds-biome-highland"),
            speech.label("wilds-biome-riverside"),
            speech.label("wilds-biome-coastal"),
        ];
        self.tiers = [
            speech.label("wilds-tier-scarce"),
            speech.label("wilds-tier-sparse"),
            speech.label("wilds-tier-healthy"),
            speech.label("wilds-tier-lush"),
        ];
        let count_tpl = tr!(
            speech,
            "wilds-count",
            count = PLACEHOLDER_A,
            active = PLACEHOLDER_B
        );
        self.count_parts = split2(&count_tpl, PLACEHOLDER_A, PLACEHOLDER_B);
        let eco_tpl = tr!(
            speech,
            "wilds-ecology",
            flora = PLACEHOLDER_A,
            prey = PLACEHOLDER_B,
            predator = PLACEHOLDER_C
        );
        self.ecology_parts = split3(&eco_tpl, PLACEHOLDER_A, PLACEHOLDER_B, PLACEHOLDER_C);
        self.speech_tick = Some(tick);
    }

    fn undisturbed(&mut self, biome: BiomeKind) -> RegionEcology {
        match self.undisturbed {
            Some((cached, ecology)) if cached == biome => ecology,
            _ => {
                let ecology = RegionEcology::at_carrying_capacity(biome, 0);
                self.undisturbed = Some((biome, ecology));
                ecology
            }
        }
    }

    fn biome_label(&self, biome: BiomeKind) -> &str {
        match biome {
            BiomeKind::MeadowValley => &self.biomes[0],
            BiomeKind::HighlandPine => &self.biomes[1],
            BiomeKind::RiversideStone => &self.biomes[2],
            BiomeKind::CoastalMist => &self.biomes[3],
        }
    }

    fn tier_label(&self, tier: AbundanceTier) -> &str {
        match tier {
            AbundanceTier::Scarce => &self.tiers[0],
            AbundanceTier::Sparse => &self.tiers[1],
            AbundanceTier::Healthy => &self.tiers[2],
            AbundanceTier::Lush => &self.tiers[3],
        }
    }
}

fn split2(s: &str, a: &str, b: &str) -> Option<(String, String, String)> {
    let (p0, rest) = s.split_once(a)?;
    let (p1, p2) = rest.split_once(b)?;
    Some((p0.to_owned(), p1.to_owned(), p2.to_owned()))
}

fn split3(s: &str, a: &str, b: &str, c: &str) -> Option<(String, String, String, String)> {
    let (p0, rest) = s.split_once(a)?;
    let (p1, rest) = rest.split_once(b)?;
    let (p2, p3) = rest.split_once(c)?;
    Some((p0.to_owned(), p1.to_owned(), p2.to_owned(), p3.to_owned()))
}

fn reserve_at_least(buf: &mut String, min_cap: usize) {
    if buf.capacity() < min_cap {
        buf.reserve(min_cap - buf.len());
    }
}

#[allow(clippy::too_many_arguments)]
fn refresh(
    journal: Option<Res<RegionJournal>>,
    studio: Option<Res<crate::customizer::Studio>>,
    speech: Res<Speech>,
    mut cache: Local<RefreshCache>,
    mut panel: Single<&mut Visibility, With<Panel>>,
    fill: Single<(&mut Node, &mut BackgroundColor), With<Fill>>,
    added: Query<(), Added<Line>>,
    mut lines: Query<(&Line, &mut Text)>,
) {
    let hidden = studio.as_deref().is_some_and(|s| s.open);
    let Some(journal) = journal else {
        panel.set_if_neq(Visibility::Hidden);
        return;
    };
    let sim = journal.sim();
    if sim.living_rev() == 0 {
        panel.set_if_neq(Visibility::Hidden);
        return;
    }
    panel.set_if_neq(if hidden {
        Visibility::Hidden
    } else {
        Visibility::Inherited
    });

    let biome = sim.wilds_biome();
    let ecology = sim
        .wilds_ecology()
        .unwrap_or_else(|| cache.undisturbed(biome));
    let pack = sim.wilds_pack();
    let total = pack.len() as u8;
    let mut active = 0u8;
    for i in 0..pack.len() {
        if let Some(member) = pack.member(i)
            && member.delta.state != WildlifeState::Calm
        {
            active = active.saturating_add(1);
        }
    }
    let bio = ecology.bioindicators(biome);
    let key = WildsKey {
        biome,
        total,
        active,
        flora_bp: ecology.flora_bp,
        flora: bio.flora,
        prey: bio.prey,
        predator: bio.predator,
    };

    let (mut node, mut color) = fill.into_inner();
    let width = percent(100. * f32::from(key.flora_bp) / f32::from(CAPACITY_BP));
    if node.width != width {
        node.width = width;
    }
    color.set_if_neq(BackgroundColor(bar_tone(key.flora, key.active)));

    let speech_tick = Some(speech.last_changed());
    let locale_changed = cache.speech_tick != speech_tick;
    if locale_changed {
        cache.reload(&speech, speech.last_changed());
    }
    let has_added = !added.is_empty();
    if !locale_changed && !has_added && cache.last_key == Some(key) {
        return;
    }

    for (line, mut text) in &mut lines {
        match line {
            Line::Header => {
                let biome_str = cache.biome_label(key.biome);
                if let Some((p0, p1, p2)) = &cache.count_parts {
                    let cap = cache.title.len()
                        + 3
                        + biome_str.len()
                        + 3
                        + p0.len()
                        + 3
                        + p1.len()
                        + 3
                        + p2.len();
                    reserve_at_least(&mut text.0, cap);
                    text.0.clear();
                    let _ = write!(
                        &mut text.0,
                        "{} / {} / {p0}{}{p1}{}{p2}",
                        cache.title, biome_str, key.total, key.active
                    );
                } else {
                    let count = tr!(
                        speech,
                        "wilds-count",
                        count = key.total,
                        active = key.active
                    );
                    text.0 = format!("{} / {} / {count}", cache.title, biome_str);
                }
            }
            Line::Ecology => {
                let flora_s = cache.tier_label(key.flora);
                let prey_s = cache.tier_label(key.prey);
                let pred_s = cache.tier_label(key.predator);
                if let Some((p0, p1, p2, p3)) = &cache.ecology_parts {
                    let cap = p0.len()
                        + flora_s.len()
                        + p1.len()
                        + prey_s.len()
                        + p2.len()
                        + pred_s.len()
                        + p3.len();
                    reserve_at_least(&mut text.0, cap);
                    text.0.clear();
                    let _ = write!(&mut text.0, "{p0}{flora_s}{p1}{prey_s}{p2}{pred_s}{p3}");
                } else {
                    text.0 = tr!(
                        speech,
                        "wilds-ecology",
                        flora = flora_s,
                        prey = prey_s,
                        predator = pred_s
                    );
                }
            }
        }
    }
    cache.last_key = Some(key);
}

struct WildlifeMeshCache {
    quadruped_body: Handle<Mesh>,
    quadruped_head: Handle<Mesh>,
    small_body: Handle<Mesh>,
    small_head: Handle<Mesh>,
    bird_body: Handle<Mesh>,
    bird_head: Handle<Mesh>,
    materials: [Handle<StandardMaterial>; 3],
}

impl WildlifeMeshCache {
    fn new(meshes: &mut Assets<Mesh>, materials: &mut Assets<StandardMaterial>) -> Self {
        let mut matte = |color: Color| {
            materials.add(StandardMaterial {
                base_color: color,
                perceptual_roughness: 0.88,
                metallic: 0.0,
                ..default()
            })
        };
        Self {
            quadruped_body: meshes.add(Capsule3d::new(0.24, 0.56)),
            quadruped_head: meshes.add(Cuboid::new(0.22, 0.20, 0.28)),
            small_body: meshes.add(Capsule3d::new(0.14, 0.24)),
            small_head: meshes.add(Cuboid::new(0.14, 0.14, 0.18)),
            bird_body: meshes.add(Capsule3d::new(0.16, 0.42)),
            bird_head: meshes.add(Cuboid::new(0.12, 0.14, 0.24)),
            materials: [
                // Calm: natural matte clay stone/ochre.
                matte(Color::srgb_u8(178, 152, 122)),
                // Alert / Warning: warm amber highlight.
                matte(Color::srgb_u8(232, 184, 92)),
                // Flee / Charge / Recover: vivid coral accent.
                matte(Color::srgb_u8(224, 114, 92)),
            ],
        }
    }

    fn parts(&self, species: WildSpecies) -> (Handle<Mesh>, Handle<Mesh>, Transform, Transform) {
        match species {
            WildSpecies::Hare => (
                self.small_body.clone(),
                self.small_head.clone(),
                Transform::from_xyz(0.0, 0.24, 0.0)
                    .with_rotation(Quat::from_rotation_x(std::f32::consts::FRAC_PI_2)),
                Transform::from_xyz(0.0, 0.34, 0.22),
            ),
            WildSpecies::Heron => (
                self.bird_body.clone(),
                self.bird_head.clone(),
                Transform::from_xyz(0.0, 0.52, 0.0),
                Transform::from_xyz(0.0, 0.88, 0.14),
            ),
            WildSpecies::Deer | WildSpecies::Boar | WildSpecies::Stag | WildSpecies::Wolf => (
                self.quadruped_body.clone(),
                self.quadruped_head.clone(),
                Transform::from_xyz(0.0, 0.52, 0.0)
                    .with_rotation(Quat::from_rotation_x(std::f32::consts::FRAC_PI_2)),
                Transform::from_xyz(0.0, 0.72, 0.44),
            ),
        }
    }
}

const fn state_tint(state: WildlifeState) -> u8 {
    match state {
        WildlifeState::Calm => 0,
        WildlifeState::Alert | WildlifeState::Warning => 1,
        WildlifeState::Flee | WildlifeState::Charge | WildlifeState::Recover => 2,
    }
}

#[derive(Default)]
struct MeshSyncState {
    region: Option<RegionId>,
    last_tick: Option<u64>,
    last_rev: u8,
}

/// Presentation-only low-poly wildlife placeholders for solo sessions.
/// Never mutates simulation state or submits intents.
#[allow(clippy::too_many_arguments)]
fn sync_wildlife_meshes(
    mut commands: Commands,
    journal: Option<Res<RegionJournal>>,
    meshes: Option<ResMut<Assets<Mesh>>>,
    materials: Option<ResMut<Assets<StandardMaterial>>>,
    mut assets: Local<Option<WildlifeMeshCache>>,
    mut sync: Local<MeshSyncState>,
    mut existing: Query<(Entity, &mut WildlifeActor, &mut Transform, &Children)>,
    mut parts: Query<&mut MeshMaterial3d<StandardMaterial>, With<WildlifeBodyPart>>,
) {
    let (Some(journal), Some(mut meshes), Some(mut materials)) = (journal, meshes, materials)
    else {
        for (entity, ..) in &existing {
            commands.entity(entity).despawn();
        }
        sync.region = None;
        sync.last_tick = None;
        sync.last_rev = 0;
        return;
    };

    let sim = journal.sim();
    let rev = sim.living_rev();
    let region = journal.region();
    let tick = sim.tick();

    if rev == 0 {
        if sync.last_rev != 0 || !existing.is_empty() {
            for (entity, ..) in &existing {
                commands.entity(entity).despawn();
            }
            sync.region = Some(region);
            sync.last_tick = Some(tick);
            sync.last_rev = 0;
        }
        return;
    }

    let region_changed = sync.region != Some(region) || sync.last_rev != rev;
    if !region_changed && sync.last_tick == Some(tick) && !existing.is_empty() {
        return;
    }

    let cache = assets.get_or_insert_with(|| WildlifeMeshCache::new(&mut meshes, &mut materials));
    let creatures = sim.wilds_creatures();

    // An in-place reload despawns every `RegionVisual` without changing region.
    if region_changed || (existing.is_empty() && !creatures.is_empty()) {
        for (entity, ..) in &existing {
            commands.entity(entity).despawn();
        }
        for creature in &creatures {
            let tint = state_tint(creature.member.delta.state);
            let mat = cache.materials[usize::from(tint)].clone();
            let (body_mesh, head_mesh, body_tf, head_tf) = cache.parts(creature.species);
            let feet = Motion::feet(creature.position);
            commands
                .spawn((
                    RegionVisual,
                    WildlifeActor {
                        id: creature.id,
                        tint,
                    },
                    Name::new(format!("Wildlife {} ({:?})", creature.id, creature.species)),
                    Transform::from_translation(feet),
                    Visibility::default(),
                ))
                .with_children(|parent| {
                    parent.spawn((
                        WildlifeBodyPart,
                        Mesh3d(body_mesh),
                        MeshMaterial3d(mat.clone()),
                        body_tf,
                    ));
                    parent.spawn((
                        WildlifeBodyPart,
                        Mesh3d(head_mesh),
                        MeshMaterial3d(mat),
                        head_tf,
                    ));
                });
        }
        sync.region = Some(region);
        sync.last_tick = Some(tick);
        sync.last_rev = rev;
        return;
    }

    // Update existing placeholders in place without respawning.
    for (_, mut actor, mut transform, children) in &mut existing {
        let Some(creature) = creatures.iter().find(|c| c.id == actor.id) else {
            continue;
        };
        let next_pos = Motion::feet(creature.position);
        let travel = next_pos - transform.translation;
        if travel.xz().length_squared() > 1e-6 {
            transform.rotation = Quat::from_rotation_y(travel.x.atan2(travel.z));
        }
        transform.translation = next_pos;

        let tint = state_tint(creature.member.delta.state);
        if actor.tint != tint {
            actor.tint = tint;
            let mat = cache.materials[usize::from(tint)].clone();
            for child in children.iter() {
                if let Ok(mut mesh_mat) = parts.get_mut(child) {
                    mesh_mat.0 = mat.clone();
                }
            }
        }
    }
    sync.last_tick = Some(tick);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hud::tests::{
        wcag_composite_linear, wcag_composite_srgb, wcag_contrast_ratio, wcag_contrast_rgb,
    };
    use elnath_sim::{Atlas, RegionIntent, TICKS_PER_SECOND};

    /// Build a solo `Atlas` whose `[0, 0]` region has `living_rev = 1`.
    fn living_atlas() -> Atlas {
        let mut atlas = Atlas::new(crate::REGION.seed, 1, elnath_worldgen::generate).unwrap();
        for _ in 0..TICKS_PER_SECOND {
            atlas.step(&[RegionIntent::Move([0; 3])]).unwrap();
        }
        atlas.enable_living();
        atlas
    }

    #[test]
    fn wildlife_craft_and_combat_fit_together_on_a_crowded_hud() {
        use super::super::{combat, craft};
        use bevy::{ecs::system::RunSystemOnce, ui::UiGlobalTransform};

        for tag in ["en-US", "ja-JP"] {
            let mut app = hud::tests::layout(Speech::new(tag));
            hud::tests::crowd(&mut app);
            let world = app.world_mut();
            // Keep the clearing readout visible while rendering an active forge.
            // Refresh each once so sanctuary rules cannot hide a layout collision.
            let combat = combat::tests::spawn_at_clearing(world);
            let craft = craft::tests::spawn_at_forge(world);
            world.run_system_once(spawn).unwrap();
            world.run_system_once(refresh).unwrap();
            let wilds = world
                .query_filtered::<Entity, With<Panel>>()
                .single(world)
                .unwrap();
            hud::tests::placed(&mut app);

            let world = app.world_mut();
            let mut boxes = world.query::<(
                Entity,
                &ComputedNode,
                &UiGlobalTransform,
                &InheritedVisibility,
                Option<&ChildOf>,
                Option<&hud::Field>,
            )>();
            for panel in [wilds, craft, combat] {
                let (_, node, at, shown, ..) = boxes.get(world, panel).unwrap();
                let area = Rect::from_center_size(at.translation, node.size);
                assert!(shown.get() && !area.is_empty(), "{tag} {panel} {area:?}");
                for (other, node, at, visible, parent, field) in boxes.iter(world) {
                    // The clock event and resident memories extend past their parents.
                    if other == panel
                        || !visible.get()
                        || (parent.is_some()
                            && !matches!(field, Some(hud::Field::Event | hud::Field::Memories)))
                    {
                        continue;
                    }
                    let rect = Rect::from_center_size(at.translation, node.size);
                    assert!(
                        area.intersect(rect).is_empty(),
                        "{tag} {area:?} overlaps {rect:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn rev_0_hides_panel_and_spawns_no_wildlife_meshes() {
        let atlas = Atlas::new(crate::REGION.seed, 1, elnath_worldgen::generate).unwrap();
        let digest_before = atlas.digest().unwrap();
        let mut world = World::new();
        world.insert_resource(RegionJournal::new(atlas));
        world.insert_resource(Speech::new("en-US"));
        world.init_resource::<Assets<Mesh>>();
        world.init_resource::<Assets<StandardMaterial>>();

        let mut startup = Schedule::default();
        startup.add_systems(spawn);
        startup.run(&mut world);

        let mut update = Schedule::default();
        update.add_systems((refresh, sync_wildlife_meshes));
        update.run(&mut world);

        let vis = *world
            .query_filtered::<&Visibility, With<Panel>>()
            .single(&world)
            .unwrap();
        assert_eq!(vis, Visibility::Hidden);
        assert_eq!(world.query::<&WildlifeActor>().iter(&world).count(), 0);
        assert_eq!(
            world.resource::<RegionJournal>().as_ref().digest().unwrap(),
            digest_before
        );
    }

    #[test]
    fn rev_1_shows_localized_summary_and_low_poly_placeholders() {
        let atlas = living_atlas();
        let expected_count = atlas.region([0, 0]).unwrap().wilds_creatures().len();
        assert!(expected_count > 0, "expected wildlife in living region");
        let digest_before = atlas.digest().unwrap();

        let mut world = World::new();
        world.insert_resource(RegionJournal::new(atlas));
        world.insert_resource(Speech::new("en-US"));
        world.init_resource::<Assets<Mesh>>();
        world.init_resource::<Assets<StandardMaterial>>();

        let mut startup = Schedule::default();
        startup.add_systems(spawn);
        startup.run(&mut world);

        let mut update = Schedule::default();
        update.add_systems((refresh, sync_wildlife_meshes));
        update.run(&mut world);

        let vis = *world
            .query_filtered::<&Visibility, With<Panel>>()
            .single(&world)
            .unwrap();
        assert_eq!(vis, Visibility::Inherited);
        assert_eq!(
            world.query::<&WildlifeActor>().iter(&world).count(),
            expected_count
        );

        let mut en_lines = Vec::new();
        for (_, text) in world.query::<(&Line, &Text)>().iter(&world) {
            assert!(!text.0.is_empty());
            assert!(
                !text.0.contains('{') && !text.0.contains('}'),
                "unresolved Fluent key or variable: {}",
                text.0
            );
            en_lines.push(text.0.clone());
        }
        assert!(en_lines.iter().any(|s| s.contains("WILDS")));
        assert!(en_lines.iter().any(|s| s.contains("FLORA")));

        // Switch locale to ja-JP and verify localized Romaji parity.
        world.insert_resource(Speech::new("ja-JP"));
        update.run(&mut world);
        let mut ja_lines = Vec::new();
        for (_, text) in world.query::<(&Line, &Text)>().iter(&world) {
            assert!(
                !text.0.contains('{') && !text.0.contains('}'),
                "unresolved ja-JP Fluent key: {}",
                text.0
            );
            ja_lines.push(text.0.clone());
        }
        assert!(ja_lines.iter().any(|s| s.contains("YASEICHI")));
        assert!(ja_lines.iter().any(|s| s.contains("SHOKUSEI")));

        // Presentation-only: zero replay digest impact.
        assert_eq!(
            world.resource::<RegionJournal>().as_ref().digest().unwrap(),
            digest_before
        );
    }

    #[test]
    fn placeholders_return_after_an_in_place_reload() {
        let mut world = World::new();
        world.insert_resource(RegionJournal::new(living_atlas()));
        world.init_resource::<Assets<Mesh>>();
        world.init_resource::<Assets<StandardMaterial>>();
        let mut update = Schedule::default();
        update.add_systems(sync_wildlife_meshes);
        update.run(&mut world);
        let mut visuals = world.query_filtered::<Entity, With<RegionVisual>>();
        let before: Vec<_> = visuals.iter(&world).collect();
        assert!(!before.is_empty());

        // A reload drops the region's visuals while region, rev and tick stay put.
        for &entity in &before {
            world.despawn(entity);
        }
        update.run(&mut world);
        let after: Vec<_> = visuals.iter(&world).collect();
        assert_eq!(after.len(), before.len());

        // Nothing respawns once they are back.
        update.run(&mut world);
        assert_eq!(visuals.iter(&world).collect::<Vec<_>>(), after);
    }

    #[test]
    fn cached_undisturbed_ecology_matches_the_simulation() {
        let atlas = living_atlas();
        let sim = atlas.region([0, 0]).unwrap();
        assert_eq!(sim.wilds_ecology(), None);
        let expected = sim.wilds_effective_ecology().unwrap();
        let biome = sim.wilds_biome();
        let mut cache = RefreshCache::default();
        for _ in 0..2 {
            let cached = cache.undisturbed(biome);
            assert_eq!(cached.flora_bp, expected.flora_bp);
            assert_eq!(cached.bioindicators(biome), expected.bioindicators(biome));
        }
        // Another biome replaces the entry instead of reusing it.
        for other in [BiomeKind::HighlandPine, BiomeKind::CoastalMist] {
            assert_eq!(
                cache.undisturbed(other),
                RegionEcology::at_carrying_capacity(other, 0)
            );
        }
    }

    #[test]
    fn steady_state_wilds_refresh_allocates_zero_heap() {
        #[derive(Resource, Default)]
        struct Meter {
            before: u64,
            allocs: u64,
        }
        fn meter_start(mut meter: ResMut<Meter>) {
            meter.before = crate::heap::count();
        }
        fn meter_stop(mut meter: ResMut<Meter>) {
            meter.allocs += crate::heap::count() - meter.before;
        }

        let mut world = World::new();
        world.insert_resource(RegionJournal::new(living_atlas()));
        world.insert_resource(Speech::new("en-US"));
        world.insert_resource(Meter::default());

        let mut startup = Schedule::default();
        startup.add_systems(spawn);
        startup.run(&mut world);

        let mut update = Schedule::default();
        update.set_executor(bevy::ecs::schedule::SingleThreadedExecutor::new());
        update.add_systems((meter_start, refresh, meter_stop).chain());

        // Warm initial populate + cache.
        update.run(&mut world);
        update.run(&mut world);

        world.resource_mut::<Meter>().allocs = 0;
        for _ in 0..60 {
            update.run(&mut world);
        }
        assert_eq!(
            world.resource::<Meter>().allocs,
            0,
            "steady-state wilds::refresh must allocate 0 heap"
        );
    }

    #[test]
    fn wilds_palette_meets_wcag_aa_contrast() {
        let ink = wcag_composite_srgb(hud::INK, hud::INK);
        let track = wcag_composite_srgb(TRACK, TRACK);

        for (name, fg) in [("WHITE", Color::WHITE), ("LIME", hud::LIME)] {
            let ratio = wcag_contrast_ratio(fg, hud::INK);
            assert!(
                ratio >= 4.5,
                "wilds text {name} on INK contrast {ratio:.2}:1 < 4.5:1"
            );
        }

        for (name, base) in [("LIME", hud::LIME), ("AQUA", hud::AQUA), ("SCARCE", SCARCE)] {
            for alpha in [1.0, RESTING_ALPHA] {
                let fg = base.with_alpha(alpha);
                let srgb_vs_track = wcag_contrast_rgb(wcag_composite_srgb(fg, TRACK), track);
                let lin_vs_track = wcag_contrast_rgb(wcag_composite_linear(fg, TRACK), track);
                let srgb_vs_ink = wcag_contrast_rgb(wcag_composite_srgb(fg, hud::INK), ink);
                assert!(
                    srgb_vs_track >= 3.0 && lin_vs_track >= 3.0 && srgb_vs_ink >= 3.0,
                    "wilds fill {name}@{alpha} contrast failed AA: srgb/track={srgb_vs_track:.2}, lin/track={lin_vs_track:.2}, srgb/ink={srgb_vs_ink:.2}"
                );
            }
        }
    }
}
