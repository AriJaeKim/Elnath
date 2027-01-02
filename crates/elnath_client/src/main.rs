//! Native preview of the same region exported by the offline CLI.
mod ajian_gestures;
mod atmosphere;
mod avatar;
#[cfg(test)]
mod case_gauge;
mod cone;
mod customizer;
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "detail::mist legacy FogVolume helper replaced by analytic cone pass; kept for cone parity test until detail.rs cleanup"
    )
)]
mod detail;
mod dialogue;
mod exposure;
mod expression;
mod facade;
mod fade;
mod fallback;
mod fitting;
mod framing;
mod garden;
mod glyphs;
#[cfg(test)]
mod heap;
mod help;
mod holdout;
mod horizon;
mod hud;
mod ik;
mod impostor;
mod input;
mod introspect;
mod live;
mod locomotion;
mod look;
mod masonry;
mod mesh_lod;
mod motion_qa;
mod mp3;
mod music;
mod music_bus;
mod npc_llm;
mod online;
mod paint;
mod photo_export;
mod practice;
mod qa;
mod render_qa;
mod room;
mod scaffold;
mod scenery;
mod secondary;
mod shaders;
mod shake;
mod silk;
mod smoke;
mod sound;
mod stamina;
mod street;
mod svf_gi;
mod sway;
mod tea;
mod trails;
mod vfx;
mod viseme;
mod voice;
mod water;

use bevy::{
    anti_alias::smaa::{Smaa, SmaaPreset},
    core_pipeline::tonemapping::Tonemapping,
    post_process::bloom::Bloom,
    prelude::*,
    render::{
        RenderPlugin,
        settings::{Backends, WgpuSettings},
        view::{ColorGrading, ColorGradingGlobal},
    },
    winit::WinitSettings,
};
use bevy_symbios_ground::HeightMap;
use bevy_vrm1::prelude::{VrmPlugin, VrmaPlugin};
use elnath_core::{Building, Region, RegionId};
use live::{Motion, RegionJournal};
use std::path::PathBuf;

const REGION: RegionId = RegionId {
    seed: 42,
    x: 0,
    z: 0,
};

#[derive(Default)]
struct Options {
    locale: Option<String>,
    output: Option<PathBuf>,
    save: Option<PathBuf>,
    qa_suite: bool,
    motion_qa: bool,
    render_qa: bool,
    render_qa_part: Option<render_qa::Part>,
    holdout: bool,
    secondary: Option<secondary::Mode>,
    render_style: Option<silk::RenderStyleMode>,
    detail: Option<detail::Detail>,
    expect_inventory: Option<[usize; 3]>,
    avatar: Option<PathBuf>,
    voice: Option<PathBuf>,
    voice_cues: Option<PathBuf>,
    profile: Option<PathBuf>,
    overlay: Option<PathBuf>,
    connect: Option<std::net::SocketAddrV4>,
    token: Option<elnath_net::SeatToken>,
    connect_token: Option<elnath_net::ConnectToken>,
    inspect: Option<PathBuf>,
    inspect_live: Option<u16>,
    inspect_page: Option<introspect::Query>,
    inspect_events: Option<introspect::Filter>,
    photo: Option<PathBuf>,
}
pub(crate) enum CliAction {
    Help,
    Version,
    Run(Box<Options>),
}

impl Options {
    pub(crate) fn parse_cli(
        mut args: impl Iterator<Item = std::ffi::OsString>,
    ) -> Option<CliAction> {
        let mut options = Self::default();
        while let Some(flag) = args.next() {
            if flag == "--help" || flag == "-h" {
                return Some(CliAction::Help);
            }
            if flag == "--version" || flag == "-V" {
                return Some(CliAction::Version);
            }
            let value = PathBuf::from(args.next()?);
            if value.as_os_str().is_empty() || value.as_os_str().to_string_lossy().starts_with("--")
            {
                return None;
            }
            if flag == "--locale" && options.locale.is_none() {
                options.locale = Some(value.to_string_lossy().into_owned());
            } else if flag == "--save" && options.save.is_none() {
                options.save = Some(value);
            } else if flag == "--expect-inventory" && options.expect_inventory.is_none() {
                let mut fields = value.to_str()?.split(':');
                let mut counts = [0; 3];
                for count in &mut counts {
                    *count = fields.next()?.parse().ok()?;
                }
                if fields.next().is_some() {
                    return None;
                }
                options.expect_inventory = Some(counts);
            } else if flag == "--secondary" && options.secondary.is_none() {
                options.secondary = Some(match value.to_str()? {
                    "stock" => secondary::Mode::Stock,
                    "xpbd" => secondary::Mode::Xpbd,
                    _ => return None,
                });
            } else if flag == "--render-style" && options.render_style.is_none() {
                options.render_style = Some(silk::RenderStyleMode::parse(value.to_str()?)?);
            } else if flag == "--detail" && options.detail.is_none() {
                options.detail = Some(detail::Detail::parse(value.to_str()?)?);
            } else if (flag == "--smoke"
                || flag == "--qa-suite"
                || flag == "--qa-holdout"
                || flag == "--motion-qa"
                || flag == "--render-qa")
                && options.output.is_none()
            {
                options.holdout = flag == "--qa-holdout";
                options.qa_suite = flag == "--qa-suite" || flag == "--qa-holdout";
                options.motion_qa = flag == "--motion-qa";
                options.render_qa = flag == "--render-qa";
                options.output = Some(value);
            } else if flag == "--render-qa-part" && options.render_qa_part.is_none() {
                options.render_qa_part = Some(render_qa::Part::parse(value.to_str()?)?);
            } else if flag == "--connect" && options.connect.is_none() {
                let addr: std::net::SocketAddrV4 = value.to_str()?.parse().ok()?;
                if !addr.ip().is_loopback() || addr.port() == 0 {
                    return None;
                }
                options.connect = Some(addr);
            } else if flag == "--connect-token-file" && options.connect_token.is_none() {
                options.connect_token = Some(
                    elnath_net::load_connect_token_file(&value)
                        .map_err(|reason| eprintln!("Connect token file: {reason}"))
                        .ok()?,
                );
            } else if flag == "--token" && options.token.is_none() {
                options.token = Some(elnath_net::SeatToken::from_hex(value.to_str()?).ok()?);
            } else if flag == "--inspect-json"
                && options.inspect.is_none()
                && value.extension()?.eq_ignore_ascii_case("json")
            {
                options.inspect = Some(value);
            } else if flag == "--inspect-live" && options.inspect_live.is_none() {
                options.inspect_live = Some(value.to_str()?.parse().ok()?);
            } else if flag == "--inspect-page" && options.inspect_page.is_none() {
                options.inspect_page = Some(introspect::Query::parse(value.to_str()?)?);
            } else if flag == "--inspect-events" && options.inspect_events.is_none() {
                options.inspect_events = Some(introspect::Filter::parse(value.to_str()?)?);
            } else if flag == "--photo"
                && options.photo.is_none()
                && value.extension()?.eq_ignore_ascii_case("png")
            {
                options.photo = Some(value);
            } else if flag == "--voice-pcm" && options.voice.is_none() {
                options.voice = Some(value);
            } else if flag == "--voice-cues" && options.voice_cues.is_none() {
                options.voice_cues = Some(value);
            } else if flag == "--profile"
                && options.profile.is_none()
                && value.extension()?.eq_ignore_ascii_case("json")
            {
                options.profile = Some(value);
            } else if flag == "--overlay"
                && options.overlay.is_none()
                && value.extension()?.eq_ignore_ascii_case("vrm")
            {
                options.overlay = Some(value);
            } else if flag == "--avatar"
                && options.avatar.is_none()
                && value.extension()?.eq_ignore_ascii_case("vrm")
            {
                options.avatar = Some(value);
            } else {
                return None;
            }
        }
        if let Some(token) = &options.connect_token {
            if options.connect.is_some() || options.token.is_some() {
                return None;
            }
            options.connect = Some(elnath_net::loopback_connect_addr(token)?);
        }
        let qa = options.qa_suite || options.motion_qa || options.render_qa;
        let solo_only = options.save.is_some() || qa;
        (!(solo_only && options.connect.is_some()
            || options.expect_inventory.is_some() && !options.motion_qa
            || options.render_qa_part.is_some() && !options.render_qa
            || qa && options.save.is_some()
            || options.token.is_some() && options.connect.is_none()
            || options.inspect.is_some() && options.output.is_none()
            // A capture holds the camera, so it has no photo mode.
            || options.photo.is_some() && options.output.is_some()
            || (options.inspect_page.is_some() || options.inspect_events.is_some())
                && options.inspect.is_none()
                && options.inspect_live.is_none()
            || options.voice_cues.is_some() && options.voice.is_none()))
        .then(|| CliAction::Run(Box::new(options)))
    }

    #[cfg(test)]
    fn parse(args: impl Iterator<Item = std::ffi::OsString>) -> Option<Self> {
        match Self::parse_cli(args) {
            Some(CliAction::Run(options)) => Some(*options),
            _ => None,
        }
    }
}

fn main() -> AppExit {
    let Options {
        locale,
        output,
        save,
        qa_suite,
        motion_qa,
        render_qa,
        render_qa_part,
        holdout,
        secondary,
        render_style,
        detail,
        expect_inventory,
        avatar,
        voice,
        voice_cues,
        profile,
        overlay,
        connect,
        token,
        connect_token,
        inspect,
        inspect_live,
        inspect_page,
        inspect_events,
        photo,
    } = match Options::parse_cli(std::env::args_os().skip(1)) {
        Some(CliAction::Help) => {
            println!("{}", help::cli_help());
            return AppExit::Success;
        }
        Some(CliAction::Version) => {
            println!("{}", help::cli_version());
            return AppExit::Success;
        }
        Some(CliAction::Run(options)) => *options,
        None => {
            eprintln!("{}", help::cli_error());
            return AppExit::error();
        }
    };
    let mut app = App::new();
    app.insert_resource(secondary.unwrap_or_default());
    app.insert_resource(render_style.unwrap_or_default());
    app.insert_resource(detail.unwrap_or_default());
    if let Some(tag) = locale {
        app.insert_resource(dialogue::Speech::new(&tag));
    }
    if connect.is_none() {
        let atlas = match elnath_net::load_atlas(save.as_deref(), REGION.seed, 1) {
            Ok(atlas) if atlas.actors() == 1 => atlas,
            Ok(_) => {
                eprintln!("Solo play requires a one-player atlas");
                return AppExit::error();
            }
            Err(reason) => {
                eprintln!("Could not load world: {reason}");
                return AppExit::error();
            }
        };
        app.insert_resource(RegionJournal::new(atlas));
        if let Some(path) = save {
            elnath_net::enable_saves::<RegionJournal>(&mut app, path);
        }
    }
    let preview_profile = profile.is_some();
    let profile = match customizer::load(profile.as_deref(), overlay.as_deref()) {
        Ok(p) => p,
        Err(reason) => {
            eprintln!("{reason}");
            return AppExit::error();
        }
    };
    avatar::register(
        &mut app,
        avatar.as_deref(),
        profile.local_overlay.as_deref(),
    );
    app.insert_resource(customizer::Studio::new(profile));
    let mut settings = WgpuSettings::default();
    if qa_suite || motion_qa || render_qa {
        settings.backends = Some(Backends::VULKAN);
        let wardrobe = app.world().resource::<avatar::Wardrobe>();
        let Some(path) = wardrobe
            .player_path()
            .filter(|path| avatar.as_deref().is_none_or(|a| a == *path))
        else {
            eprintln!("QA requires the requested avatar or a shipped fixture");
            return AppExit::error();
        };
        let path = path.to_owned();
        app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
            std::time::Duration::ZERO,
        ));
        if motion_qa {
            if secondary == Some(secondary::Mode::Xpbd)
                && path.with_extension("secondary.json").exists()
            {
                settings.features |= bevy::render::settings::WgpuFeatures::VERTEX_WRITABLE_STORAGE;
            }
            match motion_qa::Run::new(
                &path,
                output.as_ref().unwrap(),
                expect_inventory,
                secondary.unwrap_or_default(),
            ) {
                Ok(run) => {
                    app.insert_resource(run);
                }
                Err(err) => {
                    eprintln!("Cannot start motion QA: {err}");
                    return AppExit::error();
                }
            }
        } else if render_qa {
            match render_qa::Run::new(&path, output.as_ref().unwrap(), render_qa_part) {
                Ok(run) => {
                    // The suite marker stages the scene and holds its light.
                    app.insert_resource(run)
                        .insert_resource(qa::Suite::new(path));
                }
                Err(err) => {
                    eprintln!("Cannot start render QA: {err}");
                    return AppExit::error();
                }
            }
        } else {
            let avatar = std::path::Path::new(&path);
            let sweep = match holdout.then(|| motion_qa::sha256(avatar)).transpose() {
                Ok(hash) => hash.map(holdout::Sweep::new),
                Err(err) => {
                    eprintln!("Cannot read the QA avatar: {err}");
                    return AppExit::error();
                }
            };
            let mut suite = qa::Suite::new(path);
            if sweep.is_some() {
                suite.sweep = sweep;
                app.add_systems(Startup, holdout::backdrop.after(stream));
                holdout::register(&mut app);
            }
            app.insert_resource(suite)
                .add_systems(Update, qa::stage_shot.after(follow))
                .add_systems(
                    PostUpdate,
                    (
                        qa::hold_eyes_open::<silk::Aster>,
                        qa::hold_eyes_open::<silk::CustomAvatar>,
                    )
                        .before(bevy_vrm1::prelude::VrmSystemSets::Expressions),
                );
        }
    } else {
        app.add_systems(Startup, hud::spawn);
    }
    if let Some(dir) = &output {
        let world = app.world();
        let portrait = connect.is_none() && world.resource::<avatar::Wardrobe>().player_is_aster();
        if let Err(err) = smoke::check_output(dir, world.get_resource::<qa::Suite>(), portrait) {
            eprintln!("Cannot start capture: {err}. Choose a fresh output directory.");
            return AppExit::error();
        }
    }
    if let Some(path) = inspect {
        if let Err(err) = introspect::check_output(&path) {
            eprintln!("Cannot inspect to {}: {err}", path.display());
            return AppExit::error();
        }
        introspect::register(
            &mut app,
            path,
            inspect_page.unwrap_or_default(),
            inspect_events.unwrap_or_default(),
        );
    }
    if let Err(err) = introspect::register_live(
        &mut app,
        inspect_live,
        inspect_page.unwrap_or_default(),
        inspect_events.unwrap_or_default(),
    ) {
        eprintln!("Cannot start live inspection: {err}");
        return AppExit::error();
    }
    if let Some(path) = &photo
        && let Err(err) = introspect::check_output(path)
    {
        eprintln!("Cannot write the photo: {err}. Choose a new file.");
        return AppExit::error();
    }
    shaders::watch(&mut app, output.is_some());
    app.add_plugins((
        DefaultPlugins
            .set(secondary::soft_tissue::gltf_plugin())
            .set(bevy::log::LogPlugin {
                custom_layer: introspect::recorder,
                ..default()
            })
            .set(WindowPlugin {
                primary_window: Some(Window {
                    title: "Elnath".into(),
                    visible: output.is_none(),
                    resolution: if render_qa {
                        render_qa::SIZE.into()
                    } else {
                        (1280, 720).into()
                    },
                    // GPU clocks drop when a frame waits for the display.
                    present_mode: if render_qa {
                        bevy::window::PresentMode::AutoNoVsync
                    } else {
                        default()
                    },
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
        if let Err(reason) = online::join(&mut app, addr, token, connect_token) {
            eprintln!("Could not join {addr}: {reason}");
            return AppExit::error();
        }
    }
    sound::register(&mut app, output.is_some());
    help::register(&mut app, output.is_some());
    if let Some(path) = voice
        && let Err(reason) =
            voice::register(&mut app, &path, voice_cues.as_deref(), output.is_some())
    {
        eprintln!("Voice playback unavailable: {reason}");
        return AppExit::error();
    }
    paint::register(&mut app);
    water::register(&mut app);
    framing::register(&mut app);
    photo_export::register(&mut app, photo);
    // The suites hold time still, so a burst would hang in every picture.
    if !(qa_suite || motion_qa || render_qa) {
        vfx::register(&mut app);
    }
    fade::register(&mut app);
    masonry::register(&mut app);
    room::register(&mut app);
    detail::register(&mut app);
    cone::register(&mut app);
    svf_gi::register(&mut app);
    exposure::register(&mut app);
    trails::register(&mut app);
    silk::register(&mut app);
    fitting::register(&mut app);
    secondary::register(&mut app);
    app.add_plugins(mesh_lod::MeshLodPlugin {
        blocking: output.is_some(),
    });
    if let Some(dir) = output {
        app.insert_resource(WinitSettings::continuous())
            .add_plugins(smoke::Smoke(dir, preview_profile));
    }
    app.add_plugins((live::RegionPlugin, horizon::HorizonPlugin))
        .add_systems(Startup, (setup, stream).chain())
        .run()
}

#[derive(Resource)]
struct Valley {
    id: RegionId,
    ground: HeightMap,
    houses: Vec<Building>,
}

impl Valley {
    fn new(region: &Region) -> Self {
        Self {
            id: region.id,
            ground: scenery::height_map(region),
            houses: region.settlement.buildings.clone(),
        }
    }

    fn point(&self, xz: Vec2) -> Vec3 {
        Vec3::new(xz.x, self.ground.get_height_at(xz.x, xz.y), xz.y)
    }

    const HOUSE_CLEARANCE_M: f32 = 0.45;

    /// Physical footprints. Callers add their own clearance.
    fn house_bounds(&self) -> impl Iterator<Item = (Vec2, Vec2)> {
        self.houses.iter().map(|house| {
            let center = Vec3::from_array(house.base.metres()).xz();
            let half = Vec3::from_array(house.size_mm.map(|mm| mm as f32 / 2000.)).xz();
            (center, half)
        })
    }

    fn clear(&self, xz: Vec2) -> bool {
        self.house_bounds().all(|(center, half)| {
            (xz - center)
                .abs()
                .cmpgt(half + Self::HOUSE_CLEARANCE_M)
                .any()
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

#[derive(Component)]
struct RegionVisual;

/// AgX mutes the painted palette a little. This gives the saturation back and
/// changes nothing else. Bevy applies contrast around 0.5 in linear light, so
/// any value above 1 crushes dark roofs and cloth to pure hues.
fn grading() -> ColorGrading {
    ColorGrading {
        global: ColorGradingGlobal {
            post_saturation: 1.1,
            ..default()
        },
        ..default()
    }
}

/// Ultra halves the contrast an edge needs (0.05 against 0.1) and doubles the
/// search, which catches dark hair and cloth against a dark street. Low detail
/// keeps High. The render style never changes it.
fn smaa_preset(detail: detail::Detail) -> SmaaPreset {
    match detail {
        detail::Detail::Full => SmaaPreset::Ultra,
        detail::Detail::Low => SmaaPreset::High,
    }
}

/// Matches SMAA to the detail level from `--detail` or F9.
fn smooth_edges(detail: Res<detail::Detail>, mut cameras: Query<(&mut Smaa, Ref<Chase>)>) {
    for (mut smaa, chase) in &mut cameras {
        if detail.is_changed() || chase.is_added() {
            smaa.preset = smaa_preset(*detail);
        }
    }
}

fn setup(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    wardrobe: avatar::DressingRoom,
    snapshot: Option<Res<online::Snapshot>>,
    journal: Option<Res<RegionJournal>>,
    mut toon: ResMut<Assets<bevy_vrm1::prelude::MToonMaterial>>,
) {
    let avatars = fallback::Avatars::new(&mut meshes, &mut toon);
    let camera = commands
        .spawn((
            Camera3d::default(),
            (Tonemapping::AgX, grading()),
            // Screen-space effects read single-sample depth, so SMAA smooths
            // the edges instead of MSAA. `smooth_edges` follows F9.
            (
                Msaa::Off,
                Smaa {
                    preset: smaa_preset(detail::Detail::default()),
                },
            ),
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
            .map_or_else(|| journal.unwrap().sim().actor(0).unwrap(), |s| s.me),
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
    wardrobe.dress(&mut commands, player, camera, None, &avatars);
    let gaze = commands
        .spawn((ChildOf(player), Transform::from_xyz(0., 1.52, 0.)))
        .id();
    commands.insert_resource(online::Cast::new(gaze, avatars));
}

/// Keep one return trip warm. Only the deterministic field handles and
/// lighting bake survive, never the grass entity or the previous lamps.
#[derive(Resource)]
struct PreviousRegion {
    id: RegionId,
    field: bevy_grass::GrassField,
    svf: svf_gi::PlazaSvfGi,
}

#[derive(bevy::ecs::system::SystemParam)]
struct Crossing<'w, 's> {
    current: Option<Res<'w, Valley>>,
    palette: Option<Res<'w, atmosphere::Palette>>,
    field: Query<'w, 's, &'static bevy_grass::GrassField, With<RegionVisual>>,
    svf: Option<Res<'w, svf_gi::PlazaSvfGi>>,
    previous: Option<Res<'w, PreviousRegion>>,
    old: Query<'w, 's, Entity, With<RegionVisual>>,
}

type RegionAssets<'w> = (
    ResMut<'w, Assets<Mesh>>,
    ResMut<'w, Assets<paint::Paint>>,
    ResMut<'w, Assets<masonry::Masonry>>,
    garden::GrassAssets<'w>,
    (
        ResMut<'w, Assets<StandardMaterial>>,
        ResMut<'w, Assets<fade::Pane>>,
        Option<ResMut<'w, Assets<room::RoomMaterial>>>,
    ),
    Option<ResMut<'w, Assets<cone::GaslampConeUniform>>>,
);

// Runs before the next input tick, including when multiple ticks share a frame.
// The camera, traveler, gaze target and HUD persist across region changes.
fn stream(
    mut commands: Commands,
    (
        mut meshes,
        mut materials,
        mut masonry,
        grass,
        (mut standard, mut panes, mut rooms),
        mut cones,
    ): RegionAssets,
    dressing: online::Dressing,
    snapshot: Option<Res<online::Snapshot>>,
    (journal, horizon): (Option<Res<RegionJournal>>, Option<ResMut<horizon::Horizon>>),
    crossing: Crossing,
) {
    let id = snapshot
        .as_ref()
        .map_or_else(|| journal.as_ref().unwrap().region(), |s| s.region);
    if crossing.current.as_ref().is_some_and(|v| v.id == id) {
        return;
    }
    let cached = crossing.previous.as_deref().filter(|prev| prev.id == id);
    if let (Some(current), Ok(field), Some(svf)) = (
        crossing.current.as_deref(),
        crossing.field.single(),
        crossing.svf.as_deref(),
    ) {
        commands.insert_resource(PreviousRegion {
            id: current.id,
            field: field.clone(),
            svf: svf.clone(),
        });
    }
    for entity in &crossing.old {
        commands.entity(entity).despawn();
    }
    // The horizon usually holds the region already. Either way it is the same.
    let ready = horizon.as_ref().and_then(|horizon| horizon.tile(id));
    let generated = ready
        .is_none()
        .then(|| elnath_worldgen::generate(id).expect("valid zone region"));
    let region = &ready.as_deref().or(generated.as_ref()).unwrap().region;
    if let Some(snapshot) = snapshot.as_ref() {
        // Rebuild collision data and discard pose history across world seams.
        let prediction = elnath_net::Prediction::new(region, &snapshot.owner)
            .expect("valid zone collision terrain");
        let terrain =
            elnath_sim::MovementTerrain::new(region).expect("valid zone collision terrain");
        commands.insert_resource(online::Presentation::new(
            snapshot.region,
            prediction,
            terrain,
        ));
    }
    let centre = Vec3::from_array(region.settlement.centre.metres());
    let valley = Valley::new(region);
    let glazing = atmosphere::spawn(
        &mut commands,
        &mut meshes,
        (&mut standard, &mut panes, rooms.as_deref_mut()),
        cones.as_deref_mut(),
        &valley,
        centre,
        (crossing.palette.as_deref(), cached.map(|prev| &prev.svf)),
    );
    grass.plant(
        &mut commands,
        &valley,
        region,
        cached.map(|prev| &prev.field),
    );
    scenery::spawn(
        &mut commands,
        &mut meshes,
        (&mut materials, &mut masonry),
        &valley,
        centre,
        region,
        glazing,
    );
    if let Some(journal) = journal {
        let sim = journal.sim();
        for (slot, resident) in sim.residents().iter().enumerate() {
            let motion = Motion::new(resident.position());
            let id = commands
                .spawn((
                    RegionVisual,
                    Resident { slot },
                    Name::new(resident.profile.name.clone()),
                    Transform::from_translation(motion.current),
                    motion,
                    Visibility::default(),
                ))
                .id();
            dressing.dress(&mut commands, id, usize::from(resident.profile.home.slot));
        }
    }
    if let (Some(mut horizon), Some(generated)) = (horizon, generated) {
        horizon::Horizon::remember(&mut horizon, generated);
    }
    commands.insert_resource(valley);
}

fn follow(
    player: Single<&Transform, With<Player>>,
    camera: Single<(&Chase, &mut Transform), Without<Player>>,
    valley: Res<Valley>,
    mut director: framing::Director,
) {
    let (chase, mut camera) = camera.into_inner();
    let rotation = Quat::from_rotation_y(chase.yaw);
    let mut focus = player.translation + Vec3::Y * 1.95;
    let back = rotation * Vec3::Z;
    let distance = director.gameplay_reach(&valley, focus, back, chase.distance);
    focus.y -= (7.2 - distance).clamp(0., 4.2) * 0.22;
    let rise = 0.113 * distance + (distance - 7.).max(0.) * 0.37;
    let eye = focus + back * distance + Vec3::Y * rise;
    let shoulder = rotation * Vec3::X * distance.min(7.2) * 0.21;
    let game = framing::Shot {
        yaw: chase.yaw,
        reach: distance,
        eye: eye.y - player.translation.y,
        look: focus.y - player.translation.y,
        side: distance.min(7.2) * 0.21,
    };
    *camera = director.frame(&player, game, &valley).unwrap_or_else(|| {
        let target = focus + shoulder;
        let pose = Transform::from_translation(eye);
        if eye == target {
            pose.with_rotation(rotation)
        } else {
            pose.looking_at(target, Vec3::Y)
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn avatar_paths_stay_literal_for_registry_and_local_files() {
        for path in avatar::SHIPPED_AVATARS
            .iter()
            .map(|entry| format!("assets/avatars/{}", entry.file))
            .chain(["local rigs/Seraphina.VRM".to_owned()])
        {
            let options = Options::parse(
                ["--avatar", &path]
                    .into_iter()
                    .map(std::ffi::OsString::from),
            )
            .unwrap();
            assert_eq!(options.avatar, Some(std::path::PathBuf::from(path)));
        }
        assert!(help::cli_help().contains(avatar::YURA.file));
    }

    #[test]
    fn connect_token_cli_accepts_only_a_standalone_loopback_token_file() {
        let file = std::env::temp_dir().join(format!("elnath-connect-{}.hex", std::process::id()));
        let path = file.to_str().unwrap();
        let parse = |args: &[&str]| Options::parse(args.iter().map(std::ffi::OsString::from));
        let flag = "--connect-token-file";
        let issuer = elnath_net::LoginIssuer::new([7; 32], [9; 32]);
        let issue = |addr: &str| {
            issuer
                .issue_connect_token(
                    addr.parse().unwrap(),
                    Some(1),
                    42,
                    elnath_net::unix_now(),
                    60,
                    30,
                )
                .unwrap()
        };
        let issued = issue("127.0.0.1:5555");
        std::fs::write(&file, format!("{}\n", issued.connect_token_hex)).unwrap();
        let options = parse(&[flag, path]).unwrap();
        assert_eq!(options.connect.unwrap().port(), 5555);
        assert!(options.connect_token.is_some() && options.token.is_none());
        for args in [
            &[flag][..],
            &[flag, path, flag, path],
            &[flag, path, "--save", "w"],
            &["--token", &issued.seat_token.to_hex(), flag, path],
            &[flag, path, "--connect", "127.0.0.1:5000"],
            &["--qa-suite", "out", flag, path],
        ] {
            assert!(parse(args).is_none());
        }
        for bad in [
            "bad hex".to_owned(),
            format!("{}   ", issued.connect_token_hex),
            issue("192.0.2.1:5555").connect_token_hex,
            issue("127.0.0.1:0").connect_token_hex,
        ] {
            std::fs::write(&file, bad).unwrap();
            assert!(parse(&[flag, path]).is_none());
        }
        std::fs::remove_file(&file).unwrap();
        assert!(parse(&[flag, path]).is_none());
    }

    #[test]
    fn qa_requires_one_solo_output() {
        let parse = |args: &[&str]| Options::parse(args.iter().map(std::ffi::OsString::from));
        let options = parse(&["--qa-suite", "test dir", "--avatar", "local.vrm"]).unwrap();
        assert!(options.qa_suite);
        assert_eq!(options.output.unwrap(), PathBuf::from("test dir"));
        assert_eq!(options.avatar.unwrap(), PathBuf::from("local.vrm"));
        let sweep = parse(&["--qa-holdout", "out"]).unwrap();
        assert!(sweep.qa_suite && sweep.holdout);
        for args in [
            &["--qa-holdout", "out", "--save", "world"][..],
            &["--qa-holdout", "out", "--connect", "127.0.0.1:5000"],
            &["--qa-suite", "one", "--qa-holdout", "two"],
            &["--render-qa", "out", "--save", "world"],
            &["--render-qa", "out", "--connect", "127.0.0.1:5000"],
            &["--render-qa", "one", "--qa-suite", "two"],
            &["--render-qa", "out", "--render-qa-part", "all"],
            &["--qa-suite", "out", "--render-qa-part", "fit"],
            &["--qa-suite"][..],
            &["--qa-suite", ""],
            &["--qa-suite", "out", "--save", "world"],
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
    fn inspection_requires_a_capture_and_one_json_file() {
        let parse = |args: &[&str]| Options::parse(args.iter().map(std::ffi::OsString::from));
        for mode in [
            "--smoke",
            "--qa-suite",
            "--qa-holdout",
            "--motion-qa",
            "--render-qa",
        ] {
            let options = parse(&[mode, "out", "--inspect-json", "scene.json"]).unwrap();
            assert_eq!(options.inspect, Some("scene.json".into()));
        }
        let options = parse(&[
            "--inspect-events",
            "render:warn:0",
            "--inspect-page",
            "2:10:20",
            "--inspect-json",
            "a.json",
            "--smoke",
            "out",
        ])
        .unwrap();
        assert_eq!(options.inspect_page, introspect::Query::parse("2:10:20"));
        assert!(options.inspect_events.is_some());
        for args in [
            "--inspect-json a.json",
            "--smoke out --inspect-json",
            "--smoke out --inspect-json a.txt",
            "--smoke out --inspect-page 1:1:0",
            "--smoke out --inspect-events all:info:0",
            "--smoke out --inspect-json a.json --inspect-page 1",
            "--smoke out --inspect-json a.json --inspect-json b.json",
        ] {
            assert!(
                parse(&args.split(' ').collect::<Vec<_>>()).is_none(),
                "{args}"
            );
        }
    }

    #[test]
    fn photo_takes_one_png_and_no_capture() {
        let parse = |args: &[&str]| Options::parse(args.iter().map(std::ffi::OsString::from));
        assert!(parse(&[]).unwrap().photo.is_none());
        for [flag, value] in [["--save", "solo.save"], ["--connect", "127.0.0.1:5000"]] {
            let options = parse(&["--photo", "me.PNG", flag, value]).unwrap();
            assert_eq!(options.photo, Some("me.PNG".into()));
        }
        for args in [
            &["--photo"][..],
            &["--photo", "me.jpg"],
            &["--photo", "me"],
            &["--photo", "a.png", "--photo", "b.png"],
            &["--photo", "a.png", "--smoke", "out"],
            &["--qa-suite", "out", "--photo", "a.png"],
        ] {
            assert!(parse(args).is_none(), "{args:?}");
        }
    }

    #[test]
    fn silk_render_style_flag_composes_and_rejects_bad_values() {
        use silk::RenderStyleMode::*;
        let parse = |args: &[&str]| Options::parse(args.iter().map(std::ffi::OsString::from));
        assert_eq!(parse(&[]).unwrap().render_style, None);
        for (name, mode) in [("hybrid", Hybrid), ("endfield", Endfield), ("zzz", Zzz)] {
            for [flag, value] in [
                ["--save", "solo.save"],
                ["--connect", "127.0.0.1:5000"],
                ["--smoke", "out"],
                ["--qa-suite", "out"],
            ] {
                let options = parse(&["--render-style", name, flag, value]).unwrap();
                assert_eq!(options.render_style, Some(mode));
            }
        }
        for args in [
            &["--render-style"][..],
            &["--render-style", "ZZZ"],
            &["--render-style", "toon"],
            &["--render-style", "zzz", "--render-style", "zzz"],
        ] {
            assert!(parse(args).is_none(), "{args:?}");
        }
    }

    #[test]
    fn local_avatar_and_smoke_flags_compose() {
        let parse = |args: &[&str]| Options::parse(args.iter().map(std::ffi::OsString::from));
        assert!(parse(&[]).unwrap().connect.is_none());
        for [mode, value] in [["--save", "solo.save"], ["--connect", "127.0.0.1:5000"]] {
            let opts = parse(&[
                mode,
                value,
                "--avatar",
                "hero.vrm",
                "--profile",
                "hero.json",
                "--smoke",
                "out",
                "--voice-pcm",
                "voice.pcm",
            ])
            .unwrap();
            assert!(
                opts.avatar.is_some()
                    && opts.profile.is_some()
                    && opts.output.is_some()
                    && opts.voice.is_some()
            );
        }
        assert_eq!(
            parse(&["--save", "my world.save"]).unwrap().save,
            Some("my world.save".into())
        );
        assert!(parse(&["--save", "a", "--save", "b"]).is_none());
        assert!(parse(&["--connect", "127.0.0.1:5000", "--save", "a"]).is_none());
        assert_eq!(
            parse(&["--voice-pcm", "line.pcm"]).unwrap().voice.unwrap(),
            PathBuf::from("line.pcm")
        );
        assert!(parse(&["--voice-pcm", "a", "--voice-pcm", "b"]).is_none());
        assert!(parse(&["--voice-cues", "a.json"]).is_none());
        assert!(parse(&["--voice-pcm", "a", "--voice-cues", "b", "--voice-cues", "c"]).is_none());
        assert_eq!(
            parse(&["--voice-cues", "a.json", "--voice-pcm", "a.pcm"])
                .unwrap()
                .voice_cues,
            Some(PathBuf::from("a.json"))
        );
        let remote = parse(&["--connect", "127.0.0.1:5000", "--smoke", "out"]).unwrap();
        assert_eq!(remote.connect.unwrap().port(), 5000);
        assert!(parse(&["--connect", "localhost"]).is_none());
        assert!(parse(&["--connect", "0.0.0.0:5000"]).is_none());
        assert!(parse(&["--connect", "127.0.0.1:5000", "--connect", "127.0.0.1:5001"]).is_none());
        let token = elnath_net::loopback_token(Some(1), 9).unwrap();
        let hex = token.to_hex();
        let issued = parse(&["--connect", "127.0.0.1:5000", "--token", &hex]).unwrap();
        assert_eq!(issued.token, Some(token));
        assert_eq!(
            parse(&["--token", &hex, "--connect", "127.0.0.1:5000"])
                .unwrap()
                .token,
            Some(token)
        );
        assert!(
            parse(&["--connect", "127.0.0.1:5000"])
                .unwrap()
                .token
                .is_none()
        );
        for args in [
            &["--token", &hex][..],
            &["--save", "a", "--token", &hex],
            &["--connect", "127.0.0.1:5000", "--token", &hex[2..]],
            &["--connect", "127.0.0.1:5000", "--token", "zz"],
            &["--connect", "127.0.0.1:5000", "--token"],
            &[
                "--connect",
                "127.0.0.1:5000",
                "--token",
                &hex,
                "--token",
                &hex,
            ],
        ] {
            assert!(parse(args).is_none(), "{args:?}");
        }
        let options = parse(&["--avatar", "my hero.vrm", "--smoke", "output"]).unwrap();
        assert_eq!(options.avatar.unwrap(), PathBuf::from("my hero.vrm"));
        assert_eq!(options.output.unwrap(), PathBuf::from("output"));
        assert!(
            parse(&[
                "--profile",
                "look.json",
                "--avatar",
                "a.vrm",
                "--overlay",
                "coat.vrm"
            ])
            .is_some()
        );
        assert!(parse(&["--profile", "x.json", "--profile", "y.json"]).is_none());
        assert!(parse(&["--profile", "bad.vrm"]).is_none());
        assert!(parse(&["--avatar", "bad.glb"]).is_none());
        assert!(parse(&["--avatar"]).is_none());
        assert!(parse(&["--avatar", "a.vrm", "--avatar", "b.vrm"]).is_none());
    }
}
