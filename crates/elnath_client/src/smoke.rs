//! Hidden-window GPU readback. A successful exit requires a decoded, nonblank PNG.
use crate::qa::{self, Metrics, SceneStats, Suite};
use crate::silk::{self, Silk};
use bevy::{
    prelude::*,
    render::view::screenshot::{Screenshot, ScreenshotCaptured},
};
use bevy_vrm1::prelude::{Initialized, LookAt, SpringRoot, VrmHandle};
use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

pub struct Smoke(pub PathBuf);

impl Plugin for Smoke {
    fn build(&self, app: &mut App) {
        app.insert_resource(Capture {
            dir: self.0.clone(),
            frames: 0,
            started: Instant::now(),
        })
        .add_systems(
            PreUpdate,
            gather
                .after(bevy::input::InputSystems)
                .before(crate::live::sample),
        )
        .add_systems(Update, capture);
    }
}

// Exercise the same held input as a player. The second harvest raises Foraging.
fn gather(
    suite: Option<Res<Suite>>,
    journal: Option<Res<crate::RegionJournal>>,
    snapshot: Option<Res<crate::online::Snapshot>>,
    mut keys: ResMut<ButtonInput<KeyCode>>,
) {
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
    let count = journal.sim.inventory(0).unwrap().items().len();
    if count == 0 || (count == 1 && journal.sim.tick() >= 105) {
        keys.press(KeyCode::KeyF);
    } else {
        keys.release(KeyCode::KeyF);
    }
}

#[derive(Resource)]
struct Capture {
    dir: PathBuf,
    frames: u32,
    started: Instant,
}

type ActorRoots<'w, 's> = Query<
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
    actors: ActorRoots<'w, 's>,
    waiting: Query<'w, 's, (), With<crate::avatar::Waiting>>,
    models: Query<'w, 's, (Has<Initialized>, Has<LookAt>), With<VrmHandle>>,
    springs: Query<'w, 's, (), With<SpringRoot>>,
    bundled: Query<'w, 's, (), With<silk::Aster>>,
    grass: Res<'w, bevy_grass::GrassStats>,
    toon: Query<'w, 's, &'static MeshMaterial3d<Silk>>,
    materials: Res<'w, Assets<Silk>>,
    players: Query<'w, 's, &'static AnimationPlayer>,
    clips: Query<'w, 's, (), With<bevy_vrm1::prelude::Vrma>>,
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
    if capture.started.elapsed() > Duration::from_secs(90) {
        error!("GPU screenshot timed out");
        exit.write(AppExit::error());
        return;
    }
    let AvatarStatus {
        actors,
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
        if capture.frames == 11 {
            println!(
                "Online tick {}, slot {}, seq {}, gathered {:?}, {ready}/{expected} player VRMs ready",
                s.tick,
                s.owner.slot,
                s.owner.seq,
                s.owner.inventory.items()[0].kind
            );
        }
    } else if journal.as_ref().unwrap().sim.tick() < qa::TICK {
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
            let sim = &journal.sim;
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
                journal.sim.tick(),
                elnath_core::TICKS_PER_SECOND,
                journal.sim.clock()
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
        let blades = grass.gpu.total_blades();
        let count = |kind| {
            toon.iter()
                .filter_map(|h| materials.get(&h.0))
                .filter(|m| {
                    m.kind == kind
                        && (kind == silk::HULL || m.paint.is_some())
                        && (kind != silk::FACE || m.sweep.is_some())
                })
                .count()
        };
        let parts = [silk::FACE, silk::HAIR, silk::IRIS, silk::HULL].map(count);
        info!("GPU grass blades {blades}, face maps / hair / eyes / outlines {parts:?}");
        if blades == 0 || parts.iter().any(|&n| n < bundled.iter().count()) {
            error!("Missing grass or fixture materials");
            exit.write(AppExit::error());
            return;
        }
        if let Some(mut suite) = suite {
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
                gpu_grass_blades: blades,
            });
        }
        commands.spawn(Screenshot::primary_window()).observe(save);
    }
}

fn save(
    event: On<ScreenshotCaptured>,
    mut capture: ResMut<Capture>,
    suite: Option<ResMut<Suite>>,
    journal: Option<Res<crate::RegionJournal>>,
    mut exit: MessageWriter<AppExit>,
) {
    let path = capture.dir.join(
        suite
            .as_ref()
            .map_or_else(|| "elnath.png".into(), |s| s.filename()),
    );
    let result = write_png(event.image.clone(), &path).and_then(|metrics| {
        println!("Verified {}", path.display());
        if let Some(mut suite) = suite {
            if !suite.record(metrics) {
                capture.frames = 0;
                return Ok(false);
            }
            let json = suite.json(&journal.unwrap().sim)?;
            std::fs::write(capture.dir.join("qa_report.json"), json)?;
        }
        Ok(true)
    });
    match result {
        Ok(false) => return,
        Ok(true) => exit.write(AppExit::Success),
        Err(err) => {
            eprintln!("Capture failed at {}: {err}", path.display());
            exit.write(AppExit::error())
        }
    };
}

fn write_png(image: Image, path: &Path) -> Result<Metrics, Box<dyn std::error::Error>> {
    let frame = image.try_into_dynamic()?.into_rgb8();
    std::fs::create_dir_all(path.parent().unwrap())?;
    frame.save(path)?;
    let decoded = image::open(path)?.into_rgb8();
    if frame.dimensions() != (1280, 720) || frame != decoded {
        return Err("incomplete or corrupt scene".into());
    }
    measure(&decoded).ok_or_else(|| "blank or low-contrast scene".into())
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
            colors.insert(rgb.map(|channel| channel >> 4));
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
