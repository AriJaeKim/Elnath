//! Local effects follow the same presentation clock as the sun, including frozen QA shots.
use crate::{Chase, Player, RegionVisual, Valley};
use bevy::{light::NotShadowCaster, prelude::*};
use elnath_core::BuildingKind;
use elnath_sim::{TimeOfDay, Weather, WorldClock};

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
        );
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

/// Ground points and lumens of the plaza and forge lamps.
pub(crate) fn lamp_sites(valley: &Valley, centre: Vec3) -> Vec<(Vec3, f32)> {
    let plaza = [-1., 1.].map(|side| {
        let xz = centre.xz() + Vec2::new(3., 2.6) * side;
        (valley.point(xz), STREET_LUMENS)
    });
    let forges = valley
        .houses
        .iter()
        .filter(|house| house.kind == BuildingKind::Forge)
        .map(|house| {
            let [width, _, depth] = house.size_mm.map(|mm| mm as f32 / 1000.);
            let porch = Vec3::new(width * 0.32, 0., depth * 0.5 + 0.59);
            (Vec3::from_array(house.base.metres()) + porch, FORGE_LUMENS)
        });
    plaza.into_iter().chain(forges).collect()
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
    for (base, lumens) in lamp_sites(valley, centre) {
        let at = base + Vec3::Y * 2.25;
        commands.spawn((
            RegionVisual,
            lantern(lumens),
            Transform::from_translation(at),
        ));
        for (offset, size, material) in [
            (-1.25, Vec3::new(0.095, 2.1, 0.095), &frame),
            (-0.24, Vec3::new(0.44, 0.08, 0.44), &frame),
            (0., Vec3::new(0.33, 0.44, 0.33), &palette.paper),
            (0.27, Vec3::new(0.53, 0.12, 0.53), &frame),
        ] {
            commands.spawn((
                RegionVisual,
                NotShadowCaster,
                Mesh3d(cube.clone()),
                MeshMaterial3d(material.clone()),
                Transform::from_translation(at + Vec3::Y * offset).with_scale(size),
            ));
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
