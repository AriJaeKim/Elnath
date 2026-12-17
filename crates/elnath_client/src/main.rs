//! Native preview of the same region exported by the offline CLI.
mod avatar;
mod fallback;
mod garden;
mod hud;
mod live;
mod online;
mod paint;
mod qa;
mod scenery;
mod silk;
mod smoke;

use bevy::{
    core_pipeline::tonemapping::Tonemapping,
    post_process::bloom::Bloom,
    prelude::*,
    render::{
        RenderPlugin,
        settings::{Backends, WgpuSettings},
    },
    winit::WinitSettings,
};
use bevy_symbios_ground::HeightMap;
use bevy_vrm1::prelude::{VrmPlugin, VrmaPlugin};
use elnath_core::{Building, RegionId};
use live::{Motion, RegionJournal};
use std::path::PathBuf;

const REGION: RegionId = RegionId {
    seed: 42,
    x: 0,
    z: 0,
};

#[derive(Default)]
struct Options {
    output: Option<PathBuf>,
    qa_suite: bool,
    avatar: Option<PathBuf>,
    connect: Option<std::net::SocketAddrV4>,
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
            if (flag == "--smoke" || flag == "--qa-suite") && options.output.is_none() {
                options.qa_suite = flag == "--qa-suite";
                options.output = Some(value);
            } else if flag == "--connect" && options.connect.is_none() {
                let addr: std::net::SocketAddrV4 = value.to_str()?.parse().ok()?;
                if !addr.ip().is_loopback() || addr.port() == 0 {
                    return None;
                }
                options.connect = Some(addr);
            } else if flag == "--avatar"
                && options.avatar.is_none()
                && value.extension()?.eq_ignore_ascii_case("vrm")
            {
                options.avatar = Some(value);
            } else {
                return None;
            }
        }
        (!(options.qa_suite && options.connect.is_some())).then_some(options)
    }
}

fn main() -> AppExit {
    let Some(Options {
        output,
        qa_suite,
        avatar,
        connect,
    }) = Options::parse(std::env::args_os().skip(1))
    else {
        eprintln!(
            "Usage: elnath_client [--connect 127.0.0.1:5000] [--avatar <file.vrm>] [--smoke <output_dir> | --qa-suite <output_dir>]"
        );
        return AppExit::error();
    };
    let mut app = App::new();
    avatar::register(&mut app, avatar.as_deref());
    let mut settings = WgpuSettings::default();
    if qa_suite {
        settings.backends = Some(Backends::VULKAN);
        if output.as_ref().unwrap().join("qa_report.json").exists() {
            eprintln!("QA report already exists. Choose a fresh output directory.");
            return AppExit::error();
        }
        let wardrobe = app.world().resource::<avatar::Wardrobe>();
        let Some(path) = wardrobe
            .player_path()
            .filter(|path| avatar.as_deref().is_none_or(|a| a == *path))
        else {
            eprintln!("QA requires the requested avatar or the default traveler fixture");
            return AppExit::error();
        };
        app.insert_resource(qa::Suite::new(path.to_owned()))
            .insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
                std::time::Duration::ZERO,
            ))
            .add_systems(Update, qa::stage_shot.after(follow));
    } else {
        app.add_systems(Startup, hud::spawn);
    }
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
                render_creation: settings.into(),
                synchronous_pipeline_compilation: output.is_some(),
                ..default()
            }),
        bevy_grass::GrassPlugin {
            settings: bevy_grass::GrassSettings {
                readback_interval: if output.is_some() { 4 } else { 0 },
                ..bevy_grass::GrassSettings::MEDIUM
            },
            ..default()
        },
        VrmPlugin,
        VrmaPlugin,
    ));
    if let Some(addr) = connect {
        app.insert_resource(WinitSettings::continuous());
        if let Err(reason) = online::join(&mut app, addr) {
            eprintln!("Could not join {addr}: {reason}");
            return AppExit::error();
        }
    }
    paint::register(&mut app);
    silk::register(&mut app);
    if let Some(dir) = output {
        app.insert_resource(WinitSettings::continuous())
            .add_plugins(smoke::Smoke(dir));
    }
    app.add_plugins(live::RegionPlugin)
        .add_systems(Startup, setup)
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
    slot: usize,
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
    grass: garden::GrassAssets,
    (wardrobe, assets): (Res<avatar::Wardrobe>, Option<Res<AssetServer>>),
    snapshot: Option<Res<online::Snapshot>>,
    mut toon: ResMut<Assets<bevy_vrm1::prelude::MToonMaterial>>,
) {
    let id = snapshot.as_ref().map_or(REGION, |s| s.region);
    let bundle = elnath_worldgen::generate(id).expect("valid zone region");
    let sim = snapshot
        .is_none()
        .then(|| elnath_sim::Simulation::new(&bundle, 1).expect("valid region spawn"));
    let mut region = bundle.region;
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
    grass.plant(&mut commands, &valley, &region);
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
            Tonemapping::TonyMcMapface,
            Bloom {
                intensity: 0.095,
                ..Bloom::NATURAL
            },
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
    let start = Motion::new(
        snapshot
            .as_ref()
            .map_or_else(|| sim.as_ref().unwrap().actor(0).unwrap(), |s| s.me),
    );
    let player = commands
        .spawn((
            Player,
            bevy_grass::GrassInteractor {
                radius: 0.48,
                max_height: Some(0.6),
                ..default()
            },
            Name::new("Traveler"),
            Visibility::default(),
            Transform::from_translation(start.current).with_rotation(Quat::from_rotation_y(0.34)),
            start,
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
    if let Some(sim) = sim {
        for (slot, resident) in sim.residents().iter().enumerate() {
            let motion = Motion::new(resident.position());
            let id = commands
                .spawn((
                    Resident { slot },
                    Name::new(resident.profile.name.clone()),
                    Transform::from_translation(motion.current),
                    motion,
                    Visibility::default(),
                ))
                .id();
            wardrobe.dress(
                &mut commands,
                id,
                gaze,
                Some(usize::from(resident.profile.home.slot)),
                assets.as_deref(),
                &avatars,
            );
        }
        commands.insert_resource(RegionJournal::new(sim));
    } else {
        commands.insert_resource(online::Cast::new(gaze, avatars));
    }
    commands.insert_resource(valley);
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
    fn qa_requires_one_solo_output() {
        let parse = |args: &[&str]| Options::parse(args.iter().map(std::ffi::OsString::from));
        let options = parse(&["--qa-suite", "test dir", "--avatar", "local.vrm"]).unwrap();
        assert!(options.qa_suite);
        assert_eq!(options.output.unwrap(), PathBuf::from("test dir"));
        assert_eq!(options.avatar.unwrap(), PathBuf::from("local.vrm"));
        for args in [
            &["--qa-suite"][..],
            &["--qa-suite", ""],
            &["--qa-suite", "--avatar", "local.vrm"],
            &["--qa-suite", "one", "--qa-suite", "two"],
            &["--smoke", "one", "--qa-suite", "two"],
            &["--qa-suite", "one", "--smoke", "two"],
            &["--qa-suite", "one", "--connect", "127.0.0.1:5000"],
            &["--connect", "127.0.0.1:5000", "--qa-suite", "one"],
        ] {
            assert!(parse(args).is_none(), "{args:?}");
        }
    }

    #[test]
    fn local_avatar_and_smoke_flags_compose() {
        let parse = |args: &[&str]| Options::parse(args.iter().map(std::ffi::OsString::from));
        assert!(parse(&[]).unwrap().connect.is_none());
        let remote = parse(&["--connect", "127.0.0.1:5000", "--smoke", "out"]).unwrap();
        assert_eq!(remote.connect.unwrap().port(), 5000);
        assert!(parse(&["--connect", "localhost"]).is_none());
        assert!(parse(&["--connect", "0.0.0.0:5000"]).is_none());
        assert!(parse(&["--connect", "127.0.0.1:5000", "--connect", "127.0.0.1:5001"]).is_none());
        let options = parse(&["--avatar", "my hero.vrm", "--smoke", "output"]).unwrap();
        assert_eq!(options.avatar.unwrap(), PathBuf::from("my hero.vrm"));
        assert_eq!(options.output.unwrap(), PathBuf::from("output"));
        assert!(parse(&["--avatar", "bad.glb"]).is_none());
        assert!(parse(&["--avatar"]).is_none());
        assert!(parse(&["--avatar", "a.vrm", "--avatar", "b.vrm"]).is_none());
    }
}
