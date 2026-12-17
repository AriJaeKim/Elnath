//! Hidden-window GPU readback. A successful exit requires a decoded, nonblank PNG.
use bevy::{
    prelude::*,
    render::view::screenshot::{Screenshot, ScreenshotCaptured},
};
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

fn capture(
    mut commands: Commands,
    capture: Res<Capture>,
    mut frames: Local<u32>,
    mut exit: MessageWriter<AppExit>,
) {
    if capture.started.elapsed() > Duration::from_secs(90) {
        error!("GPU screenshot timed out");
        exit.write(AppExit::error());
        return;
    }
    *frames += 1;
    // Pipelines compile synchronously in smoke mode. Allow extraction, shadows
    // and the text atlas to reach the rendered frame before requesting readback.
    if *frames == 12 {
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
    if frame != decoded || !has_scene(&decoded) {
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
