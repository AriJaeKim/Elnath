//! Combat HUD panel mirroring `stamina.rs`: HP bar, HP, poise, skill
//! cooldown, and Training Spirit clearing readout with zero steady-state
//! heap allocations.
use super::PanelData;
use crate::{
    Player,
    dialogue::{Speech, tr},
    hud,
    live::{
        Motion, QueuedIntent,
        input_owner::{InputOwner, resolve},
        sample,
    },
    online::Snapshot,
    practice::permille,
};
use bevy::{ecs::change_detection::Tick, prelude::*};
use elnath_sim::{
    PRIMITIVE_GUARD_STANCE, PRIMITIVE_HEAVY_STRIKE, PRIMITIVE_LIGHT_STRIKE, RegionIntent,
    fighter::SpiritPhase,
};
use std::fmt::Write as _;

const TRACK_PX: i32 = 341;
/// Warm coral for low health; matches `stamina.rs` WCAG 2.1 AA palette.
const SPENT: Color = Color::srgb_u8(255, 142, 110);
/// Opaque dark slate recess for the health bar track.
const TRACK: Color = Color::srgb_u8(44, 48, 64);
const RESTING_ALPHA: f32 = 0.72;
const PLACEHOLDER_A: &str = "\u{001f}";
const PLACEHOLDER_B: &str = "\u{001e}";

#[derive(Component)]
struct Panel;
#[derive(Component)]
struct HpFill;
#[derive(Component)]
enum Line {
    Title,
    Hp,
    Poise,
    Cooldown,
    Spirit,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SpiritReadout {
    Unavailable,
    Idle,
    Active { hp: u32, max_hp: u32 },
    Telegraph { hp: u32, max_hp: u32 },
    Recover { hp: u32, max_hp: u32 },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct CombatKey {
    hp: u32,
    max_hp: u32,
    poise: u32,
    poise_max: u32,
    cooldown: u16,
    spirit: SpiritReadout,
}

pub(super) fn register(app: &mut App) {
    if crate::qa::staged(app.world()) {
        return;
    }
    app.add_systems(Startup, spawn)
        .add_systems(
            PreUpdate,
            online_input
                .run_if(resource_exists::<Snapshot>)
                .after(resolve)
                .after(crate::stream)
                .before(sample),
        )
        .add_systems(Update, refresh);
}

// Solo practice handles these edges only in a journal-backed session.
fn online_input(
    keys: Res<ButtonInput<KeyCode>>,
    owner: Res<InputOwner>,
    snapshot: Res<Snapshot>,
    player: Query<(&Motion, &Transform), With<Player>>,
    mut queued: ResMut<QueuedIntent>,
) {
    if !owner.gameplay()
        || queued.0.is_some()
        || snapshot.owner.mastery.fighter.in_sanctuary
        || keys.just_pressed(KeyCode::Backslash)
    {
        return;
    }
    let skill = if keys.just_pressed(KeyCode::KeyN) {
        PRIMITIVE_HEAVY_STRIKE
    } else if keys.just_pressed(KeyCode::KeyJ) {
        PRIMITIVE_LIGHT_STRIKE
    } else if keys.just_pressed(KeyCode::KeyH) {
        PRIMITIVE_GUARD_STANCE
    } else {
        return;
    };
    let Ok((motion, transform)) = player.single() else {
        return;
    };
    let facing = motion.facing.unwrap_or(transform.rotation) * Vec3::Z;
    queued.0 = Some(RegionIntent::UseSkill {
        skill,
        target: None,
        aim: permille(facing),
    });
}

fn spawn(mut commands: Commands) {
    // Above the pack, to the right of the help card at 1280 px.
    commands
        .spawn((
            Panel,
            Name::new("Region combat panel"),
            hud::panel(368, 84, 231, px(8), Val::Auto, hud::AQUA),
            Visibility::Hidden,
        ))
        .with_children(|p| {
            p.spawn((hud::row("", 14., hud::AQUA, [10, 4], 150), Line::Title));
            p.spawn((hud::row("", 14., Color::WHITE, [168, 4], 188), Line::Hp));
            p.spawn((
                Node {
                    position_type: PositionType::Absolute,
                    left: px(10),
                    top: px(24),
                    width: px(TRACK_PX),
                    height: px(7),
                    ..default()
                },
                BackgroundColor(TRACK),
            ))
            .with_child((
                HpFill,
                Node {
                    height: percent(100),
                    ..default()
                },
                BackgroundColor(hud::LIME),
            ));
            p.spawn((hud::row("", 13., Color::WHITE, [10, 36], 185), Line::Poise));
            p.spawn((hud::row("", 13., hud::LIME, [202, 36], 154), Line::Cooldown));
            p.spawn((hud::row("", 13., hud::AQUA, [10, 58], 346), Line::Spirit));
        });
}

fn hp_tone(hp: u32, max_hp: u32) -> Color {
    let pct = if max_hp == 0 {
        0
    } else {
        (u64::from(hp) * 100) / u64::from(max_hp)
    };
    let color = if pct >= 70 {
        hud::LIME
    } else if pct >= 30 {
        hud::AQUA
    } else {
        SPENT
    };
    color.with_alpha(if hp == max_hp { RESTING_ALPHA } else { 1. })
}

type PairTemplate = Option<(String, String, String)>;
type SingleTemplate = Option<(String, String)>;

fn split_single(rendered: String) -> SingleTemplate {
    rendered
        .split_once(PLACEHOLDER_A)
        .map(|(a, b)| (a.to_owned(), b.to_owned()))
}

fn split_pair(rendered: String) -> PairTemplate {
    let (a, rest) = rendered.split_once(PLACEHOLDER_A)?;
    let (b, c) = rest.split_once(PLACEHOLDER_B)?;
    Some((a.to_owned(), b.to_owned(), c.to_owned()))
}

#[derive(Default)]
struct RefreshCache {
    speech_tick: Option<Tick>,
    title: String,
    hp_parts: PairTemplate,
    poise_parts: PairTemplate,
    cd_ready: String,
    cd_ticks_parts: SingleTemplate,
    spirit_idle: String,
    spirit_hp_parts: PairTemplate,
    spirit_telegraph_parts: PairTemplate,
    spirit_recover_parts: PairTemplate,
    last_key: Option<Option<CombatKey>>,
}

impl RefreshCache {
    fn reload(&mut self, speech: &Speech, tick: Tick) {
        self.title = speech.label("combat-panel-title");
        self.hp_parts = split_pair(tr!(
            speech,
            "combat-hp",
            current = PLACEHOLDER_A,
            max = PLACEHOLDER_B
        ));
        self.poise_parts = split_pair(tr!(
            speech,
            "combat-poise",
            current = PLACEHOLDER_A,
            max = PLACEHOLDER_B
        ));
        self.cd_ready = speech.label("combat-cooldown-ready");
        self.cd_ticks_parts =
            split_single(tr!(speech, "combat-cooldown-ticks", ticks = PLACEHOLDER_A));
        self.spirit_idle = speech.label("combat-spirit-idle");
        self.spirit_hp_parts = split_pair(tr!(
            speech,
            "combat-spirit-hp",
            current = PLACEHOLDER_A,
            max = PLACEHOLDER_B
        ));
        self.spirit_telegraph_parts = split_pair(tr!(
            speech,
            "combat-spirit-telegraph",
            current = PLACEHOLDER_A,
            max = PLACEHOLDER_B
        ));
        self.spirit_recover_parts = split_pair(tr!(
            speech,
            "combat-spirit-recover",
            current = PLACEHOLDER_A,
            max = PLACEHOLDER_B
        ));
        self.speech_tick = Some(tick);
    }

    fn spirit_max_cap(&self) -> usize {
        let pair_len = |p: &PairTemplate| {
            p.as_ref()
                .map_or(24, |(a, b, c)| a.len() + b.len() + c.len() + 12)
        };
        self.spirit_idle
            .len()
            .max(pair_len(&self.spirit_hp_parts))
            .max(pair_len(&self.spirit_telegraph_parts))
            .max(pair_len(&self.spirit_recover_parts))
    }
}

fn reserve_at_least(buf: &mut String, min_cap: usize) {
    if buf.capacity() < min_cap {
        buf.reserve(min_cap - buf.len());
    }
}

fn write_pair(
    out: &mut String,
    template: &PairTemplate,
    current: impl std::fmt::Display,
    max: impl std::fmt::Display,
    fallback: impl FnOnce() -> String,
) {
    if let Some((a, b, c)) = template {
        reserve_at_least(out, a.len() + b.len() + c.len() + 12);
        out.clear();
        let _ = write!(out, "{a}{current}{b}{max}{c}");
    } else {
        let val = fallback();
        if *out != val {
            *out = val;
        }
    }
}

fn read_key(data: &PanelData) -> Option<CombatKey> {
    let fighter = data.mastery()?.fighter;
    let spirit = if data.online.is_some() {
        SpiritReadout::Unavailable
    } else {
        match data.journal.as_ref()?.sim().training_spirit(0) {
            None => SpiritReadout::Idle,
            Some(s) => match s.phase {
                SpiritPhase::Telegraph { .. } => SpiritReadout::Telegraph {
                    hp: s.hp,
                    max_hp: s.max_hp,
                },
                SpiritPhase::Recovery { .. } => SpiritReadout::Recover {
                    hp: s.hp,
                    max_hp: s.max_hp,
                },
                SpiritPhase::Approach | SpiritPhase::Active { .. } => SpiritReadout::Active {
                    hp: s.hp,
                    max_hp: s.max_hp,
                },
            },
        }
    };
    let idle_in_sanctuary = fighter.in_sanctuary
        && fighter.hp == fighter.max_hp
        && fighter.poise_damage == 0
        && fighter.cooldown_ticks == 0
        && matches!(spirit, SpiritReadout::Idle | SpiritReadout::Unavailable);
    if idle_in_sanctuary {
        return None;
    }
    Some(CombatKey {
        hp: fighter.hp,
        max_hp: fighter.max_hp.max(1),
        poise: fighter.poise_damage,
        poise_max: fighter.poise_threshold.max(1),
        cooldown: fighter.cooldown_ticks,
        spirit,
    })
}

fn refresh(
    data: PanelData,
    speech: Res<Speech>,
    mut cache: Local<RefreshCache>,
    mut panel: Single<&mut Visibility, With<Panel>>,
    fill: Single<(&mut Node, &mut BackgroundColor), With<HpFill>>,
    added: Query<(), Added<Line>>,
    mut lines: Query<(&Line, &mut Text)>,
) {
    let key = read_key(&data);
    panel.set_if_neq(if key.is_some() {
        Visibility::Inherited
    } else {
        Visibility::Hidden
    });

    if let Some(current) = key {
        let (mut node, mut color) = fill.into_inner();
        let width = percent(100. * current.hp as f32 / current.max_hp as f32);
        if node.width != width {
            node.width = width;
        }
        color.set_if_neq(BackgroundColor(hp_tone(current.hp, current.max_hp)));
    }

    let speech_tick = speech.last_changed();
    let locale_changed = cache.speech_tick != Some(speech_tick);
    if locale_changed {
        cache.reload(&speech, speech_tick);
    }
    let has_added = !added.is_empty();
    let prev = cache.last_key;
    if !locale_changed && !has_added && prev == Some(key) {
        return;
    }
    let prev_key = prev.flatten();

    for (line, mut text) in &mut lines {
        let Some(cur) = key else {
            if !text.0.is_empty() {
                text.0.clear();
            }
            continue;
        };
        match line {
            Line::Title if locale_changed || has_added || prev_key.is_none() => {
                reserve_at_least(&mut text.0, cache.title.len());
                text.0.clear();
                text.0.push_str(&cache.title);
            }
            Line::Hp
                if locale_changed
                    || has_added
                    || prev_key.is_none_or(|old| old.hp != cur.hp || old.max_hp != cur.max_hp) =>
            {
                write_pair(&mut text.0, &cache.hp_parts, cur.hp, cur.max_hp, || {
                    tr!(speech, "combat-hp", current = cur.hp, max = cur.max_hp)
                });
            }
            Line::Poise
                if locale_changed
                    || has_added
                    || prev_key.is_none_or(|old| {
                        old.poise != cur.poise || old.poise_max != cur.poise_max
                    }) =>
            {
                write_pair(
                    &mut text.0,
                    &cache.poise_parts,
                    cur.poise,
                    cur.poise_max,
                    || {
                        tr!(
                            speech,
                            "combat-poise",
                            current = cur.poise,
                            max = cur.poise_max
                        )
                    },
                );
            }
            Line::Cooldown
                if locale_changed
                    || has_added
                    || prev_key.is_none_or(|old| old.cooldown != cur.cooldown) =>
            {
                let cd_cap = cache.cd_ready.len().max(
                    cache
                        .cd_ticks_parts
                        .as_ref()
                        .map_or(16, |(a, b)| a.len() + b.len() + 6),
                );
                reserve_at_least(&mut text.0, cd_cap);
                text.0.clear();
                if cur.cooldown == 0 {
                    text.0.push_str(&cache.cd_ready);
                } else if let Some((a, b)) = &cache.cd_ticks_parts {
                    let _ = write!(&mut text.0, "{a}{}{b}", cur.cooldown);
                } else {
                    text.0
                        .push_str(&tr!(speech, "combat-cooldown-ticks", ticks = cur.cooldown));
                }
            }
            Line::Spirit
                if locale_changed
                    || has_added
                    || prev_key.is_none_or(|old| old.spirit != cur.spirit) =>
            {
                reserve_at_least(&mut text.0, cache.spirit_max_cap());
                match cur.spirit {
                    SpiritReadout::Unavailable => {
                        write_pair(&mut text.0, &cache.spirit_hp_parts, "--", "--", || {
                            tr!(speech, "combat-spirit-hp", current = "--", max = "--")
                        });
                    }
                    SpiritReadout::Idle => {
                        text.0.clear();
                        text.0.push_str(&cache.spirit_idle);
                    }
                    SpiritReadout::Active { hp, max_hp } => {
                        write_pair(&mut text.0, &cache.spirit_hp_parts, hp, max_hp, || {
                            tr!(speech, "combat-spirit-hp", current = hp, max = max_hp)
                        });
                    }
                    SpiritReadout::Telegraph { hp, max_hp } => {
                        write_pair(
                            &mut text.0,
                            &cache.spirit_telegraph_parts,
                            hp,
                            max_hp,
                            || {
                                tr!(
                                    speech,
                                    "combat-spirit-telegraph",
                                    current = hp,
                                    max = max_hp
                                )
                            },
                        );
                    }
                    SpiritReadout::Recover { hp, max_hp } => {
                        write_pair(&mut text.0, &cache.spirit_recover_parts, hp, max_hp, || {
                            tr!(speech, "combat-spirit-recover", current = hp, max = max_hp)
                        });
                    }
                }
            }
            _ => {}
        }
    }
    cache.last_key = Some(key);
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::live::RegionJournal;
    use elnath_sim::{Atlas, MM_PER_TICK};

    fn living_atlas() -> Atlas {
        let mut atlas = Atlas::new(crate::REGION.seed, 1, elnath_worldgen::generate).unwrap();
        atlas.step(&[RegionIntent::Move([0; 3])]).unwrap();
        atlas.enable_living();
        atlas
    }

    fn walk_to_clearing(atlas: &mut Atlas) {
        let clearing = atlas
            .region([0, 0])
            .unwrap()
            .training_clearing()
            .expect("clearing outside sanctuary");
        for _ in 0..2_000 {
            let at = atlas.region([0, 0]).unwrap().actor(0).unwrap();
            let dx = i64::from(clearing.0[0] - at.0[0]);
            let dz = i64::from(clearing.0[2] - at.0[2]);
            let dist = (dx * dx + dz * dz).isqrt() + 1;
            if dist <= 100 {
                return;
            }
            let step = dist.min(i64::from(MM_PER_TICK));
            atlas
                .step(&[RegionIntent::Move([
                    (dx * step / dist) as i16,
                    0,
                    (dz * step / dist) as i16,
                ])])
                .unwrap();
        }
        panic!("did not reach clearing");
    }

    pub(in crate::live::panels) fn spawn_at_clearing(world: &mut World) -> Entity {
        use bevy::ecs::system::RunSystemOnce;

        let mut atlas = living_atlas();
        walk_to_clearing(&mut atlas);
        world.insert_resource(RegionJournal::new(atlas));
        world.run_system_once(spawn).unwrap();
        world.run_system_once(refresh).unwrap();
        world
            .query_filtered::<Entity, With<Panel>>()
            .single(world)
            .unwrap()
    }

    #[test]
    fn online_combat_tracks_fighter_without_inventing_a_spirit_and_gates_skills() {
        use super::super::tests::{chord, panel_app};
        use crate::live::tests::{lines, network_snapshot};
        use KeyCode::*;

        let mut app = panel_app();
        let mut snapshot = network_snapshot();
        let fighter = &mut snapshot.owner.mastery.fighter;
        fighter.hp = 36;
        fighter.max_hp = 90;
        fighter.poise_damage = 9;
        fighter.poise_threshold = 20;
        fighter.cooldown_ticks = 7;
        app.world_mut()
            .spawn((Player, Motion::new(snapshot.me), Transform::IDENTITY));
        app.insert_resource(snapshot.clone());
        register(&mut app);
        app.update();
        let text = lines(&mut app);
        for row in ["HP 36/90", "POISE 9/20", "CD 7t", "SPIRIT --/--"] {
            assert!(text.contains(row), "{text}");
        }
        super::super::tests::assert_steady(&mut app, refresh);
        assert!(!text.contains("CLEARING READY"));
        let world = app.world_mut();
        let bar = world
            .query_filtered::<&Node, With<HpFill>>()
            .single(world)
            .unwrap();
        assert_eq!(bar.width, percent(40.));

        snapshot.owner.mastery.fighter.cooldown_ticks = 0;
        app.insert_resource(snapshot.clone());
        chord(&mut app, &[KeyP, KeyJ]);
        chord(&mut app, &[KeyN, KeyH]);
        assert_eq!(app.world().resource::<QueuedIntent>().0, None);
        assert!(lines(&mut app).contains("READY"));
        chord(&mut app, &[KeyP]);
        for (keys, skill) in [
            (&[KeyJ][..], PRIMITIVE_LIGHT_STRIKE),
            (&[KeyJ, KeyN, KeyH][..], PRIMITIVE_HEAVY_STRIKE),
            (&[KeyH][..], PRIMITIVE_GUARD_STANCE),
        ] {
            chord(&mut app, keys);
            chord(&mut app, &[KeyJ]);
            assert_eq!(
                app.world_mut().resource_mut::<QueuedIntent>().0.take(),
                Some(RegionIntent::UseSkill {
                    skill,
                    target: None,
                    aim: [0, 1000]
                })
            );
            app.update();
            assert_eq!(app.world().resource::<QueuedIntent>().0, None);
        }

        snapshot.owner.mastery.fighter = default();
        snapshot.owner.mastery.fighter.in_sanctuary = true;
        app.insert_resource(snapshot);
        chord(&mut app, &[KeyJ]);
        assert_eq!(app.world().resource::<QueuedIntent>().0, None);
        assert!(lines(&mut app).trim().is_empty());
        let world = app.world_mut();
        assert_eq!(
            *world
                .query_filtered::<&Visibility, With<Panel>>()
                .single(world)
                .unwrap(),
            Visibility::Hidden
        );
    }

    #[test]
    fn combat_panel_hides_in_sanctuary_and_updates_with_zero_steady_allocs() {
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

        let atlas = living_atlas();

        let mut world = World::new();
        world.insert_resource(RegionJournal::new(atlas));
        world.insert_resource(Speech::new("en-US"));
        world.insert_resource(Meter::default());

        let mut startup = Schedule::default();
        startup.add_systems(spawn);
        startup.run(&mut world);

        let mut update = Schedule::default();
        update.set_executor(bevy::ecs::schedule::SingleThreadedExecutor::new());
        update.add_systems((meter_start, refresh, meter_stop).chain());

        // Hidden while idle in sanctuary.
        update.run(&mut world);
        let vis = *world
            .query_filtered::<&Visibility, With<Panel>>()
            .single(&world)
            .unwrap();
        assert_eq!(vis, Visibility::Hidden);

        // Move to clearing and wake Training Spirit.
        let mut active_atlas = living_atlas();
        walk_to_clearing(&mut active_atlas);
        world.insert_resource(RegionJournal::new(active_atlas));
        update.run(&mut world);
        let vis = *world
            .query_filtered::<&Visibility, With<Panel>>()
            .single(&world)
            .unwrap();
        assert_eq!(vis, Visibility::Inherited);

        // Warm steady-state frame, then assert 0 heap allocations over 30 frames.
        update.run(&mut world);
        world.resource_mut::<Meter>().allocs = 0;
        for _ in 0..30 {
            update.run(&mut world);
        }
        assert_eq!(
            world.resource::<Meter>().allocs,
            0,
            "steady-state combat panel refresh must allocate 0 heap"
        );

        // Strike to wake the spirit and verify HP, cooldown, and spirit readout update cleanly.
        let mut fighting_atlas = living_atlas();
        walk_to_clearing(&mut fighting_atlas);
        fighting_atlas
            .step(&[RegionIntent::UseSkill {
                skill: PRIMITIVE_LIGHT_STRIKE,
                target: None,
                aim: [1_000, 0],
            }])
            .unwrap();
        for _ in 0..6 {
            fighting_atlas.step(&[RegionIntent::Move([0; 3])]).unwrap();
        }
        world.insert_resource(RegionJournal::new(fighting_atlas));
        world.resource_mut::<Meter>().allocs = 0;
        update.run(&mut world);
        assert_eq!(
            world.resource::<Meter>().allocs,
            0,
            "updating combat panel text must allocate 0 heap"
        );

        let read_line = |world: &mut World, want: fn(&Line) -> bool| -> String {
            world
                .query::<(&Line, &Text)>()
                .iter(world)
                .find(|(l, _)| want(l))
                .unwrap()
                .1
                .0
                .clone()
        };
        assert_eq!(
            read_line(&mut world, |l| matches!(l, Line::Title)),
            "COMBAT"
        );
        assert_eq!(
            read_line(&mut world, |l| matches!(l, Line::Hp)),
            "HP 1000/1000"
        );
        assert_eq!(
            read_line(&mut world, |l| matches!(l, Line::Poise)),
            "POISE 0/100"
        );
        assert!(read_line(&mut world, |l| matches!(l, Line::Cooldown)).starts_with("CD "));
        assert!(read_line(&mut world, |l| matches!(l, Line::Spirit)).contains("SPIRIT "));

        // Switch locale to ja-JP and verify parity.
        world.insert_resource(Speech::new("ja-JP"));
        update.run(&mut world);
        assert_eq!(
            read_line(&mut world, |l| matches!(l, Line::Title)),
            "SENTOU"
        );
        assert!(read_line(&mut world, |l| matches!(l, Line::Poise)).starts_with("TAIKAN "));
        assert!(read_line(&mut world, |l| matches!(l, Line::Spirit)).starts_with("SEIREI "));
    }
}
