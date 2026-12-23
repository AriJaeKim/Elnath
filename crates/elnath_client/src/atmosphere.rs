//! Local effects follow the same presentation clock as the sun, including frozen QA shots.
use crate::{
    Chase, Player, RegionVisual, Valley,
    sway::{Hold, Sway},
};
use bevy::{light::NotShadowCaster, prelude::*};
use elnath_core::BuildingKind;
use elnath_sim::{TimeOfDay, Weather, WorldClock};
use std::f32::consts::{FRAC_PI_2, FRAC_PI_4, TAU};

#[derive(Resource)]
pub(crate) struct Sky(pub WorldClock);

pub fn register(app: &mut App) {
    app.add_systems(Update, illuminate.after(read_sky))
        .add_systems(Update, read_sky.before(crate::scenery::lighting))
        .add_systems(
            Update,
            animate
                .after(read_sky)
                .after(crate::follow)
                .after(crate::qa::stage_shot),
        )
        .init_resource::<WindPreset>()
        .add_systems(PreUpdate, cycle_wind.after(bevy::input::InputSystems))
        .add_systems(
            Update,
            (blow, crate::sway::swing)
                .chain()
                .after(read_sky)
                .after(crate::qa::stage_shot)
                // Motion QA compares runs, so it keeps the fixed bias that
                // every reader falls back to without the resource.
                .run_if(not(resource_exists::<crate::motion_qa::Run>)),
        );
}

/// Wind for cloth, springs and swaying scenery. Presentation only: it is rebuilt from
/// the weather every frame and never reaches the simulation, saves or replay.
#[derive(Resource, Clone, Copy, Debug, PartialEq)]
pub(crate) struct EnvironmentWind {
    /// Horizontal air velocity in m/s.
    pub velocity: Vec3,
    /// Wind push plus the constant downward settling of hair, in m/s^2.
    pub acceleration: Vec3,
}

/// Linear drag that turns air speed into acceleration, in 1/s.
const WIND_DRAG_PER_S: f32 = 0.6;
const SETTLE_MPS2: f32 = -1.2;
pub(crate) const MAX_WIND_MPS: f32 = 10.;
/// Every gust and veer cycle divides this, so wrapping the clock is seamless.
const GUST_WRAP_S: f64 = 120.;
const WIND_EASE_S: f32 = 1.5;
/// The ease ends this close to its goal. Otherwise calm air never quite stills.
const WIND_EASED_MPS: f32 = 0.01;

impl Default for EnvironmentWind {
    /// The fixed bias the spring limits were tuned with.
    fn default() -> Self {
        let acceleration = Vec3::new(0.75, SETTLE_MPS2, 0.35);
        Self {
            velocity: acceleration.with_y(0.) / WIND_DRAG_PER_S,
            acceleration,
        }
    }
}

impl EnvironmentWind {
    /// Horizontal push in m/s^2, for solvers that already apply gravity.
    pub(crate) fn push(&self) -> Vec3 {
        self.acceleration.with_y(0.)
    }

    fn sample(level: WindLevel, elapsed_s: f64) -> Self {
        let turn = (elapsed_s.rem_euclid(GUST_WRAP_S) / GUST_WRAP_S) as f32 * TAU;
        let turn = if turn.is_finite() { turn } else { 0. };
        // 13, 5 and 2 second waves. The weights sum to one.
        let gust = 0.5 * (9. * turn).sin()
            + 0.3 * (23. * turn + 1.3).sin()
            + 0.2 * (53. * turn + 4.1).sin();
        let veer = 0.3 * (5. * turn + 2.).sin();
        let speed = (level.mean_mps * (1. + level.gust * gust)).clamp(0., MAX_WIND_MPS);
        let heading = Self::default().velocity.normalize();
        let velocity = Quat::from_rotation_y(veer) * heading * speed;
        Self {
            velocity,
            acceleration: velocity * WIND_DRAG_PER_S + Vec3::Y * SETTLE_MPS2,
        }
    }
}

/// Mean air speed and the fraction of it that gusts add or remove.
#[derive(Clone, Copy, Debug, PartialEq)]
struct WindLevel {
    mean_mps: f32,
    gust: f32,
}

impl WindLevel {
    fn new(mean_mps: f32, gust: f32) -> Self {
        Self { mean_mps, gust }
    }

    fn of(weather: Weather) -> Self {
        match weather {
            Weather::Clear => Self::new(1.2, 0.2),
            Weather::Breeze => Self::new(2.6, 0.3),
            Weather::Rain => Self::new(4.2, 0.35),
            Weather::Storm => Self::new(6.5, 0.4),
        }
    }

    fn toward(self, goal: Self, dt_s: f32) -> Self {
        if (goal.mean_mps - self.mean_mps).abs() < WIND_EASED_MPS {
            return goal;
        }
        let k = 1. - (-dt_s.max(0.) / WIND_EASE_S).exp();
        Self {
            mean_mps: self.mean_mps + (goal.mean_mps - self.mean_mps) * k,
            gust: self.gust + (goal.gust - self.gust) * k,
        }
    }
}

/// F7 previews a wind without changing the weather.
#[derive(Resource, Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum WindPreset {
    #[default]
    Weather,
    Calm,
    Breeze,
    Gale,
}

impl WindPreset {
    fn next(self) -> Self {
        match self {
            Self::Weather => Self::Calm,
            Self::Calm => Self::Breeze,
            Self::Breeze => Self::Gale,
            Self::Gale => Self::Weather,
        }
    }

    fn level(self, weather: Weather) -> WindLevel {
        match self {
            Self::Weather => WindLevel::of(weather),
            Self::Calm => WindLevel::new(0., 0.),
            Self::Breeze => WindLevel::of(Weather::Breeze),
            Self::Gale => WindLevel::of(Weather::Storm),
        }
    }
}

fn cycle_wind(keys: Res<ButtonInput<KeyCode>>, mut preset: ResMut<WindPreset>) {
    if keys.just_pressed(KeyCode::F7) {
        *preset = preset.next();
        info!("Wind preview: {:?}", *preset);
    }
}

fn blow(
    mut commands: Commands,
    sky: Res<Sky>,
    time: Res<Time>,
    preset: Res<WindPreset>,
    suite: Option<Res<crate::qa::Suite>>,
    mut level: Local<Option<WindLevel>>,
) {
    let goal = preset.level(sky.0.weather);
    // Captures freeze time, so they take each weather's wind at once.
    let now = match *level {
        Some(old) if suite.is_none() => old.toward(goal, time.delta_secs()),
        _ => goal,
    };
    *level = Some(now);
    commands.insert_resource(EnvironmentWind::sample(now, time.elapsed_secs_f64()));
}

fn read_sky(
    mut commands: Commands,
    suite: Option<Res<crate::qa::Suite>>,
    journal: Option<Res<crate::RegionJournal>>,
    snapshot: Option<Res<crate::online::Snapshot>>,
) {
    let mut clock = snapshot
        .as_ref()
        .map_or_else(|| journal.unwrap().sim().clock(), |s| s.clock());
    if let Some(suite) = suite {
        (clock.time, clock.weather) = suite.lighting();
    }
    commands.insert_resource(Sky(clock));
}

const DROPS: usize = 560;
const MOTES: usize = 86;
const EXTENT_M: f32 = 16.;

#[derive(Component)]
pub(crate) struct Particle {
    seed: Vec3,
    index: usize,
}

#[derive(Component)]
pub(crate) struct Lantern(f32);

/// A shadowless street light that `illuminate` raises to `lumens` at dusk.
pub(crate) fn lantern(lumens: f32) -> impl Bundle {
    (
        Lantern(lumens),
        PointLight {
            color: Color::srgb(1., 0.59, 0.24),
            intensity: 0.,
            range: 7.5,
            radius: 0.24,
            ..default()
        },
    )
}

pub(crate) const STREET_LUMENS: f32 = 4300.;
const FORGE_LUMENS: f32 = 6400.;

/// Post feet and lumens of the plaza and forge lamps. The arm points along +Z.
pub(crate) fn lamp_sites(valley: &Valley, centre: Vec3) -> Vec<(Transform, f32)> {
    let plaza = [-1., 1.].map(|side| {
        let xz = centre.xz() + Vec2::new(3., 2.6) * side;
        // Each arm reaches back toward the plaza.
        let foot = Transform::from_translation(valley.point(xz))
            .with_rotation(Quat::from_rotation_y(-side * FRAC_PI_2));
        (foot, STREET_LUMENS)
    });
    let forges = valley
        .houses
        .iter()
        .filter(|house| house.kind == BuildingKind::Forge)
        .map(|house| {
            let [width, _, depth] = house.size_mm.map(|mm| mm as f32 / 1000.);
            let porch = Vec3::new(width * 0.32, 0., depth * 0.5 + FORGE_POST_M);
            let foot = Vec3::from_array(house.base.metres()) + porch;
            (Transform::from_translation(foot), FORGE_LUMENS)
        });
    plaza.into_iter().chain(forges).collect()
}

/// Forge posts stand this far from the wall, just outside the eave.
const FORGE_POST_M: f32 = 0.75;
/// The hook, from the foot of the post.
const HOOK_M: Vec3 = Vec3::new(0., 3.13, 0.58);
/// Centre of the paper box, and of its light.
const PAPER_M: Vec3 = Vec3::new(0., 2.66, HOOK_M.z);

/// One cube of a lamp, posed from the foot of its post.
struct LampPart {
    pose: Transform,
    paper: bool,
    /// Swings from the hook. The rest is the standing frame.
    hangs: bool,
}

fn lamp_parts() -> [LampPart; 7] {
    let part = |hangs, at, [x, y, z]: [f32; 3]| LampPart {
        pose: Transform::from_translation(at).with_scale(Vec3::new(x, y, z)),
        paper: false,
        hangs,
    };
    let hung = |y: f32, size| part(true, HOOK_M.with_y(y), size);
    let mut brace = part(false, Vec3::new(0., 3., 0.17), [0.045, 0.045, 0.42]);
    brace.pose.rotation = Quat::from_rotation_x(-FRAC_PI_4);
    let mut paper = hung(PAPER_M.y, [0.3, 0.44, 0.3]);
    paper.paper = true;
    [
        part(false, Vec3::Y * 1.58, [0.095, 3.26, 0.095]),
        part(false, Vec3::new(0., 3.17, 0.33), [0.06, 0.06, 0.66]),
        brace,
        hung(3.06, [0.025, 0.16, 0.025]),
        hung(2.93, [0.46, 0.1, 0.46]),
        paper,
        hung(2.41, [0.38, 0.06, 0.38]),
    ]
}

#[derive(Resource)]
struct Palette {
    rain: Handle<StandardMaterial>,
    gold: Handle<StandardMaterial>,
    rose: Handle<StandardMaterial>,
    paper: Handle<StandardMaterial>,
}

/// Returns the lamp paper. Anything else wearing it glows with the lanterns.
pub fn spawn(
    commands: &mut Commands,
    meshes: &mut Assets<Mesh>,
    materials: &mut Assets<StandardMaterial>,
    valley: &Valley,
    centre: Vec3,
) -> Handle<StandardMaterial> {
    let mut pigment = |color| {
        materials.add(StandardMaterial {
            base_color: color,
            unlit: true,
            alpha_mode: AlphaMode::Blend,
            ..default()
        })
    };
    let palette = Palette {
        rain: pigment(Color::linear_rgba(0.62, 0.87, 1.3, 0.44)),
        gold: pigment(Color::linear_rgba(2.4, 1.65, 0.46, 0.82)),
        rose: pigment(Color::linear_rgba(1.9, 0.62, 0.59, 0.9)),
        paper: materials.add(StandardMaterial {
            base_color: Color::srgb(0.95, 0.56, 0.21),
            ..default()
        }),
    };
    // A fixed pool. Weather changes reuse the same meshes, materials and entities.
    let fleck = meshes.add(Sphere::new(0.5).mesh().ico(0).unwrap());
    let mut state = 1743_u32;
    let mut unit = || {
        state = state.wrapping_mul(1664525).wrapping_add(1013904223);
        (state >> 8) as f32 / 16777216.
    };
    for index in 0..DROPS {
        commands.spawn((
            RegionVisual,
            NotShadowCaster,
            Particle {
                index,
                seed: Vec3::new(unit(), unit(), unit()),
            },
            Mesh3d(fleck.clone()),
            MeshMaterial3d(palette.gold.clone()),
            Visibility::Hidden,
        ));
    }

    let cube = meshes.add(Cuboid::default());
    let frame = materials.add(Color::srgb(0.23, 0.12, 0.15));
    for (foot, lumens) in lamp_sites(valley, centre) {
        let hook = foot.transform_point(HOOK_M);
        let hung = |rest| Sway {
            hold: Hold::Lantern,
            rest,
            pivot: hook,
        };
        let light = foot * Transform::from_translation(PAPER_M);
        commands.spawn((RegionVisual, lantern(lumens), light, hung(light)));
        for LampPart { pose, paper, hangs } in lamp_parts() {
            let pose = foot * pose;
            let material = if paper { &palette.paper } else { &frame };
            let mut entity = commands.spawn((
                RegionVisual,
                NotShadowCaster,
                Mesh3d(cube.clone()),
                MeshMaterial3d(material.clone()),
                pose,
            ));
            if hangs {
                entity.insert(hung(pose));
            }
        }
    }
    let paper = palette.paper.clone();
    commands.insert_resource(palette);
    paper
}

fn fade(time: TimeOfDay, previous: Option<f32>, dt: f32) -> f32 {
    let target = f32::from(matches!(time, TimeOfDay::Dusk | TimeOfDay::Night));
    previous.map_or(target, |old| old + (target - old).clamp(-dt / 2., dt / 2.))
}

fn illuminate(
    sky: Res<Sky>,
    time: Res<Time>,
    suite: Option<Res<crate::qa::Suite>>,
    mut gain: Local<Option<f32>>,
    mut lights: Query<(&Lantern, &mut PointLight)>,
    palette: Res<Palette>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    let level = fade(
        sky.0.time,
        if suite.is_some() { None } else { *gain },
        time.delta_secs(),
    );
    if *gain == Some(level) && !palette.is_changed() {
        return;
    }
    *gain = Some(level);
    for (lamp, mut light) in &mut lights {
        light.intensity = lamp.0 * level;
    }
    if let Some(mut paper) = materials.get_mut(&palette.paper) {
        paper.emissive = LinearRgba::rgb(4. * level, 1.45 * level, 0.26 * level);
    }
}

type Flecks<'w, 's> = Query<
    'w,
    's,
    (
        &'static Particle,
        &'static mut Transform,
        &'static mut Visibility,
        &'static mut MeshMaterial3d<StandardMaterial>,
    ),
    (Without<Player>, Without<Chase>),
>;

fn animate(
    sky: Res<Sky>,
    time: Res<Time>,
    palette: Res<Palette>,
    player: Single<&Transform, With<Player>>,
    camera: Single<&Transform, With<Chase>>,
    mut particles: Flecks,
) {
    let rain = sky.0.weather >= Weather::Rain;
    let wind = match sky.0.weather {
        Weather::Clear => 0.23,
        Weather::Breeze => 0.95,
        Weather::Rain => 1.55,
        Weather::Storm => 3.6,
    };
    let t = time.elapsed_secs_wrapped();
    let anchor = player.translation;
    for (particle, mut pose, mut visible, mut material) in &mut particles {
        if !rain && particle.index >= MOTES {
            visible.set_if_neq(Visibility::Hidden);
            continue;
        }
        let seed = particle.seed;
        let phase = seed.z * 31. + t * (1.2 + seed.y);
        let (drift, rotation, size, tint) = if rain {
            let velocity = Vec3::new(wind, -9. - 4. * seed.x, 0.42);
            (
                velocity * t,
                Quat::from_rotation_arc(Vec3::NEG_Y, velocity.normalize()),
                Vec3::new(0.015, 0.28 + seed.z * 0.21, 0.015),
                &palette.rain,
            )
        } else {
            let petal = particle.index % 3 == 0;
            (
                Vec3::new(
                    wind * t + 0.32 * phase.sin(),
                    -0.28 * t + 0.31 * phase.cos(),
                    phase.sin() * 0.43,
                ),
                Quat::from_euler(EulerRot::XYZ, phase, phase * 1.4, phase * 0.7),
                if petal {
                    Vec3::new(0.048, 0.014, 0.098)
                } else {
                    Vec3::splat(0.027 + 0.013 * phase.cos())
                },
                if petal { &palette.rose } else { &palette.gold },
            )
        };
        // Wrap in world space so walking doesn't drag the field along with the camera.
        let span = Vec3::new(EXTENT_M, 8., EXTENT_M);
        let low = anchor - Vec3::new(EXTENT_M * 0.5, 1., EXTENT_M * 0.5);
        let point = low + (seed * span + drift - low).rem_euclid(span);
        let edge = (point - anchor).xz().length();
        let scale =
            (8. - edge).clamp(0., 1.) * (point.distance(camera.translation) - 0.85).clamp(0., 1.);
        if scale <= 0.01 {
            visible.set_if_neq(Visibility::Hidden);
            continue;
        }
        visible.set_if_neq(Visibility::Inherited);
        if material.0 != *tint {
            material.0 = tint.clone();
        }
        *pose = Transform {
            translation: point,
            rotation,
            scale: size * scale,
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::ecs::system::RunSystemOnce;

    #[test]
    fn wind_stays_bounded_and_rises_with_the_weather() {
        // 240 s at 20 Hz covers two whole gust cycles.
        let sweep = |level| (0..4800).map(move |i| EnvironmentWind::sample(level, i as f64 / 20.));
        let mut calmer = (0., 0.);
        for weather in [
            Weather::Clear,
            Weather::Breeze,
            Weather::Rain,
            Weather::Storm,
        ] {
            let level = WindLevel::of(weather);
            let (mut sum, mut peak, mut low) = (0., 0_f32, f32::MAX);
            let mut last: Option<Vec3> = None;
            for wind in sweep(level) {
                assert!(wind.velocity.is_finite() && wind.acceleration.is_finite());
                assert_eq!((wind.velocity.y, wind.acceleration.y), (0., SETTLE_MPS2));
                let speed = wind.velocity.length();
                assert!(speed < MAX_WIND_MPS, "{weather:?} {speed}");
                assert!(wind.push().length() < MAX_WIND_MPS * WIND_DRAG_PER_S);
                if let Some(last) = last.replace(wind.velocity) {
                    assert!(last.distance(wind.velocity) < 0.35, "{weather:?} jumped");
                }
                sum += speed;
                peak = peak.max(speed);
                low = low.min(speed);
            }
            let mean = sum / 4800.;
            println!("{weather:?}: {low:.2} to {peak:.2}, mean {mean:.2} m/s");
            assert!(
                mean > calmer.0 * 1.3 && peak > calmer.1 * 1.3,
                "{weather:?}"
            );
            assert!(low > 0. && peak > mean * 1.1, "{weather:?} never gusts");
            calmer = (mean, peak);
        }
        for preset in [WindPreset::Calm, WindPreset::Breeze, WindPreset::Gale] {
            let level = preset.level(Weather::Rain);
            assert!(sweep(level).all(|w| w.velocity.length() < MAX_WIND_MPS));
            assert_eq!(level, preset.level(Weather::Clear));
        }
        let calm = WindPreset::Calm.level(Weather::Storm);
        assert!(sweep(calm).all(|w| w.push() == Vec3::ZERO));
        for t in [f64::NAN, f64::INFINITY, -1e300, 1e300] {
            let wind = EnvironmentWind::sample(WindLevel::of(Weather::Storm), t);
            assert!(wind.velocity.is_finite() && wind.velocity.length() < MAX_WIND_MPS);
        }
        let wind = EnvironmentWind::default();
        assert_eq!(wind.acceleration, Vec3::new(0.75, -1.2, 0.35));
        assert!((wind.velocity * WIND_DRAG_PER_S).abs_diff_eq(wind.push(), 1e-6));
    }

    #[test]
    fn wind_eases_between_weathers_and_f7_cycles_back_to_the_weather() {
        let [clear, storm] = [Weather::Clear, Weather::Storm].map(WindLevel::of);
        let first = clear.toward(storm, 1. / 60.);
        assert!(first.mean_mps - clear.mean_mps < 0.1);
        let settled = (0..600).fold(clear, |level, _| level.toward(storm, 1. / 60.));
        assert_eq!(settled, storm);
        let calm = WindPreset::Calm.level(Weather::Storm);
        let stilled = (0..600).fold(storm, |level, _| level.toward(calm, 1. / 60.));
        assert_eq!(stilled, calm);
        assert_eq!(EnvironmentWind::sample(stilled, 7.).velocity, Vec3::ZERO);

        let mut world = World::new();
        world.init_resource::<WindPreset>();
        let mut seen = vec![];
        for _ in 0..4 {
            let mut keys = ButtonInput::<KeyCode>::default();
            keys.press(KeyCode::F7);
            world.insert_resource(keys);
            world.run_system_once(cycle_wind).unwrap();
            seen.push(*world.resource::<WindPreset>());
        }
        let [calm, breeze] = [WindPreset::Calm, WindPreset::Breeze];
        assert_eq!(seen, [calm, breeze, WindPreset::Gale, WindPreset::Weather]);
    }

    #[test]
    fn hanging_lanterns_clear_their_posts_walls_and_heads() {
        use crate::facade::{EAVE_M, tests::HEAD_ROOM_M};
        let corners = |pose: Transform| {
            (0..8).map(move |i| {
                let sign = |bit: i32| if i & bit == 0 { -0.5 } else { 0.5 };
                pose.transform_point(Vec3::new(sign(1), sign(2), sign(4)))
            })
        };
        let parts = lamp_parts();
        let (hung, frame): (Vec<_>, Vec<_>) = parts.iter().partition(|part| part.hangs);
        assert_eq!((hung.len(), frame.len()), (4, 3));
        for at in frame.iter().flat_map(|part| corners(part.pose)) {
            assert!(at.z + FORGE_POST_M > EAVE_M, "{at}");
        }
        // The post is the widest part of the frame below the arm.
        let post = frame[0].pose.scale.z / 2.;
        let mut gap = f32::MAX;
        for part in hung {
            let sway = Sway {
                hold: Hold::Lantern,
                rest: part.pose,
                pivot: HOOK_M,
            };
            for i in 0..32 {
                let air = Quat::from_rotation_y(i as f32 * TAU / 32.) * Vec3::X;
                for (speed, tick) in [0., 2.6, 6.5, 10., 1e6]
                    .into_iter()
                    .flat_map(|speed| (0..60).map(move |tick| (speed, tick)))
                {
                    for at in corners(sway.pose(air * speed, tick as f32 / 8.)) {
                        assert!(at.y >= HEAD_ROOM_M, "{at}");
                        assert!(at.y <= HOOK_M.y + 0.02, "{at}");
                        gap = gap.min(at.z - post);
                    }
                }
            }
        }
        println!("a full swing stops {gap:.3} m from the post");
        assert!(gap > 0.);
    }

    #[test]
    fn weather_reuses_pool_and_fades_lights() {
        let mut app = App::new();
        app.init_resource::<Time>()
            .init_resource::<Assets<Mesh>>()
            .init_resource::<Assets<StandardMaterial>>()
            .add_systems(
                Startup,
                |mut commands: Commands,
                 mut meshes: ResMut<Assets<Mesh>>,
                 mut materials: ResMut<Assets<StandardMaterial>>| {
                    let valley = Valley {
                        id: crate::REGION,
                        ground: bevy_symbios_ground::HeightMap::new(20, 20, 1.),
                        houses: vec![],
                    };
                    let at = Vec3::splat(8.);
                    spawn(&mut commands, &mut meshes, &mut materials, &valley, at);
                    commands.spawn((Player, Transform::from_translation(at)));
                    commands.spawn((
                        Chase {
                            yaw: 0.,
                            distance: 4.,
                        },
                        Transform::default(),
                    ));
                },
            );
        app.update();
        let world = app.world_mut();
        for weather in [
            Weather::Clear,
            Weather::Rain,
            Weather::Storm,
            Weather::Breeze,
        ] {
            let mut clock = WorldClock::at(42, 0);
            clock.weather = weather;
            clock.time = if weather >= Weather::Rain {
                TimeOfDay::Dusk
            } else {
                TimeOfDay::Morning
            };
            world.insert_resource(Sky(clock));
            world.run_system_once(animate).unwrap();
            world.run_system_once(illuminate).unwrap();
            let mut particles = world.query_filtered::<(&Transform, &Visibility), With<Particle>>();
            assert_eq!(particles.iter(world).count(), DROPS);
            let count = particles
                .iter(world)
                .filter(|(_, v)| **v != Visibility::Hidden)
                .count();
            assert!(count > 0);
            assert_eq!(count > MOTES, weather >= Weather::Rain);
            let mut lights = world.query::<&PointLight>();
            assert_eq!(lights.iter(world).count(), 2);
            assert!(
                lights
                    .iter(world)
                    .all(|l| (l.intensity > 0.) == (weather >= Weather::Rain))
            );
        }
        assert_eq!(fade(TimeOfDay::Dusk, Some(0.), 0.5), 0.25);
        assert_eq!(fade(TimeOfDay::Night, Some(0.75), 0.5), 1.);
        assert_eq!(fade(TimeOfDay::Dawn, Some(1.), 0.5), 0.75);
    }
}
