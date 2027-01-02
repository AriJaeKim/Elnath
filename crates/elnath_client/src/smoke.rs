//! Hidden-window GPU readback. A successful exit requires a decoded, nonblank PNG.
use crate::qa::{self, Metrics, SceneStats, Suite};
use crate::silk::{self, Silk};
use bevy::{
    prelude::*,
    render::view::screenshot::{Screenshot, ScreenshotCaptured},
    render::{
        Render, RenderApp, RenderSystems,
        render_resource::{CachedPipelineState, PipelineCache},
    },
};
use bevy_vrm1::prelude::{EffectiveExpressionWeights, Initialized, LookAt, SpringRoot, VrmHandle};
use std::{
    fs::File,
    io::{self, Write},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

pub struct Smoke(pub PathBuf, pub bool);

const SCENE: &str = "elnath.png";
const PORTRAIT: &str = "portrait.png";
const REPORT: &str = "qa_report.json";

/// Wall time before a hidden run counts as hung. A debug build poses and compares
/// Yura on the CPU many times slower than a release build does.
pub(crate) const RUN_LIMIT: Duration =
    Duration::from_secs(if cfg!(debug_assertions) { 600 } else { 300 });
const SCREENSHOT_LIMIT: Duration =
    Duration::from_secs(if cfg!(debug_assertions) { 180 } else { 90 });

// Check the entire plan before initializing the renderer. Exclusive creation
// below also protects against another writer arriving after this check.
pub fn check_output(dir: &Path, suite: Option<&Suite>, portrait: bool) -> io::Result<()> {
    let names = match suite {
        Some(suite) => {
            let mut names = suite.planned_pngs();
            names.push(REPORT.into());
            names
        }
        None if portrait => vec![SCENE.into(), PORTRAIT.into()],
        None => vec![SCENE.into()],
    };
    for name in names {
        let path = dir.join(name);
        match path.symlink_metadata() {
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => return Err(err),
            Ok(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    format!("{} already exists", path.display()),
                ));
            }
        }
    }
    Ok(())
}

fn write_report(path: &Path, json: &[u8]) -> io::Result<()> {
    File::create_new(path)?.write_all(json)
}

impl Plugin for Smoke {
    fn build(&self, app: &mut App) {
        // Readback checks physical pixels. Keep the hidden window at the
        // requested size even on a high-DPI desktop.
        let world = app.world_mut();
        for mut window in world
            .query_filtered::<&mut Window, With<bevy::window::PrimaryWindow>>()
            .iter_mut(world)
        {
            window.resolution.set_scale_factor_override(Some(1.));
        }
        // A colorful background can pass PNG validation with a broken avatar shader.
        let failed = Arc::new(AtomicBool::new(false));
        let render_failed = failed.clone();
        app.sub_app_mut(RenderApp).add_systems(
            Render,
            (move |cache: Res<PipelineCache>| {
                render_failed.store(
                    cache
                        .pipelines()
                        .any(|p| matches!(p.state, CachedPipelineState::Err(_))),
                    Ordering::Relaxed,
                );
            })
            .in_set(RenderSystems::Cleanup),
        );
        app.insert_resource(Capture {
            failed,
            dir: self.0.clone(),
            frames: 0,
            started: Instant::now(),
            portrait: false,
            preview_profile: self.1,
        });
        if app.world().contains_resource::<crate::motion_qa::Run>() {
            crate::motion_qa::register(app);
            return;
        }
        if app.world().contains_resource::<crate::render_qa::Run>() {
            crate::render_qa::register(app);
            return;
        }
        register_gather(app)
            .add_systems(Update, capture)
            .add_systems(
                Update,
                frame_custom_avatar
                    .after(crate::follow)
                    .run_if(resource_exists::<crate::RegionJournal>)
                    .run_if(not(resource_exists::<Suite>))
                    .run_if(any_with_component::<silk::CustomAvatar>),
            )
            .add_systems(
                PostUpdate,
                qa::hold_eyes_open::<silk::CustomAvatar>
                    .before(bevy_vrm1::prelude::VrmSystemSets::Expressions)
                    .run_if(resource_exists::<crate::RegionJournal>)
                    .run_if(not(resource_exists::<Suite>)),
            )
            .add_systems(Update, portrait.after(crate::follow));
    }
}

// Only the hidden solo comparison moves the rendered traveler. The journal
// still gathers at spawn. Stand beyond the 1.9 m pool on the plaza paving.
fn frame_custom_avatar(
    player: Single<(&crate::Motion, &mut Transform), With<crate::Player>>,
    mut camera: Single<&mut Transform, (With<crate::Chase>, Without<crate::Player>)>,
) {
    let (motion, mut player) = player.into_inner();
    player.translation = motion.current + Vec3::Z * 2.7;
    let focus = player.translation + Vec3::Y * 0.86;
    **camera = Transform::from_translation(focus + player.rotation * Vec3::new(0., 0.12, 2.34))
        .looking_at(focus, Vec3::Y);
}

fn register_gather(app: &mut App) -> &mut App {
    app.add_systems(
        PreUpdate,
        gather
            .after(bevy::input::InputSystems)
            .before(crate::live::input_owner::resolve)
            .before(crate::live::sample),
    )
}

#[cfg(test)]
pub(crate) fn profile_input(app: &mut App) {
    app.insert_resource(Capture {
        preview_profile: true,
        ..Capture::marker()
    });
    register_gather(app);
}

// Exercise the same held input as a player. The second harvest raises Foraging.
fn gather(
    suite: Option<Res<Suite>>,
    journal: Option<Res<crate::RegionJournal>>,
    snapshot: Option<Res<crate::online::Snapshot>>,
    mut keys: ResMut<ButtonInput<KeyCode>>,
    capture: Res<Capture>,
) {
    if capture.preview_profile && capture.is_added() {
        keys.press(KeyCode::KeyK);
    }
    if let Some(s) = snapshot {
        if s.owner.inventory.items().is_empty() {
            keys.press(KeyCode::KeyF);
        } else {
            keys.release(KeyCode::KeyF);
        }
        return;
    }
    if suite.is_some() {
        keys.reset_all();
    }
    let journal = journal.unwrap();
    let count = journal.sim().inventory(0).unwrap().items().len();
    if count == 0 || (count == 1 && journal.sim().tick() >= 105) {
        keys.press(KeyCode::KeyF);
    } else {
        keys.release(KeyCode::KeyF);
    }
}

#[derive(Resource)]
pub(crate) struct Capture {
    failed: Arc<AtomicBool>,
    dir: PathBuf,
    frames: u32,
    started: Instant,
    portrait: bool,
    preview_profile: bool,
}

impl Capture {
    /// The marker of a running capture, without a renderer behind it.
    #[cfg(test)]
    pub(crate) fn marker() -> Self {
        Self {
            failed: default(),
            dir: PathBuf::new(),
            frames: 0,
            started: Instant::now(),
            portrait: false,
            preview_profile: false,
        }
    }

    pub(crate) fn check(&self) -> Result<(), &'static str> {
        self.check_within(self.started, RUN_LIMIT)
    }

    /// As `check`, for a run that times each of its steps.
    pub(crate) fn check_within(
        &self,
        started: Instant,
        limit: Duration,
    ) -> Result<(), &'static str> {
        if self.failed.load(Ordering::Relaxed) {
            Err("GPU pipeline compilation failed")
        } else if started.elapsed() > limit {
            Err("Hidden GPU run timed out")
        } else {
            Ok(())
        }
    }
}

type Actors<'w, 's> = Query<
    'w,
    's,
    (
        Has<crate::Player>,
        Option<&'static elnath_net::Who>,
        &'static Children,
    ),
    Or<(With<crate::Player>, With<elnath_net::Who>)>,
>;

type CustomFace = (
    Has<crate::expression::Performance>,
    Option<&'static bevy_vrm1::prelude::ExpressionSettings>,
    Option<&'static EffectiveExpressionWeights>,
);

type ShippedRig = Or<(With<silk::Aster>, With<crate::avatar::ShippedId>)>;

type Chest = (
    &'static bevy_vrm1::prelude::ChestBoneEntity,
    &'static crate::secondary::Response,
);

#[derive(bevy::ecs::system::SystemParam)]
struct AvatarStatus<'w, 's> {
    fitted: Query<'w, 's, (&'static crate::fitting::Fitted, &'static Transform), With<VrmHandle>>,
    actors: Actors<'w, 's>,
    chests: Query<'w, 's, Chest, ShippedRig>,
    bones: Query<'w, 's, &'static Transform>,
    waiting: Query<'w, 's, (), With<crate::avatar::Waiting>>,
    models: Query<'w, 's, (Has<Initialized>, Has<LookAt>), With<VrmHandle>>,
    posed: Query<
        'w,
        's,
        (
            &'static crate::locomotion::Skeleton,
            Has<silk::CustomAvatar>,
        ),
    >,
    globals: Query<'w, 's, &'static GlobalTransform>,
    paving: Res<'w, crate::scenery::Paving>,
    valley: Res<'w, crate::Valley>,
    springs: Query<'w, 's, (), With<SpringRoot>>,
    bundled: Query<'w, 's, Option<&'static EffectiveExpressionWeights>, With<silk::Aster>>,
    custom_faces: Query<'w, 's, CustomFace, With<silk::CustomAvatar>>,
    grass: Res<'w, bevy_grass::GrassStats>,
    toon: Query<'w, 's, &'static MeshMaterial3d<Silk>>,
    materials: Res<'w, Assets<Silk>>,
    style: Res<'w, silk::RenderStyleMode>,
    ink: Query<'w, 's, &'static InheritedVisibility, With<silk::InkHull>>,
    players: Query<'w, 's, &'static AnimationPlayer>,
    clips: Query<'w, 's, (), With<bevy_vrm1::prelude::Vrma>>,
    horizon: Res<'w, crate::horizon::Horizon>,
}

fn capture(
    mut commands: Commands,
    mut capture: ResMut<Capture>,
    suite: Option<ResMut<Suite>>,
    avatars: AvatarStatus,
    journal: Option<Res<crate::RegionJournal>>,
    snapshot: Option<Res<crate::online::Snapshot>>,
    mut exit: MessageWriter<AppExit>,
) {
    if capture.started.elapsed() > SCREENSHOT_LIMIT {
        error!("GPU screenshot timed out");
        exit.write(AppExit::error());
        return;
    }
    let AvatarStatus {
        fitted,
        actors,
        chests,
        bones,
        waiting,
        models,
        posed,
        globals,
        paving,
        valley,
        springs,
        bundled,
        custom_faces,
        grass,
        toon,
        materials,
        style,
        ink,
        players,
        clips,
        horizon,
    } = avatars;
    // Let the first commuters reach the plaza before framing the HUD, and the
    // horizon arrive so that captures do not depend on worker timing.
    if !waiting.is_empty() || !horizon.settled() {
        return;
    }
    if let Some(s) = &snapshot {
        if s.owner.seq == 0 || s.owner.inventory.items().is_empty() {
            return;
        }
        let mut ready = 0;
        for (local, who, children) in &actors {
            if (local || matches!(who, Some(elnath_net::Who::Actor(_))))
                && children
                    .iter()
                    .any(|child| matches!(models.get(child), Ok((true, true))))
            {
                ready += 1;
            }
        }
        let expected = s
            .poses
            .keys()
            .filter(|who| matches!(who, elnath_net::Who::Actor(_)))
            .count();
        if ready != expected {
            return;
        }
        if capture.frames == 11 {
            println!(
                "Online tick {}, slot {}, seq {}, gathered {:?}, {ready}/{expected} player VRMs ready",
                s.tick,
                s.owner.slot,
                s.owner.seq,
                s.owner.inventory.items()[0].kind
            );
        }
    } else if journal.as_ref().unwrap().sim().tick() < qa::TICK {
        return;
    }
    capture.frames += 1;
    if suite.as_ref().is_some_and(|s| s.scene.is_some()) {
        // Each readback advances the shot. Keep the camera still until it arrives.
        if capture.frames == 4 {
            commands.spawn(Screenshot::primary_window()).observe(save);
        }
        return;
    }
    // Pipelines compile synchronously in smoke mode. Allow extraction, shadows
    // and the text atlas to reach the rendered frame before requesting readback.
    if capture.frames == 12 {
        if let Some(journal) = journal {
            let sim = journal.sim();
            let items = sim.inventory(0).unwrap().items();
            let ground = sim.material(sim.actor(0).unwrap());
            if items.len() != 2
                || items.iter().any(|item| item.kind != ground)
                || sim.skills(0).unwrap().level(elnath_core::Skill::Foraging) != 1
            {
                error!("Expected two gathered materials and Foraging level 1");
                exit.write(AppExit::error());
                return;
            }
            info!(
                "Live region tick {} at {} Hz, {:?}",
                journal.sim().tick(),
                elnath_core::TICKS_PER_SECOND,
                journal.sim().clock()
            );
        }
        let ready = models.iter().filter(|(init, gaze)| *init && *gaze).count();
        let playing = players
            .iter()
            .filter(|p| p.playing_animations().next().is_some())
            .count();
        info!(
            "VRM initialized with gaze {ready}/{}, spring roots {}, Silk meshes {}, active animation players {playing}",
            models.iter().count(),
            springs.iter().count(),
            toon.iter().count()
        );
        if ready != models.iter().count() || playing < clips.iter().count() {
            error!("Incomplete VRM initialization");
            exit.write(AppExit::error());
            return;
        }
        if posed.iter().count() != ready {
            error!("Missing VRM humanoid bindings");
            exit.write(AppExit::error());
            return;
        }
        info!("Locomotion bound on {ready} rigs");
        if snapshot.is_none() && suite.is_none() {
            for (rig, custom) in &posed {
                if custom && let Some(feet) = rig.sole_positions(&globals) {
                    let gap_mm =
                        feet.map(|p| (p.y - paving.height(p.xz(), valley.point(p.xz()).y)) * 1000.);
                    info!("Custom sole clearance (mm) {gap_mm:?}");
                }
            }
        }
        let mut valid = bundled
            .iter()
            .flatten()
            .filter(|weights| {
                crate::viseme::NAMES
                    .into_iter()
                    .chain(["blink", "happy", "relaxed"])
                    .all(|name| weights.0.get(name).is_some_and(|w| (0.0..=1.).contains(w)))
            })
            .count();
        let mut expected = bundled.iter().count();
        for (performance, settings, weights) in &custom_faces {
            // Expressions are optional in VRM. Check every declared channel.
            if settings.is_none() && performance {
                info!("Custom VRM has no expression table");
                continue;
            }
            expected += 1;
            if performance
                && let (Some(settings), Some(weights)) = (settings, weights)
                && settings
                    .0
                    .keys()
                    .all(|name| weights.0.get(name).is_some_and(|w| (0.0..=1.).contains(w)))
            {
                valid += 1;
            }
        }
        info!("Resolved VRM expressions {valid}/{expected}");
        if valid != expected {
            error!("Missing or invalid expression weights");
            exit.write(AppExit::error());
            return;
        }
        if fitted.iter().count() != ready
            || fitted
                .iter()
                .any(|(fit, pose)| pose.scale != Vec3::splat(fit.0.body.height))
        {
            error!("Missing or mismatched avatar profile");
            exit.write(AppExit::error());
            return;
        }
        info!("Fitted {ready} avatar profiles");
        // An individual rig may be crossing its neutral pose at readback.
        let breathing = chests.iter().filter(|(_, r)| r.breathing()).count();
        let stable = chests
            .iter()
            .filter_map(|(chest, _)| bones.get(chest.0).ok())
            .filter(|bone| bone.scale == Vec3::ONE && bone.rotation.is_normalized())
            .count();
        let shipped = chests.iter().count();
        info!("Breathing on {breathing} of {shipped} shipped chests, {stable} unscaled");
        if stable != shipped || shipped < bundled.iter().count() || (shipped > 0 && breathing == 0)
        {
            error!("Missing, scaled or still chests");
            exit.write(AppExit::error());
            return;
        }
        let blades = grass.gpu.total_blades();
        let local = toon
            .iter()
            .filter_map(|h| materials.get(&h.0))
            .filter(|m| m.custom != 0);
        let hulls = local.clone().filter(|m| m.kind == silk::HULL).count();
        let custom = local.count();
        info!("Custom Silk surfaces {}, outlines {hulls}", custom - hulls);
        let count = |kind| {
            toon.iter()
                .filter_map(|h| materials.get(&h.0))
                .filter(|m| {
                    m.custom == 0
                        && m.kind == kind
                        && (kind == silk::HULL || m.paint.is_some())
                        && (!matches!(kind, silk::FACE | silk::HAIR) || m.sweep.is_some())
                })
                .count()
        };
        let parts = [silk::FACE, silk::HAIR, silk::IRIS, silk::HULL].map(count);
        info!("GPU grass blades {blades}, face maps / hair / eyes / outlines {parts:?}");
        let drawn = ink.iter().filter(|v| v.get()).count();
        info!("Render style {:?}, visible outlines {drawn}", *style);
        if (drawn > 0) != style.outlines()
            || toon
                .iter()
                .filter_map(|h| materials.get(&h.0))
                .any(|m| m.style != *style as u32)
        {
            error!("Outlines or materials do not match the render style");
            exit.write(AppExit::error());
            return;
        }
        let rigs = bundled.iter().count();
        // Each public fixture has 26 painted primitives and 15 outline hulls.
        if (blades == 0 && !suite.as_ref().is_some_and(|s| s.sweep.is_some()))
            || parts != [rigs, 2 * rigs, rigs, 15 * rigs]
            || toon.iter().count() != 41 * rigs + custom
        {
            error!("Missing grass or fixture materials");
            exit.write(AppExit::error());
            return;
        }
        if let Some(mut suite) = suite {
            if bundled
                .iter()
                .flatten()
                .any(|weights| weights.0["blink"] != 0.)
            {
                error!("QA pose must expose the irises");
                exit.write(AppExit::error());
                return;
            }
            if ready == 0 || playing == 0 {
                error!("QA needs an initialized, animated VRM");
                exit.write(AppExit::error());
                return;
            }
            let [
                face_materials,
                hair_materials,
                eye_materials,
                outline_materials,
            ] = parts;
            suite.scene = Some(SceneStats {
                gaze_rigs: ready,
                spring_roots: springs.iter().count(),
                active_animation_players: playing,
                face_materials,
                hair_materials,
                eye_materials,
                outline_materials,
                visible_outlines: drawn,
                render_style: style.name(),
                gpu_grass_blades: blades,
            });
        }
        commands.spawn(Screenshot::primary_window()).observe(save);
    }
}

// After the normal scene readback, exercise a short line on the public
// traveler. Keep the close-up out of online sessions and local overrides.
fn portrait(
    mut commands: Commands,
    capture: Res<Capture>,
    player: Single<&Transform, With<crate::Player>>,
    mut camera: Single<&mut Transform, (With<crate::Chase>, Without<crate::Player>)>,
    faces: Query<&MeshMaterial3d<Silk>>,
    materials: Res<Assets<Silk>>,
    mut requested: Local<bool>,
) {
    if !capture.portrait {
        return;
    }
    let focus = player.translation + Vec3::Y * 1.53;
    **camera = Transform::from_translation(focus + player.rotation * Vec3::new(0.10, 0.02, 0.54))
        .looking_at(focus, Vec3::Y);
    if !*requested
        && faces
            .iter()
            .filter_map(|h| materials.get(&h.0))
            .any(|m| m.kind == silk::FACE && m.expression.z > 0.04 && m.vowels.x > 0.60)
    {
        *requested = true;
        info!("Active mouth and smile reached the face material");
        commands.spawn(Screenshot::primary_window()).observe(save);
    }
}

fn save(
    event: On<ScreenshotCaptured>,
    mut capture: ResMut<Capture>,
    mut exit: MessageWriter<AppExit>,
    mut roots: Query<(&ChildOf, &mut crate::expression::Performance), With<silk::Aster>>,
    player: Query<(), With<crate::Player>>,
    journal: Option<Res<crate::RegionJournal>>,
    mut suite: Option<ResMut<Suite>>,
) {
    if capture.failed.load(Ordering::Relaxed) {
        error!("GPU pipeline compilation failed");
        exit.write(AppExit::error());
        return;
    }
    let path = capture.dir.join(match &suite {
        Some(s) => s.filename(),
        None if capture.portrait => PORTRAIT.into(),
        None => SCENE.into(),
    });
    let is_suite = suite.is_some();
    let mut destination = path.as_path();
    let report_path = capture.dir.join(REPORT);
    let result = write_png(event.image.clone(), &path).and_then(|frame| {
        if let Some(sweep) = suite.as_mut().and_then(|s| s.sweep.as_mut()) {
            println!("Captured {}", path.display());
            if !sweep.record(frame) {
                capture.frames = 0;
                // Every shot has the whole limit, because the sweep takes many.
                capture.started = Instant::now();
                return Ok(false);
            }
            destination = &report_path;
            let report = sweep.report(journal.as_ref().unwrap().sim())?;
            write_report(&report_path, &serde_json::to_vec_pretty(&report)?)?;
            if !report.passed() {
                return Err(report.failure_summary().into());
            }
            return Ok(true);
        }
        let metrics = measure(&frame).ok_or("blank or low-contrast scene")?;
        println!("Verified {}", path.display());
        if let Some(mut suite) = suite {
            if !suite.record(metrics) {
                capture.frames = 0;
                return Ok(false);
            }
            destination = &report_path;
            let json = suite.json(journal.as_ref().unwrap().sim())?;
            write_report(&report_path, &json)?;
        }
        Ok(true)
    });
    match result {
        Ok(false) => return,
        Ok(true) => {
            if !capture.portrait
                && !is_suite
                && journal.is_some()
                && let Some((_, mut face)) =
                    roots.iter_mut().find(|(p, _)| player.contains(p.parent()))
            {
                face.say("Aaaaaah!", true);
                capture.portrait = true;
                return;
            }
            exit.write(AppExit::Success)
        }
        Err(err) => {
            eprintln!("Capture failed at {}: {err}", destination.display());
            exit.write(AppExit::error())
        }
    };
}

pub(crate) fn write_png(
    image: Image,
    path: &Path,
) -> Result<image::RgbImage, Box<dyn std::error::Error>> {
    let frame = image.try_into_dynamic()?.into_rgb8();
    std::fs::create_dir_all(path.parent().unwrap())?;
    let mut file = File::create_new(path)?;
    frame.write_to(&mut file, image::ImageFormat::Png)?;
    drop(file);
    let decoded = image::open(path)?.into_rgb8();
    if frame.dimensions() != (1280, 720) || frame != decoded {
        return Err("incomplete or corrupt scene".into());
    }
    Ok(decoded)
}

// Sample the central half on both axes, ignoring HUD edges. Rec. 709 luma
// weights on encoded RGB channels give a brightness range of 0..255.
fn measure(frame: &image::RgbImage) -> Option<Metrics> {
    let (w, h) = frame.dimensions();
    if w < 320 || h < 180 {
        return None;
    }
    let mut colors = std::collections::HashSet::new();
    let (mut n, mut sum, mut squares) = (0., 0., 0.);
    for y in (h / 4..3 * h / 4).step_by(4) {
        for x in (w / 4..3 * w / 4).step_by(4) {
            let rgb = frame[(x, y)].0;
            // Keep the editor panel out of the nonblank scene check.
            if x < 7 * w / 10 {
                colors.insert(rgb.map(|channel| channel >> 4));
            }
            let [r, g, b] = rgb.map(f64::from);
            let value = 0.2126 * r + 0.7152 * g + 0.0722 * b;
            n += 1.;
            sum += value;
            squares += value * value;
        }
    }
    let mean_luminance = sum / n;
    let luminance_variance = squares / n - mean_luminance * mean_luminance;
    (colors.len() >= 32 && mean_luminance > 1. && luminance_variance > 1.).then_some(Metrics {
        mean_luminance,
        luminance_variance,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interrupted_captures_and_late_collisions_preserve_existing_files() {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir =
            std::env::temp_dir().join(format!("elnath-outputs-{}-{nonce}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let mut suite = Suite::new("hero.vrm".into());
        suite.sweep = Some(crate::holdout::Sweep::new("test".into()));
        check_output(&dir, Some(&suite), false).unwrap();
        let png = dir.join("tune-yaw-60.png");
        std::fs::write(&png, b"prior").unwrap();
        let report = dir.join(REPORT);
        assert!(!report.exists());
        let err = check_output(&dir, Some(&suite), false).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
        assert!(err.to_string().contains("tune-yaw-60.png"));
        let err = write_png(Image::default(), &png).unwrap_err();
        assert_eq!(
            err.downcast_ref::<io::Error>().unwrap().kind(),
            io::ErrorKind::AlreadyExists
        );
        assert_eq!(std::fs::read(&png).unwrap(), b"prior");
        std::fs::remove_file(png).unwrap();

        suite.sweep = None;
        let last = dir.join("elnath-qa-Night-Rain-back-side.png");
        std::fs::write(&last, b"prior").unwrap();
        assert!(check_output(&dir, Some(&suite), false).is_err());
        std::fs::remove_file(last).unwrap();
        check_output(&dir, Some(&suite), false).unwrap();
        write_report(&report, b"prior").unwrap();
        assert!(check_output(&dir, Some(&suite), false).is_err());
        assert_eq!(
            write_report(&report, b"new").unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        assert_eq!(std::fs::read(&report).unwrap(), b"prior");
        std::fs::remove_file(report).unwrap();

        let portrait = dir.join(PORTRAIT);
        std::fs::write(&portrait, b"prior").unwrap();
        assert!(check_output(&dir, None, true).is_err());
        check_output(&dir, None, false).unwrap();
        std::fs::remove_file(portrait).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn blank_frame_with_hud_fails() {
        let mut blank = image::RgbImage::new(640, 360);
        for x in 0..640 {
            blank[(x, 10)] = image::Rgb([x as u8, 128, 255]);
        }
        assert!(measure(&blank).is_none());
        assert!(measure(&image::RgbImage::from_pixel(640, 360, image::Rgb([255; 3]))).is_none());
    }

    #[test]
    fn varied_pixels_have_measurable_luminance() {
        let frame = image::RgbImage::from_fn(512, 256, |x, y| image::Rgb([x as u8, y as u8, 128]));
        let metrics = measure(&frame).unwrap();
        assert!((metrics.mean_luminance - 126.1444).abs() < 0.001);
        assert!(metrics.luminance_variance > 500.);
    }
}
