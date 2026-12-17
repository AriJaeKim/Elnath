//! Native preview of the same region exported by the offline CLI.
mod avatar;
mod fallback;
mod garden;
mod hud;
mod paint;
mod scenery;
mod smoke;

use bevy::{prelude::*, render::RenderPlugin, winit::WinitSettings};
use bevy_symbios_ground::HeightMap;
use bevy_vrm1::prelude::{VrmPlugin, VrmaPlugin};
use elnath_core::{Building, RegionId};
use std::path::PathBuf;

const REGION: RegionId = RegionId {
    seed: 42,
    x: 0,
    z: 0,
};

#[derive(Default)]
struct Options {
    output: Option<PathBuf>,
    avatar: Option<PathBuf>,
}
impl Options {
    fn parse(mut args: impl Iterator<Item = std::ffi::OsString>) -> Option<Self> {
        let mut options = Self::default();
        while let Some(flag) = args.next() {
            let value = PathBuf::from(args.next()?);
            if value.as_os_str().is_empty() || value.as_os_str().to_string_lossy().starts_with("--")
            {
                return None;
            }
            if flag == "--smoke" && options.output.is_none() {
                options.output = Some(value);
            } else if flag == "--avatar"
                && options.avatar.is_none()
                && value.extension()?.eq_ignore_ascii_case("vrm")
            {
                options.avatar = Some(value);
            } else {
                return None;
            }
        }
        Some(options)
    }
}

fn main() -> AppExit {
    let Some(Options { output, avatar }) = Options::parse(std::env::args_os().skip(1)) else {
        eprintln!("Usage: elnath_client [--avatar <file.vrm>] [--smoke <output_dir>]");
        return AppExit::error();
    };
    let mut app = App::new();
    avatar::register(&mut app, avatar.as_deref());
    app.add_plugins((
        DefaultPlugins
            .set(WindowPlugin {
                primary_window: Some(Window {
                    title: "Elnath".into(),
                    visible: output.is_none(),
                    resolution: (1280, 720).into(),
                    ..default()
                }),
                ..default()
            })
            .set(RenderPlugin {
                synchronous_pipeline_compilation: output.is_some(),
                ..default()
            }),
        VrmPlugin,
        VrmaPlugin,
    ));
    paint::register(&mut app);
    if let Some(dir) = output {
        app.insert_resource(WinitSettings::continuous())
            .add_plugins(smoke::Smoke(dir));
    }
    app.add_systems(Startup, (setup, hud::spawn))
        .add_systems(Update, avatar::resident_colors)
        .add_systems(Update, (walk, visit, follow, hud::refresh).chain())
        .run()
}

#[derive(Resource)]
struct Valley {
    ground: HeightMap,
    houses: Vec<Building>,
}

impl Valley {
    fn point(&self, xz: Vec2) -> Vec3 {
        Vec3::new(xz.x, self.ground.get_height_at(xz.x, xz.y), xz.y)
    }

    fn clear(&self, xz: Vec2) -> bool {
        self.houses.iter().all(|house| {
            let offset = xz - Vec3::from_array(house.base.metres()).xz();
            let half = Vec3::from_array(house.size_mm.map(|mm| mm as f32 / 2000.)).xz();
            offset.abs().cmpgt(half + Vec2::splat(0.45)).any()
        })
    }
}

#[derive(Component)]
struct Player;
#[derive(Component)]
struct Resident {
    npc: elnath_core::Resident,
    home: Vec2,
    phase: f32,
}
#[derive(Component)]
struct Chase {
    yaw: f32,
    distance: f32,
}

fn setup(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<paint::Paint>>,
    wardrobe: Res<avatar::Wardrobe>,
    assets: Option<Res<AssetServer>>,
    mut toon: ResMut<Assets<bevy_vrm1::prelude::MToonMaterial>>,
) {
    let mut region = elnath_worldgen::generate(REGION)
        .expect("built-in preview region")
        .region;
    let side = usize::from(region.side);
    let mut ground = HeightMap::new(side, side, region.spacing_mm as f32 / 1000.);
    for (dst, mm) in ground.data_mut().iter_mut().zip(&region.heights_mm) {
        *dst = *mm as f32 / 1000.;
    }
    let centre = Vec3::from_array(region.settlement.centre.metres());
    let valley = Valley {
        ground,
        houses: std::mem::take(&mut region.settlement.buildings),
    };
    scenery::spawn(
        &mut commands,
        &mut meshes,
        &mut materials,
        &valley,
        centre,
        &region,
    );
    let avatars = fallback::Avatars::new(&mut meshes, &mut toon);
    let camera = commands
        .spawn((
            Camera3d::default(),
            Projection::Perspective(PerspectiveProjection {
                fov: 55_f32.to_radians(),
                ..default()
            }),
            DistanceFog {
                color: Color::srgb(0.77, 0.87, 1.),
                falloff: FogFalloff::Linear {
                    start: 8.,
                    end: 68.,
                },
                ..default()
            },
            Chase {
                yaw: 0.39,
                distance: 4.0,
            },
        ))
        .id();
    let start = valley.point(centre.xz() + Vec2::new(-1.89, 0.46));
    let player = commands
        .spawn((
            Player,
            Name::new("Traveler"),
            Visibility::default(),
            Transform::from_translation(start).with_rotation(Quat::from_rotation_y(0.34)),
        ))
        .id();
    wardrobe.dress(
        &mut commands,
        player,
        camera,
        None,
        assets.as_deref(),
        &avatars,
    );
    let gaze = commands
        .spawn((ChildOf(player), Transform::from_xyz(0., 1.52, 0.)))
        .id();
    let meeting = centre.xz() + Vec2::new(2.35, -1.2);
    let host = valley
        .houses
        .iter()
        .min_by_key(|house| {
            let delta = Vec3::from_array(house.base.metres()).xz() - meeting;
            delta.length_squared() as u32
        })
        .map(|house| house.id.slot);
    for house in &valley.houses {
        let base = Vec3::from_array(house.base.metres());
        let half = Vec3::from_array(house.size_mm.map(|mm| mm as f32 / 2000.));
        // The nearest host greets the traveler at the plaza.
        let home = if Some(house.id.slot) == host {
            meeting
        } else {
            base.xz() + Vec2::new(-1.4, half.z + 1.1)
        };
        let slot = usize::from(house.id.slot);
        let id = commands
            .spawn((
                Resident {
                    npc: house.resident.clone(),
                    home,
                    phase: slot as f32 * 1.8,
                },
                Name::new(house.resident.name.clone()),
                Transform::from_translation(valley.point(home)),
                Visibility::default(),
            ))
            .id();
        wardrobe.dress(
            &mut commands,
            id,
            gaze,
            Some(slot),
            assets.as_deref(),
            &avatars,
        );
    }
    commands.insert_resource(valley);
}

#[derive(Debug)]
struct Actions {
    movement: Vec2,
    orbit: f32,
    zoom: f32,
}

impl Actions {
    fn read(keys: &ButtonInput<KeyCode>) -> Self {
        use KeyCode::*;
        let axis = |minus, plus| f32::from(keys.pressed(plus)) - f32::from(keys.pressed(minus));
        Self {
            movement: Vec2::new(axis(KeyA, KeyD), axis(KeyW, KeyS)).normalize_or_zero(),
            orbit: axis(KeyE, KeyQ),
            zoom: axis(ArrowUp, ArrowDown),
        }
    }
}

fn walk(
    time: Res<Time>,
    keys: Res<ButtonInput<KeyCode>>,
    valley: Res<Valley>,
    mut camera: Single<&mut Chase>,
    mut player: Single<&mut Transform, With<Player>>,
) {
    let actions = Actions::read(&keys);
    let dt = time.delta_secs();
    camera.yaw += actions.orbit * 1.8 * dt;
    camera.distance = (camera.distance + actions.zoom * 6. * dt).clamp(3., 13.);
    let delta = Vec2::from_angle(-camera.yaw).rotate(actions.movement) * (4.5 * dt);
    if delta != Vec2::ZERO {
        let limit = (valley.ground.width() - 1) as f32 * valley.ground.scale();
        let mut target = player.translation.xz();
        for step in [Vec2::X * delta.x, Vec2::Y * delta.y] {
            let next = (target + step).clamp(Vec2::ONE, Vec2::splat(limit - 1.));
            if valley.clear(next) {
                target = next;
            }
        }
        player.translation = valley.point(target);
        player.rotation = Quat::from_rotation_y(delta.x.atan2(delta.y));
    }
}

fn visit(
    time: Res<Time>,
    valley: Res<Valley>,
    player: Single<&Transform, With<Player>>,
    mut residents: Query<(&mut Resident, &mut Transform), Without<Player>>,
) {
    for (mut resident, mut pose) in &mut residents {
        let offset = player.translation - pose.translation;
        if offset.length_squared() < 25. {
            pose.rotation = Quat::from_rotation_y(offset.x.atan2(offset.z));
        } else {
            resident.phase += time.delta_secs() * 0.65;
            let t = resident.phase;
            let next = resident.home + Vec2::X * t.sin() * 1.2;
            let xz = pose.translation.xz().move_towards(next, time.delta_secs());
            pose.translation = valley.point(xz);
            pose.rotation = Quat::from_rotation_y(t.cos());
        }
    }
}

fn follow(
    player: Single<&Transform, With<Player>>,
    camera: Single<(&Chase, &mut Transform), Without<Player>>,
    valley: Res<Valley>,
) {
    let (chase, mut camera) = camera.into_inner();
    let rotation = Quat::from_rotation_y(chase.yaw);
    let mut focus = player.translation + Vec3::Y * 1.95;
    let back = rotation * Vec3::Z;
    // Shorten the boom before it passes through a wall.
    let mut distance = chase.distance;
    for i in 1..=32 {
        let d = chase.distance * i as f32 / 32.;
        if !valley.clear((focus + back * d).xz()) {
            distance = (d - 0.2).max(0.6);
            break;
        }
    }
    focus.y -= (7.2 - distance).clamp(0., 4.2) * 0.22;
    let rise = 0.113 * distance + (distance - 7.).max(0.) * 0.37;
    let eye = focus + back * distance + Vec3::Y * rise;
    let shoulder = rotation * Vec3::X * distance.min(7.2) * 0.21;
    *camera = Transform::from_translation(eye).looking_at(focus + shoulder, Vec3::Y);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_spawns_on_clear_ground_with_a_nearby_resident() {
        let mut app = App::new();
        app.init_resource::<avatar::Wardrobe>()
            .init_resource::<Assets<Mesh>>()
            .init_resource::<Time>()
            .init_resource::<Assets<Image>>()
            .init_resource::<Assets<paint::Paint>>()
            .init_resource::<Assets<bevy_vrm1::prelude::MToonMaterial>>()
            .add_systems(Startup, (setup, hud::spawn))
            .add_systems(Update, hud::refresh);
        app.update();
        let world = app.world_mut();
        let pos = world
            .query_filtered::<&Transform, With<Player>>()
            .single(world)
            .unwrap()
            .translation;
        let residents = world
            .query::<(&Resident, &Transform)>()
            .iter(world)
            .map(|(_, t)| t.translation)
            .collect::<Vec<_>>();
        let valley = world.resource::<Valley>();
        assert_eq!(residents.len(), valley.houses.len());
        assert!(residents.iter().any(|p| p.distance(pos) <= 8.));
        for p in residents.into_iter().chain([pos]) {
            assert!(valley.clear(p.xz()));
            assert_eq!(valley.point(p.xz()), p);
            assert!(p.xz().min_element() >= 0.);
            assert!(
                p.xz().max_element() <= (valley.ground.width() - 1) as f32 * valley.ground.scale()
            );
        }
        let profile = world
            .query::<(&Resident, &Transform)>()
            .iter(world)
            .min_by(|a, b| {
                a.1.translation
                    .distance(pos)
                    .total_cmp(&b.1.translation.distance(pos))
            })
            .unwrap()
            .0
            .npc
            .clone();
        let lines = world
            .query::<&Text>()
            .iter(world)
            .map(|t| t.0.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        for expected in [
            "12:00".to_owned(),
            profile.name,
            format!(
                "{:?}  /  {:?}",
                profile.npc.personality, profile.secondary_trait
            ),
            profile.daily_drive,
            "Settled on lot".to_owned(),
        ] {
            assert!(lines.contains(&expected), "missing {expected} in {lines}");
        }
    }

    #[test]
    fn local_avatar_and_smoke_flags_compose() {
        let parse = |args: &[&str]| Options::parse(args.iter().map(std::ffi::OsString::from));
        let options = parse(&["--avatar", "my hero.vrm", "--smoke", "output"]).unwrap();
        assert_eq!(options.avatar.unwrap(), PathBuf::from("my hero.vrm"));
        assert_eq!(options.output.unwrap(), PathBuf::from("output"));
        assert!(parse(&["--avatar", "bad.glb"]).is_none());
        assert!(parse(&["--avatar"]).is_none());
        assert!(parse(&["--avatar", "a.vrm", "--avatar", "b.vrm"]).is_none());
    }

    #[test]
    fn movement_is_normalized_and_opposites_cancel() {
        let mut keys = ButtonInput::default();
        keys.press(KeyCode::KeyW);
        keys.press(KeyCode::KeyD);
        assert!((Actions::read(&keys).movement.length() - 1.).abs() < 1e-6);
        keys.press(KeyCode::KeyA);
        keys.press(KeyCode::KeyS);
        keys.press(KeyCode::KeyE);
        assert_eq!(Actions::read(&keys).movement, Vec2::ZERO);
        assert_eq!(Actions::read(&keys).orbit, -1.);
    }
}
