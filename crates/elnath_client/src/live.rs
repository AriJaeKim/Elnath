//! Only fixed ticks change the region. A render frame may contain zero or many.
use crate::{Chase, Resident, Valley, follow, hud, scenery};
use bevy::{input::InputSystems, prelude::*};
use elnath_core::{Inventory, ItemKind};
use elnath_sim::{MM_PER_TICK, PositionMm, RegionIntent, Simulation, TICKS_PER_SECOND};

pub struct RegionPlugin;

impl Plugin for RegionPlugin {
    fn build(&self, app: &mut App) {
        app.insert_resource(Time::<Fixed>::from_hz(f64::from(TICKS_PER_SECOND)))
            .init_resource::<Controls>()
            .init_resource::<hud::Feedback>()
            .add_systems(PreUpdate, sample.after(InputSystems))
            .add_systems(Update, follow)
            .add_systems(Update, (hud::refresh, scenery::lighting));
        if app.world().contains_resource::<crate::online::Snapshot>() {
            crate::online::register(app);
        } else {
            app.add_systems(FixedUpdate, advance)
                .add_systems(Update, interpolate.before(follow));
        }
    }
}

// In-memory journal for one region session. A change applies until the next
// entry. Neither the camera nor wall time is needed to replay these ticks.
#[derive(Resource)]
pub struct RegionJournal {
    pub sim: Simulation,
    changes: Vec<(u64, RegionIntent)>,
}

impl RegionJournal {
    pub fn new(sim: Simulation) -> Self {
        Self {
            sim,
            changes: Vec::new(),
        }
    }

    fn submit(&mut self, intent: RegionIntent) -> Result<(), &'static str> {
        let tick = self.sim.tick();
        self.sim.step(&[intent])?;
        if self.changes.last().map(|&(_, action)| action) != Some(intent) {
            self.changes.push((tick, intent));
        }
        Ok(())
    }

    pub fn nearest(&self) -> Option<(&elnath_sim::Resident, i64)> {
        let player = self.sim.actor(0).unwrap();
        self.sim
            .residents()
            .iter()
            .map(|resident| {
                let distance_sq_mm = distance_sq(player, resident.position());
                (resident, distance_sq_mm)
            })
            .min_by_key(|&(_, d)| d)
            .filter(|&(_, d)| d <= 8_000_i64.pow(2))
    }
}

pub fn distance_sq(a: PositionMm, b: PositionMm) -> i64 {
    a.0.into_iter()
        .zip(b.0)
        .map(|(a, b)| i64::from(a - b).pow(2))
        .sum()
}

pub const REACH_SQ_MM: i64 = 2_000_i64.pow(2);

pub fn newest_craft(pack: &Inventory) -> Option<usize> {
    pack.items()
        .iter()
        .rposition(|item| item.provenance.is_some())
}

/// Pick a recipe by distance to the wall, not the building centre.
/// Simulation::step still decides whether the station is in reach.
pub fn workshop(valley: &Valley, at: PositionMm) -> Option<(ItemKind, i64)> {
    valley
        .houses
        .iter()
        .filter_map(|house| {
            let kind = [ItemKind::Pot, ItemKind::Blade]
                .into_iter()
                .find(|kind| kind.recipe().unwrap().station == house.kind)?;
            let gap = |axis: usize| {
                i64::from(
                    at.0[axis]
                        .abs_diff(house.base.0[axis])
                        .saturating_sub(house.size_mm[axis] / 2),
                )
            };
            Some((kind, (gap(0).pow(2) + gap(2).pow(2)).isqrt()))
        })
        .min_by_key(|&(_, distance_mm)| distance_mm)
}

pub fn interaction(resident: &elnath_sim::Resident) -> RegionIntent {
    if resident.routine.people.contains_key(&0) {
        RegionIntent::Help(resident.profile.id)
    } else {
        RegionIntent::Greet(resident.profile.id)
    }
}

#[derive(Resource, Default)]
pub(crate) struct Controls {
    direction: Vec2,
    jump: bool,
    interact: bool,
    gift: bool,
    work: Option<KeyCode>,
}

pub(crate) fn sample(
    time: Res<Time>,
    keys: Res<ButtonInput<KeyCode>>,
    mut camera: Single<&mut Chase>,
    mut controls: ResMut<Controls>,
) {
    use KeyCode::*;
    let axis = |minus, plus| f32::from(keys.pressed(plus)) - f32::from(keys.pressed(minus));
    let dt = time.delta_secs();
    camera.yaw += axis(ArrowRight, ArrowLeft) * 1.8 * dt;
    camera.distance = (camera.distance + axis(ArrowUp, ArrowDown) * 6. * dt).clamp(3., 13.);
    let movement = Vec2::new(axis(KeyA, KeyD), axis(KeyW, KeyS)).normalize_or_zero();
    controls.direction = Vec2::from_angle(-camera.yaw).rotate(movement);
    // Preserve rising edges across frames shorter than a tick.
    controls.jump |= keys.just_pressed(Space);
    controls.interact |= keys.just_pressed(KeyE);
    controls.gift |= keys.just_pressed(KeyG);
    // One product per hold. Releasing early drops the task on the next tick.
    controls.work = [KeyF, KeyC]
        .into_iter()
        .find(|&key| keys.just_pressed(key))
        .or(controls.work)
        .filter(|key| keys.pressed(*key));
}

pub(crate) struct InputState<'a> {
    pub at: PositionMm,
    pub pack: &'a Inventory,
    pub nearby: Option<(elnath_core::NpcId, RegionIntent)>,
}

impl Controls {
    pub fn end_work(&mut self) {
        self.work = None;
    }

    pub fn intent(
        &mut self,
        state: InputState,
        valley: &Valley,
    ) -> Result<RegionIntent, &'static str> {
        if std::mem::take(&mut self.gift) {
            let slot = newest_craft(state.pack).ok_or("Craft a pot or blade first")?;
            let (id, _) = state.nearby.ok_or("Move within 2 m of a resident")?;
            return Ok(RegionIntent::Gift(id, slot));
        }
        if std::mem::take(&mut self.interact)
            && let Some((_, action)) = state.nearby
        {
            return Ok(action);
        }
        // Jump spends this tick's entire 3D motion budget. Resume walking
        // next tick, even in midair. Truncate diagonal steps toward zero.
        if std::mem::take(&mut self.jump) {
            return Ok(RegionIntent::Move([0, MM_PER_TICK as i16, 0]));
        }
        if self.direction == Vec2::ZERO {
            match self.work {
                Some(KeyCode::KeyF) => return Ok(RegionIntent::Gather),
                Some(KeyCode::KeyC) => {
                    let (kind, _) = workshop(valley, state.at).ok_or("Find a cottage or forge")?;
                    return Ok(RegionIntent::Craft(kind));
                }
                _ => {}
            }
        }
        let mut delta = (self.direction * MM_PER_TICK as f32).trunc();
        // Keep the preview's wall sliding as an input constraint.
        let start = Vec3::from_array(state.at.metres()).xz();
        if !valley.clear(start + Vec2::X * delta.x / 1000.) {
            delta.x = 0.;
        }
        if !valley.clear(start + delta / 1000.) {
            delta.y = 0.;
        }
        Ok(RegionIntent::Move([delta.x as i16, 0, delta.y as i16]))
    }
}

#[derive(Component)]
pub struct Motion {
    previous: Vec3,
    pub current: Vec3,
    facing: Option<Quat>,
}

impl Motion {
    pub fn feet(position: PositionMm) -> Vec3 {
        // Rapier reports capsule centres. VRM roots sit at the feet.
        const HALF_HEIGHT_M: f32 = 0.55 + 0.30;
        Vec3::from_array(position.metres()) - Vec3::Y * HALF_HEIGHT_M
    }

    pub fn new(position: PositionMm) -> Self {
        let current = Self::feet(position);
        Self {
            previous: current,
            facing: None,
            current,
        }
    }
}

fn advance(
    mut journal: ResMut<RegionJournal>,
    mut controls: ResMut<Controls>,
    mut feedback: ResMut<hud::Feedback>,
    valley: Res<Valley>,
    mut actors: Query<(&mut Motion, Option<&Resident>)>,
) {
    let input = InputState {
        at: journal.sim.actor(0).unwrap(),
        pack: journal.sim.inventory(0).unwrap(),
        nearby: journal
            .nearest()
            .filter(|&(_, d)| d <= REACH_SQ_MM)
            .map(|(r, _)| (r.profile.id, interaction(r))),
    };
    let result = controls.intent(input, &valley).and_then(|intent| {
        let gift = match intent {
            RegionIntent::Gift(_, slot) => Some(journal.sim.inventory(0).unwrap().items()[slot]),
            _ => None,
        };
        journal.submit(intent)?;
        Ok((intent, gift))
    });
    match result {
        Err(reason) => {
            // Rejection is atomic. Record an idle tick so time and replay keep moving.
            journal
                .submit(RegionIntent::Move([0; 3]))
                .expect("valid idle tick");
            feedback.show(journal.sim.tick(), reason);
        }
        Ok((RegionIntent::Gift(id, _), Some(item))) => {
            let recipient = &journal.sim.residents()[journal.sim.slot(id).unwrap()];
            feedback.show(
                journal.sim.tick(),
                format!("Gifted {:?} to {}", item.kind, recipient.profile.name),
            );
        }
        Ok((RegionIntent::Gather | RegionIntent::Craft(_), _)) if journal.sim.task(0).is_none() => {
            let item = journal.sim.inventory(0).unwrap().items().last().unwrap();
            feedback.product(journal.sim.tick(), item);
        }
        _ => {}
    }
    if journal.sim.task(0).is_none() {
        controls.work = None;
    }
    let sim = &journal.sim;
    let player = sim.actor(0).unwrap();
    for (mut motion, resident) in &mut actors {
        let position = match resident {
            Some(r) => sim.residents()[r.slot].position(),
            None => player,
        };
        motion.previous = motion.current;
        motion.current = Motion::feet(position);
        // Retain the last heading even if a catch-up frame ends on an idle tick.
        let mut travel = motion.current - motion.previous;
        if travel.xz() == Vec2::ZERO
            && resident.is_some_and(|r| sim.residents()[r.slot].routine.responding_to == Some(0))
        {
            travel = Motion::feet(player) - motion.current;
        }
        if travel.xz() != Vec2::ZERO {
            motion.facing = Some(Quat::from_rotation_y(travel.x.atan2(travel.z)));
        }
    }
}

fn interpolate(time: Res<Time<Fixed>>, mut actors: Query<(&Motion, &mut Transform)>) {
    let alpha = time.overstep_fraction();
    for (motion, mut transform) in &mut actors {
        transform.translation = motion.previous.lerp(motion.current, alpha);
        if let Some(facing) = motion.facing {
            transform.rotation = facing;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Player, REGION, avatar, paint, setup};
    use bevy::time::{TimePlugin, TimeUpdateStrategy};
    use std::time::Duration;

    fn scene() -> App {
        let mut app = App::new();
        app.add_plugins(TimePlugin)
            .init_resource::<ButtonInput<KeyCode>>()
            .init_resource::<avatar::Wardrobe>()
            .init_resource::<Assets<Mesh>>()
            .init_resource::<Assets<Image>>()
            .init_resource::<Assets<bevy_grass::GrassStyle>>()
            .init_resource::<Assets<paint::Paint>>()
            .init_resource::<Assets<bevy_vrm1::prelude::MToonMaterial>>()
            .add_systems(Startup, (setup, hud::spawn));
        app
    }

    fn client() -> App {
        let mut app = scene();
        app.add_plugins(RegionPlugin);
        frame(&mut app, 0);
        app
    }

    fn frame(app: &mut App, ms: u64) {
        app.insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_millis(
            ms,
        )));
        app.update();
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .clear();
    }

    fn sim(app: &App) -> &Simulation {
        &app.world().resource::<RegionJournal>().sim
    }

    fn press(app: &mut App, key: KeyCode) {
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .press(key);
    }

    fn hold(app: &mut App, key: KeyCode, quarters: usize) {
        press(app, key);
        for _ in 0..quarters {
            frame(app, 250);
        }
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .release(key);
        frame(app, 17);
    }

    fn lines(app: &mut App) -> String {
        let world = app.world_mut();
        world
            .query::<&Text>()
            .iter(world)
            .map(|t| t.0.as_str())
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn wait_for_visitor(app: &mut App) {
        for _ in 0..120 {
            if app
                .world()
                .resource::<RegionJournal>()
                .nearest()
                .is_some_and(|(_, d)| d <= REACH_SQ_MM)
            {
                return;
            }
            frame(app, 250);
        }
        panic!("No visitor at the plaza: {}", lines(app));
    }

    #[test]
    fn connected_input_moves_the_avatar_before_the_server_steps() {
        use crate::online::{Snapshot, attach};
        use elnath_net as net;
        let bundle = elnath_worldgen::generate(REGION).unwrap();
        let mut server = net::server(
            Simulation::new(&bundle, 1).unwrap(),
            net::LOOPBACK_KEY,
            None,
        );
        server
            .world_mut()
            .resource_mut::<net::ZoneServer>()
            .set_region(REGION);
        let mut client = net::client();
        for instance in [&mut client, &mut server] {
            instance.insert_resource(TimeUpdateStrategy::ManualDuration(net::TICK));
            instance.finish();
            instance.cleanup();
        }
        net::join_local(
            &mut client,
            &mut server,
            net::Authentication::Manual {
                server_addr: "127.0.0.1:5000".parse().unwrap(),
                client_id: 1,
                private_key: net::LOOPBACK_KEY,
                protocol_id: net::PROTOCOL_ID,
            },
        )
        .unwrap();
        let snapshot = (0..600)
            .find_map(|_| {
                client.update();
                server.update();
                Snapshot::read(&mut client)
            })
            .expect("local seat");
        let start = snapshot.me;
        let mut app = scene();
        attach(&mut app, client, snapshot);
        app.add_plugins(RegionPlugin);
        frame(&mut app, 0);
        press(&mut app, KeyCode::Space);
        frame(&mut app, 7);
        let world = app.world_mut();
        let feet = world
            .query_filtered::<&Transform, With<Player>>()
            .single(world)
            .unwrap()
            .translation;
        let rise = feet.y - Motion::feet(start).y;
        assert!(rise > 0. && rise < 0.075, "fractional jump {rise}");
        assert_eq!(world.resource::<Snapshot>().me, start);
        assert_eq!(
            server.world().resource::<net::ZoneServer>().sim().actor(0),
            Some(start)
        );
    }

    #[test]
    fn network_scene_tracks_the_assigned_slot_and_removes_departed_peers() {
        use crate::online::{Snapshot, present, sync_avatars};
        use elnath_net::{OwnerState, Who};
        let mut app = scene();
        let region = elnath_core::RegionId { seed: 8, ..REGION };
        let bundle = elnath_worldgen::generate(region).unwrap();
        let body = Simulation::new(&bundle, 2).unwrap().actor_body(1).unwrap();
        let me = body.position;
        let other = PositionMm([65000, 12000, 64000]);
        let owner = OwnerState {
            body,
            slot: 1,
            region: Some(region),
            seq: 0,
            remaining: 0,
            inventory: default(),
            skills: default(),
            material: ItemKind::Clay,
            work_ticks: [60, 120],
            met: vec![],
            task: None,
            rejected: None,
        };
        app.insert_resource(Snapshot {
            region,
            me,
            owner,
            tick: 50,
            poses: [(Who::Actor(1), me), (Who::Actor(0), other)].into(),
        })
        .init_resource::<hud::Feedback>()
        .add_systems(PreUpdate, (present, sync_avatars).chain())
        .add_systems(Update, hud::refresh);
        frame(&mut app, 0);
        assert!(lines(&mut app).contains("Player 2   /   1 nearby"));
        let world = app.world_mut();
        assert!(!world.contains_resource::<RegionJournal>());
        let player = world
            .query_filtered::<&Transform, With<Player>>()
            .single(world)
            .unwrap();
        assert_eq!(player.translation, Motion::feet(me));
        let mut peers = world.query::<(Entity, &Who, &Transform)>();
        let (entity, who, at) = peers.single(world).unwrap();
        assert_eq!(*who, Who::Actor(0));
        assert_eq!(at.translation, Motion::feet(other));
        world.resource_mut::<Snapshot>().tick += 3;
        world
            .resource_mut::<Snapshot>()
            .poses
            .insert(Who::Actor(0), me);
        // Advance the render clock by the same three ticks as the snapshot.
        frame(&mut app, 50);
        // Stay on the first pose during the three-tick buffer, then sample
        // halfway between the two authoritative points at 75 ms.
        let position = |app: &App| app.world().get::<Transform>(entity).unwrap().translation;
        assert_eq!(position(&app), Motion::feet(other));
        frame(&mut app, 25);
        let midpoint = Motion::feet(other).lerp(Motion::feet(me), 0.5);
        assert!(
            position(&app).distance(midpoint) < 0.002,
            "observed {:?}, expected {midpoint:?}",
            position(&app)
        );
        frame(&mut app, 64);
        assert_eq!(
            app.world().get::<Transform>(entity).unwrap().translation,
            Motion::feet(me)
        );
        app.world_mut()
            .resource_mut::<Snapshot>()
            .poses
            .remove(&Who::Actor(0));
        frame(&mut app, 16);
        assert!(app.world().get_entity(entity).is_err());
    }

    #[test]
    fn meadow_and_hdr_follow_the_playable_scene() {
        use bevy::{
            camera::Hdr, core_pipeline::tonemapping::Tonemapping, post_process::bloom::Bloom,
        };
        use bevy_grass::{GrassField, GrassInteractor};
        let mut app = client();
        let world = app.world_mut();
        let field = world.query::<&GrassField>().single(world).unwrap();
        assert!(field.density_map.is_some());
        assert_eq!(field.size, Vec2::splat(128.));
        let actor = world
            .query_filtered::<&GrassInteractor, With<Player>>()
            .single(world)
            .unwrap();
        assert!(actor.radius > 0. && actor.max_height.is_some());
        let (bloom, tone) = world
            .query_filtered::<(&Bloom, &Tonemapping), (With<Hdr>, With<Chase>)>()
            .single(world)
            .unwrap();
        assert!(bloom.intensity > 0. && bloom.intensity < Bloom::NATURAL.intensity);
        assert_eq!(*tone, Tonemapping::TonyMcMapface);
    }

    #[test]
    fn fixed_ticks_buffer_jump_interpolate_every_root_and_replay() {
        let mut app = client();
        let start = sim(&app).actor(0).unwrap();
        assert!(
            app.world()
                .resource::<Valley>()
                .clear(Vec3::from_array(start.metres()).xz())
        );
        assert!(lines(&mut app).contains("00:00  Dawn"));
        press(&mut app, KeyCode::Space);
        frame(&mut app, 7);
        assert_eq!(sim(&app).tick(), 0);
        frame(&mut app, 18);
        assert_eq!(sim(&app).tick(), 1);
        let jump = sim(&app).actor(0).unwrap();
        assert!(jump.0[1] > start.0[1]);
        let world = app.world_mut();
        let journal = world.resource::<RegionJournal>();
        let positions: Vec<_> = journal
            .sim
            .residents()
            .iter()
            .map(|r| r.position())
            .collect();
        let mut count = 0;
        let mut moved = false;
        for (resident, motion, transform) in world
            .query::<(Option<&Resident>, &Motion, &Transform)>()
            .iter(world)
        {
            let expected = if let Some(r) = resident {
                count += 1;
                moved |= motion.previous != motion.current;
                positions[r.slot]
            } else {
                assert_eq!(motion.previous, Motion::new(start).current);
                jump
            };
            assert_eq!(motion.current, Motion::new(expected).current);
            assert!(
                transform
                    .translation
                    .abs_diff_eq(motion.previous.lerp(motion.current, 0.5), 1e-5)
            );
        }
        assert_eq!(count, positions.len());
        assert!(moved);
        for _ in 0..4 {
            frame(&mut app, 250);
        }
        assert_eq!(sim(&app).tick(), 61);
        let landed = sim(&app).actor(0).unwrap();
        assert!(landed.0[1].abs_diff(start.0[1]) <= 2);
        press(&mut app, KeyCode::KeyW);
        press(&mut app, KeyCode::KeyD);
        frame(&mut app, 50);
        let player = sim(&app).actor(0).unwrap();
        let travel = Vec3::from_array(player.metres()) - Vec3::from_array(landed.metres());
        assert!((0.21..=0.226).contains(&travel.length()));
        let world = app.world_mut();
        let pose = world
            .query_filtered::<&Transform, With<Player>>()
            .single(world)
            .unwrap();
        assert!((pose.rotation * Vec3::Z).dot(travel.normalize()) > 0.99);
        press(&mut app, KeyCode::KeyA);
        press(&mut app, KeyCode::KeyS);
        frame(&mut app, 50);
        assert_eq!(sim(&app).actor(0), Some(player));

        assert_replay(&app);
    }

    fn assert_replay(app: &App) {
        let bundle = elnath_worldgen::generate(REGION).unwrap();
        let mut replay = Simulation::new(&bundle, 1).unwrap();
        let journal = app.world().resource::<RegionJournal>();
        for tick in 0..journal.sim.tick() {
            let (_, action) = journal
                .changes
                .iter()
                .rev()
                .find(|(at, _)| *at <= tick)
                .unwrap();
            replay.step(&[*action]).unwrap();
        }
        assert_eq!(replay.digest().unwrap(), journal.sim.digest().unwrap());
    }

    #[test]
    fn work_cancels_on_release_and_rejections_keep_time_and_replay() {
        use KeyCode::*;
        let mut app = client();
        // A quarter second is just short of 15 rounded fixed timesteps.
        frame(&mut app, 1);
        press(&mut app, KeyF);
        frame(&mut app, 250);
        assert!(lines(&mut app).contains("Gathering Clay   25%"));
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .release(KeyF);
        frame(&mut app, 100);
        assert!(sim(&app).task(0).is_none());
        assert!(sim(&app).inventory(0).unwrap().items().is_empty());
        hold(&mut app, KeyC, 1);
        assert!(lines(&mut app).contains("No workshop"));
        hold(&mut app, KeyG, 1);
        assert!(lines(&mut app).contains("Craft a pot or blade first"));
        for _ in 0..elnath_core::INVENTORY_SLOTS {
            hold(&mut app, KeyF, 4);
        }
        let before = sim(&app).tick();
        hold(&mut app, KeyF, 1);
        assert!(sim(&app).tick() >= before + 15);
        assert!(lines(&mut app).contains("Inventory full"));
        for _ in 0..12 {
            frame(&mut app, 250);
        }
        assert!(!lines(&mut app).contains("Inventory full"));
        assert_replay(&app);
    }

    #[test]
    fn village_keys_gather_craft_gift_newest_and_replay() {
        use KeyCode::*;
        use elnath_core::{ItemKind::*, Skill};
        let mut app = client();
        let world = app.world_mut();
        world.query::<&mut Chase>().single_mut(world).unwrap().yaw = 0.;
        // Seed 42. Walk west along the plaza road for ore, then south to reeds.
        hold(&mut app, KeyF, 6);
        assert!(lines(&mut app).contains("Gathered   +1 Clay"));
        assert_eq!(sim(&app).inventory(0).unwrap().items().len(), 1);
        hold(&mut app, KeyA, 28);
        hold(&mut app, KeyF, 4);
        let text = lines(&mut app);
        assert!(text.contains("Gathered   +1 Ore"), "{text}");
        hold(&mut app, KeyD, 14);
        hold(&mut app, KeyS, 11);
        hold(&mut app, KeyF, 4);
        hold(&mut app, KeyF, 4);
        let text = lines(&mut app);
        assert!(text.contains("Reed 02   Clay 01   Ore 01"), "{text}");
        assert_eq!(sim(&app).skills(0).unwrap().level(Skill::Foraging), 1);
        // Return to the gap between a cottage and forge.
        hold(&mut app, KeyW, 11);
        hold(&mut app, KeyD, 9);
        hold(&mut app, KeyW, 2);
        hold(&mut app, KeyC, 8);
        let text = lines(&mut app);
        assert!(
            text.contains("Crafted Pot Q30") && text.contains("Maker #0"),
            "{text}"
        );
        hold(&mut app, KeyC, 1);
        assert!(lines(&mut app).contains("Missing materials"));
        hold(&mut app, KeyS, 4);
        hold(&mut app, KeyC, 8);
        let text = lines(&mut app);
        assert!(
            text.contains("Pot 01  Q30") && text.contains("Blade 01  Q30"),
            "{text}"
        );
        for skill in [
            Skill::Foraging,
            Skill::Smithing,
            Skill::Pottery,
            Skill::Athletics,
        ] {
            let level = sim(&app).skills(0).unwrap().level(skill);
            assert!(
                text.lines()
                    .any(|line| line.starts_with(&format!("{skill:?}"))
                        && line.ends_with(&format!("{level:02}"))),
                "{text}"
            );
        }
        let blade = sim(&app).inventory(0).unwrap().items()[1];
        assert_eq!(blade.kind, Blade);
        let stamp = blade.provenance.unwrap();
        assert_eq!(stamp.maker_id, 0);
        assert!(text.contains(&format!(
            "Crafted Blade Q30 / Maker #0 Lv0 / Tick {}",
            stamp.tick_crafted
        )));
        // Leave a newer raw item behind the two crafts.
        hold(&mut app, KeyF, 4);
        hold(&mut app, KeyW, 2);
        hold(&mut app, KeyD, 5);
        hold(&mut app, KeyG, 1);
        assert!(lines(&mut app).contains("Move within 2 m"));
        assert_eq!(sim(&app).inventory(0).unwrap().items()[1], blade);
        wait_for_visitor(&mut app);
        let (resident, d) = app.world().resource::<RegionJournal>().nearest().unwrap();
        assert!(d <= REACH_SQ_MM, "{d}");
        let name = resident.profile.name.clone();
        let slot = sim(&app).slot(resident.profile.id).unwrap();
        press(&mut app, KeyG);
        frame(&mut app, 1);
        frame(&mut app, 100);
        let text = lines(&mut app);
        assert!(text.contains(&format!("Gifted Blade to {name}")), "{text}");
        let items = sim(&app).inventory(0).unwrap().items();
        assert_eq!(
            items.iter().map(|i| i.kind).collect::<Vec<_>>(),
            [Pot, Clay]
        );
        let routine = &sim(&app).residents()[slot].routine;
        assert_eq!(routine.people[&0].gifts, 1);
        assert!(routine.episodes.iter().any(|e| e.event
            == elnath_sim::Event::ReceivedGift {
                from: 0,
                item: blade
            }));
        assert_replay(&app);
    }

    #[test]
    fn same_walk_at_60_and_144_frames_per_second() {
        let walk = |frames: u32| {
            let mut app = client();
            press(&mut app, KeyCode::KeyW);
            let second = app.world().resource::<Time<Fixed>>().timestep() * TICKS_PER_SECOND;
            let at = |i: u32| second * i / frames;
            for i in 1..=frames {
                app.insert_resource(TimeUpdateStrategy::ManualDuration(at(i) - at(i - 1)));
                app.update();
            }
            assert_eq!(sim(&app).tick(), 60);
            sim(&app).digest().unwrap()
        };
        assert_eq!(walk(60), walk(144));
    }

    #[test]
    fn storm_clearing_shows_the_live_shortage() {
        use elnath_sim::{LocalEvent, WEATHER_PERIOD_SECONDS};
        let mut app = client();
        // Seed 99 starts in a storm that clears at the first weather change.
        let bundle =
            elnath_worldgen::generate(elnath_core::RegionId { seed: 99, ..REGION }).unwrap();
        let mut journal = RegionJournal::new(Simulation::new(&bundle, 1).unwrap());
        for _ in 0..WEATHER_PERIOD_SECONDS * u64::from(TICKS_PER_SECOND) {
            journal.submit(RegionIntent::Move([0; 3])).unwrap();
        }
        assert_eq!(journal.sim.local_event(), Some(LocalEvent::SupplyShortage));
        let wanted = journal.sim.shortage();
        assert!(!lines(&mut app).contains("SUPPLY SHORTAGE"));
        app.insert_resource(journal);
        frame(&mut app, 0);
        assert!(lines(&mut app).contains(&format!("SUPPLY SHORTAGE   //   {wanted} needed")));
    }

    #[test]
    fn space_request_is_visible_until_help_is_accepted() {
        let mut app = client();
        wait_for_visitor(&mut app);
        // E normally switches to Help. Submit repeated greetings to exercise
        // the simulation's refusal and then the player's normal recovery path.
        {
            let mut journal = app.world_mut().resource_mut::<RegionJournal>();
            let id = journal.nearest().unwrap().0.profile.id;
            for _ in 0..4 {
                journal.submit(RegionIntent::Greet(id)).unwrap();
            }
        }
        frame(&mut app, 0);
        let text = lines(&mut app);
        assert!(text.contains("Reputation -2 / Needs space"), "{text}");
        assert!(text.contains("Asked you for space") && text.contains("[E] Help"));
        press(&mut app, KeyCode::KeyE);
        frame(&mut app, 17);
        let text = lines(&mut app);
        assert!(
            text.contains("Open to talk") && text.contains("Helped by you"),
            "{text}"
        );
        assert!(!text.contains("Asked you for space"));
        assert_replay(&app);
    }

    #[test]
    fn plaza_visitor_is_greeted_then_helped_once_per_press() {
        let mut app = client();
        press(&mut app, KeyCode::KeyE);
        frame(&mut app, 50);
        assert!(
            sim(&app)
                .residents()
                .iter()
                .all(|r| r.routine.people.is_empty())
        );
        wait_for_visitor(&mut app);
        let text = lines(&mut app);
        assert!(text.contains("[E] Greet"), "{text}");
        assert!(text.contains("Trust -- / Reputation --"));
        for (prompt, reputation, memory) in [
            ("Greetings 1 / Favours 0", 0, "Met you"),
            ("Greetings 1 / Favours 1", 1, "Helped by you"),
        ] {
            app.world_mut()
                .resource_mut::<ButtonInput<KeyCode>>()
                .release(KeyCode::KeyE);
            press(&mut app, KeyCode::KeyE);
            frame(&mut app, 100);
            let text = lines(&mut app);
            assert!(text.contains(prompt) && text.contains("[E] Help"), "{text}");
            assert!(
                text.contains(&format!("Trust 0 / Reputation {reputation:+}")),
                "{text}"
            );
            assert!(
                text.contains(&format!("Firsthand   /   {memory}")),
                "{text}"
            );
            assert!(text.contains("Socialize") && text.contains("Settled on lot"));
            let (resident, _) = app.world().resource::<RegionJournal>().nearest().unwrap();
            assert!(text.contains(&resident.profile.name));
            assert!(text.contains(&resident.profile.daily_drive));
        }
    }
}
