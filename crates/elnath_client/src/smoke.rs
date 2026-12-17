//! Hidden-window GPU readback. A successful exit requires a decoded, nonblank PNG.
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
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

pub struct Smoke(pub PathBuf, pub bool);

impl Plugin for Smoke {
    fn build(&self, app: &mut App) {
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
            path: self.0.join("elnath.png"),
            started: Instant::now(),
            portrait: false,
            preview_profile: self.1,
        })
        .add_systems(
            PreUpdate,
            gather
                .after(bevy::input::InputSystems)
                .before(crate::live::sample),
        )
        .add_systems(Update, capture)
        .add_systems(Update, portrait.after(crate::follow));
    }
}

// Exercise the same held input as a player. The second harvest raises Foraging.
fn gather(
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
    let journal = journal.unwrap();
    let count = journal.sim().inventory(0).unwrap().items().len();
    if count == 0 || (count == 1 && journal.sim().tick() >= 105) {
        keys.press(KeyCode::KeyF);
    } else {
        keys.release(KeyCode::KeyF);
    }
}

#[derive(Resource)]
struct Capture {
    failed: Arc<AtomicBool>,
    path: PathBuf,
    started: Instant,
    portrait: bool,
    preview_profile: bool,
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

#[derive(bevy::ecs::system::SystemParam)]
struct AvatarStatus<'w, 's> {
    fitted: Query<'w, 's, (&'static crate::fitting::Fitted, &'static Transform), With<VrmHandle>>,
    actors: Actors<'w, 's>,
    chests: Query<'w, 's, &'static bevy_vrm1::prelude::ChestBoneEntity, With<silk::Aster>>,
    bones: Query<'w, 's, &'static Transform>,
    waiting: Query<'w, 's, (), With<crate::avatar::Waiting>>,
    models: Query<'w, 's, (Has<Initialized>, Has<LookAt>), With<VrmHandle>>,
    springs: Query<'w, 's, (), With<SpringRoot>>,
    bundled: Query<'w, 's, Option<&'static EffectiveExpressionWeights>, With<silk::Aster>>,
    grass: Res<'w, bevy_grass::GrassStats>,
    toon: Query<'w, 's, &'static MeshMaterial3d<Silk>>,
    materials: Res<'w, Assets<Silk>>,
    players: Query<'w, 's, &'static AnimationPlayer>,
    clips: Query<'w, 's, (), With<bevy_vrm1::prelude::Vrma>>,
}

fn capture(
    mut commands: Commands,
    capture: Res<Capture>,
    avatars: AvatarStatus,
    journal: Option<Res<crate::RegionJournal>>,
    snapshot: Option<Res<crate::online::Snapshot>>,
    mut frames: Local<u32>,
    mut exit: MessageWriter<AppExit>,
) {
    if capture.started.elapsed() > Duration::from_secs(90) {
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
        springs,
        bundled,
        grass,
        toon,
        materials,
        players,
        clips,
    } = avatars;
    // Let the first commuters reach the plaza before framing the HUD.
    if !waiting.is_empty() {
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
        if *frames == 11 {
            println!(
                "Online tick {}, slot {}, seq {}, gathered {:?}, {ready}/{expected} player VRMs ready",
                s.tick,
                s.owner.slot,
                s.owner.seq,
                s.owner.inventory.items()[0].kind
            );
        }
    } else if journal.as_ref().unwrap().sim().tick() < 3 * u64::from(elnath_core::TICKS_PER_SECOND)
    {
        return;
    }
    *frames += 1;
    // Pipelines compile synchronously in smoke mode. Allow extraction, shadows
    // and the text atlas to reach the rendered frame before requesting readback.
    if *frames == 12 {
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
        let valid = bundled
            .iter()
            .flatten()
            .filter(|weights| {
                crate::viseme::NAMES
                    .into_iter()
                    .chain(["blink", "happy", "relaxed"])
                    .all(|name| weights.0.get(name).is_some_and(|w| (0.0..=1.).contains(w)))
            })
            .count();
        info!(
            "Resolved VRM expressions {valid}/{}",
            bundled.iter().count()
        );
        if valid != bundled.iter().count() {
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
        let scales = chests
            .iter()
            .filter_map(|c| bones.get(c.0).ok())
            .map(|bone| bone.scale);
        let stable = scales
            .clone()
            .filter(|s| s.is_finite() && s.abs_diff_eq(Vec3::ONE, 0.04))
            .count();
        let breathing = scales.filter(|s| *s != Vec3::ONE).count();
        info!("Secondary motion on {breathing} bundled chests, {stable} bounded");
        if stable != bundled.iter().count() || (stable > 0 && breathing == 0) {
            error!("Missing or unstable chest deformation");
            exit.write(AppExit::error());
            return;
        }
        let blades = grass.gpu.total_blades();
        let count = |kind| {
            toon.iter()
                .filter_map(|h| materials.get(&h.0))
                .filter(|m| {
                    m.kind == kind
                        && (kind == silk::HULL || m.paint.is_some())
                        && (!matches!(kind, silk::FACE | silk::HAIR) || m.sweep.is_some())
                })
                .count()
        };
        let parts = [silk::FACE, silk::HAIR, silk::IRIS, silk::HULL].map(count);
        info!("GPU grass blades {blades}, face maps / hair / eyes / outlines {parts:?}");
        let rigs = bundled.iter().count();
        // Each public fixture has 26 painted primitives and 15 outline hulls.
        if blades == 0
            || parts != [rigs, 2 * rigs, rigs, 15 * rigs]
            || toon.iter().count() != 41 * rigs
        {
            error!("Missing grass or fixture materials");
            exit.write(AppExit::error());
            return;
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
) {
    if capture.failed.load(Ordering::Relaxed) {
        error!("GPU pipeline compilation failed");
        exit.write(AppExit::error());
        return;
    }
    let result = write_png(event.image.clone(), &capture.path);
    match result {
        Ok(()) => {
            println!("Verified {}", capture.path.display());
            if !capture.portrait
                && journal.is_some()
                && let Some((_, mut face)) =
                    roots.iter_mut().find(|(p, _)| player.contains(p.parent()))
            {
                // Sustain the vowel through extraction and GPU readback.
                face.say("Aaaaaah!", true);
                capture.portrait = true;
                capture.path.set_file_name("portrait.png");
            } else {
                exit.write(AppExit::Success);
            }
        }
        Err(err) => {
            eprintln!("Screenshot failed: {err}");
            exit.write(AppExit::error());
        }
    }
}

fn write_png(image: Image, path: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let frame = image.try_into_dynamic()?.into_rgb8();
    std::fs::create_dir_all(path.parent().unwrap())?;
    frame.save(path)?;
    let decoded = image::open(path)?.into_rgb8();
    if frame.dimensions() != (1280, 720) || frame != decoded || !has_scene(&decoded) {
        return Err("empty, incomplete or corrupt scene".into());
    }
    Ok(())
}

// Ignore HUD edges. A solid clear colour with overlaid text must fail too.
fn has_scene(frame: &image::RgbImage) -> bool {
    let (w, h) = frame.dimensions();
    if w < 320 || h < 180 {
        return false;
    }
    let mut colors = std::collections::HashSet::new();
    for y in (h / 4..3 * h / 4).step_by(4) {
        for x in (w / 4..7 * w / 10).step_by(4) {
            colors.insert(frame[(x, y)].0.map(|channel| channel >> 4));
        }
    }
    colors.len() >= 32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blank_frame_with_hud_fails() {
        let mut blank = image::RgbImage::new(640, 360);
        for x in 0..640 {
            blank[(x, 10)] = image::Rgb([x as u8, 128, 255]);
        }
        assert!(!has_scene(&blank));
    }
}
