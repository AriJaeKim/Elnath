//! Only fixed ticks change the region. A render frame may contain zero or many.
use crate::{Chase, Resident, Valley, follow, hud, scenery};
use bevy::{input::InputSystems, prelude::*};
use elnath_sim::{MM_PER_TICK, PositionMm, RegionIntent, Simulation, TICKS_PER_SECOND};

pub struct RegionPlugin;

impl Plugin for RegionPlugin {
    fn build(&self, app: &mut App) {
        app.insert_resource(Time::<Fixed>::from_hz(f64::from(TICKS_PER_SECOND)))
            .init_resource::<Controls>()
            .add_systems(PreUpdate, sample.after(InputSystems))
            .add_systems(FixedUpdate, advance)
            .add_systems(Update, (interpolate, follow).chain())
            .add_systems(Update, (hud::refresh, scenery::lighting));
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

    fn submit(&mut self, intent: RegionIntent) {
        let tick = self.sim.tick();
        self.sim.step(&[intent]).expect("valid local region intent");
        if self.changes.last().map(|&(_, action)| action) != Some(intent) {
            self.changes.push((tick, intent));
        }
    }

    pub fn nearest(&self) -> Option<(&elnath_sim::Resident, i64)> {
        let player = self.sim.actor(0).unwrap().0;
        self.sim
            .residents()
            .iter()
            .map(|resident| {
                let distance_sq_mm = player
                    .into_iter()
                    .zip(resident.position().0)
                    .map(|(a, b)| i64::from(a - b).pow(2))
                    .sum::<i64>();
                (resident, distance_sq_mm)
            })
            .min_by_key(|&(_, d)| d)
            .filter(|&(_, d)| d <= 8_000_i64.pow(2))
    }
}

pub const REACH_SQ_MM: i64 = 2_000_i64.pow(2);

pub fn interaction(resident: &elnath_sim::Resident) -> RegionIntent {
    if resident.routine.people.contains_key(&0) {
        RegionIntent::Help(resident.profile.id)
    } else {
        RegionIntent::Greet(resident.profile.id)
    }
}

#[derive(Resource, Default)]
struct Controls {
    direction: Vec2,
    jump: bool,
    interact: bool,
}

fn sample(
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
}

impl Controls {
    fn intent(&mut self, journal: &RegionJournal, valley: &Valley) -> RegionIntent {
        if std::mem::take(&mut self.interact)
            && let Some((resident, d)) = journal.nearest()
            && d <= REACH_SQ_MM
        {
            return interaction(resident);
        }
        // Jump spends this tick's entire 3D motion budget. Resume walking
        // next tick, even in midair. Truncate diagonal steps toward zero.
        if std::mem::take(&mut self.jump) {
            return RegionIntent::Move([0, MM_PER_TICK as i16, 0]);
        }
        let mut delta = (self.direction * MM_PER_TICK as f32).trunc();
        // Keep the preview's wall sliding as an input constraint. The sim
        // only collides with terrain and the outer boundary.
        let start = Vec3::from_array(journal.sim.actor(0).unwrap().metres()).xz();
        if !valley.clear(start + Vec2::X * delta.x / 1000.) {
            delta.x = 0.;
        }
        if !valley.clear(start + delta / 1000.) {
            delta.y = 0.;
        }
        RegionIntent::Move([delta.x as i16, 0, delta.y as i16])
    }
}

#[derive(Component)]
pub struct Motion {
    previous: Vec3,
    pub current: Vec3,
    facing: Option<Quat>,
}

impl Motion {
    fn feet(position: PositionMm) -> Vec3 {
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
    valley: Res<Valley>,
    mut actors: Query<(&mut Motion, Option<&Resident>)>,
) {
    let intent = controls.intent(&journal, &valley);
    journal.submit(intent);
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

    fn client() -> App {
        let mut app = App::new();
        app.add_plugins((TimePlugin, RegionPlugin))
            .init_resource::<ButtonInput<KeyCode>>()
            .init_resource::<avatar::Wardrobe>()
            .init_resource::<Assets<Mesh>>()
            .init_resource::<Assets<Image>>()
            .init_resource::<Assets<bevy_grass::GrassStyle>>()
            .init_resource::<Assets<paint::Paint>>()
            .init_resource::<Assets<bevy_vrm1::prelude::MToonMaterial>>()
            .add_systems(Startup, (setup, hud::spawn));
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

    fn lines(app: &mut App) -> String {
        let world = app.world_mut();
        world
            .query::<&Text>()
            .iter(world)
            .map(|t| t.0.as_str())
            .collect::<Vec<_>>()
            .join("\n")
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
        for _ in 0..120 {
            if app
                .world()
                .resource::<RegionJournal>()
                .nearest()
                .is_some_and(|(_, d)| d <= REACH_SQ_MM)
            {
                break;
            }
            frame(&mut app, 250);
        }
        let text = lines(&mut app);
        assert!(text.contains("[E] Greet"), "{text}");
        for prompt in ["Greetings 1 / Favours 0", "Greetings 1 / Favours 1"] {
            app.world_mut()
                .resource_mut::<ButtonInput<KeyCode>>()
                .release(KeyCode::KeyE);
            press(&mut app, KeyCode::KeyE);
            frame(&mut app, 100);
            let text = lines(&mut app);
            assert!(text.contains(prompt) && text.contains("[E] Help"), "{text}");
            assert!(text.contains("Socialize") && text.contains("Settled on lot"));
            let (resident, _) = app.world().resource::<RegionJournal>().nearest().unwrap();
            assert!(text.contains(&resident.profile.name));
            assert!(text.contains(&resident.profile.daily_drive));
        }
    }
}
