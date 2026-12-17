//! Hidden-window GPU readback. A successful exit requires a decoded, nonblank PNG.
use bevy::{
    prelude::*,
    render::view::screenshot::{Screenshot, ScreenshotCaptured},
};
use bevy_vrm1::prelude::{Initialized, LookAt, MToonMaterial, SpringRoot, VrmHandle};
use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

pub struct Smoke(pub PathBuf);

impl Plugin for Smoke {
    fn build(&self, app: &mut App) {
        app.insert_resource(Capture {
            path: self.0.join("elnath.png"),
            started: Instant::now(),
        })
        .add_systems(Update, capture);
    }
}

#[derive(Resource)]
struct Capture {
    path: PathBuf,
    started: Instant,
}

#[derive(bevy::ecs::system::SystemParam)]
struct AvatarStatus<'w, 's> {
    waiting: Query<'w, 's, (), With<crate::avatar::Waiting>>,
    models: Query<'w, 's, (Has<Initialized>, Has<LookAt>), With<VrmHandle>>,
    springs: Query<'w, 's, (), With<SpringRoot>>,
    toon: Query<'w, 's, &'static MeshMaterial3d<MToonMaterial>>,
    materials: Res<'w, Assets<MToonMaterial>>,
    players: Query<'w, 's, &'static AnimationPlayer>,
    clips: Query<'w, 's, (), With<bevy_vrm1::prelude::Vrma>>,
}

fn capture(
    mut commands: Commands,
    capture: Res<Capture>,
    avatars: AvatarStatus,
    journal: Res<crate::RegionJournal>,
    mut frames: Local<u32>,
    mut exit: MessageWriter<AppExit>,
) {
    if capture.started.elapsed() > Duration::from_secs(90) {
        error!("GPU screenshot timed out");
        exit.write(AppExit::error());
        return;
    }
    let AvatarStatus {
        waiting,
        models,
        springs,
        toon,
        materials,
        players,
        clips,
    } = avatars;
    // Let the first commuters reach the plaza before framing the HUD.
    if !waiting.is_empty() || journal.sim.tick() < 3 * u64::from(elnath_core::TICKS_PER_SECOND) {
        return;
    }
    *frames += 1;
    // Pipelines compile synchronously in smoke mode. Allow extraction, shadows
    // and the text atlas to reach the rendered frame before requesting readback.
    if *frames == 12 {
        info!(
            "Live region tick {} at {} Hz, {:?}",
            journal.sim.tick(),
            elnath_core::TICKS_PER_SECOND,
            journal.sim.clock()
        );
        let ready = models.iter().filter(|(init, gaze)| *init && *gaze).count();
        let playing = players
            .iter()
            .filter(|p| p.playing_animations().next().is_some())
            .count();
        info!(
            "VRM initialized with gaze {ready}/{}, spring roots {}, MToon meshes {}, active animation players {playing}",
            models.iter().count(),
            springs.iter().count(),
            toon.iter().count()
        );
        if ready != models.iter().count() || playing < clips.iter().count() {
            error!("Incomplete VRM initialization");
            exit.write(AppExit::error());
            return;
        }
        // More than one model implies the bundled residents loaded too.
        // The fallback and a lone local override have no such contract.
        if ready > 1 {
            let painted = toon
                .iter()
                .filter_map(|handle| materials.get(&handle.0))
                .filter(|m| m.base_color_texture.is_some() && m.shade_multiply_texture.is_some());
            let faces = painted
                .clone()
                .filter(|m| m.shading_shift_texture.is_some())
                .count();
            let highlights = painted.filter(|m| m.matcap_texture.is_some()).count();
            info!("Painted face masks {faces}, hair highlights {highlights}");
            if faces < ready - 1 || highlights < ready - 1 {
                error!("Missing resident face or hair maps");
                exit.write(AppExit::error());
                return;
            }
        }
        commands.spawn(Screenshot::primary_window()).observe(save);
    }
}

fn save(event: On<ScreenshotCaptured>, capture: Res<Capture>, mut exit: MessageWriter<AppExit>) {
    let result = write_png(event.image.clone(), &capture.path);
    match result {
        Ok(()) => {
            println!("Verified {}", capture.path.display());
            exit.write(AppExit::Success);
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
        for x in (w / 4..3 * w / 4).step_by(4) {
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
