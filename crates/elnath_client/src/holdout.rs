//! Clean-room, single-pose turntable. The camera and report share one shot order.
use crate::{
    Chase, Player,
    avatar::PlayerRig,
    locomotion::Skeleton,
    motion_qa::scalp::{Coverage, Meshes, Scalp},
    qa, silk,
};
use bevy::{camera::visibility::RenderLayers, post_process::bloom::Bloom, prelude::*};
use elnath_sim::Simulation;
use image::RgbImage;
use serde::Serialize;

const LAYER: usize = 1;
pub(crate) const TUNE: [i32; 4] = [-60, -30, 30, 60];
pub(crate) const HOLDOUT: [i32; 2] = [-45, 45];
const COUNT: usize = TUNE.len() + HOLDOUT.len();
const MIN_MIRROR_DICE_PCT: u32 = 55;

// Motion QA orbits the same angles in the same order.
pub(crate) fn angles() -> impl Iterator<Item = i32> {
    TUNE.into_iter().chain(HOLDOUT)
}

pub(crate) fn offset(yaw_deg: i32) -> Vec3 {
    Quat::from_rotation_y((yaw_deg as f32).to_radians()) * Vec3::Z * 2.35
}

pub(crate) fn split(yaw_deg: i32) -> &'static str {
    if TUNE.contains(&yaw_deg) {
        "tune"
    } else {
        "holdout"
    }
}

pub fn backdrop(
    mut commands: Commands,
    camera: Single<(Entity, &mut Camera), With<Chase>>,
    sun: Single<Entity, With<DirectionalLight>>,
) {
    let (id, mut camera) = camera.into_inner();
    camera.clear_color = ClearColorConfig::Custom(Color::BLACK);
    commands
        .entity(id)
        .remove::<Bloom>()
        .insert((RenderLayers::layer(LAYER), bevy_grass::NoGrass));
    commands.entity(*sun).insert(RenderLayers::layer(LAYER));
}

// Meshes and outline hulls arrive asynchronously under the player rig.
pub fn isolate(
    mut commands: Commands,
    player: Single<Entity, With<Player>>,
    children: Query<&Children>,
    meshes: Query<(), (With<Mesh3d>, Without<RenderLayers>)>,
) {
    for id in children.iter_descendants(*player) {
        if meshes.contains(id) {
            commands.entity(id).insert(RenderLayers::layer(LAYER));
        }
    }
}

type Rig = (
    Entity,
    Option<&'static Skeleton>,
    Has<silk::Aster>,
    &'static ChildOf,
);

/// The colour check in [`crown`] is calibrated for Aster. Other hair partings show
/// forehead inside its band, so measure posed triangles for every other rig.
pub fn measure_scalp(
    mut suite: ResMut<qa::Suite>,
    meshes: Meshes,
    rig: Query<Rig, With<PlayerRig>>,
    globals: Query<&GlobalTransform>,
    locals: Query<&Transform>,
) {
    // The clock is frozen from the first shot on, so one pose serves every angle.
    let Some(sweep) = suite
        .bypass_change_detection()
        .sweep
        .as_mut()
        .filter(|s| !s.frames.is_empty() && s.scalp.is_empty())
    else {
        return;
    };
    let Ok((root, skeleton, false, parent)) = rig.single() else {
        return;
    };
    let Ok(subject) = locals.get(parent.parent()) else {
        return;
    };
    if let Some(parts) = meshes.pose(root, skeleton.map(Skeleton::head), &globals) {
        let scalp = Scalp::new(&parts);
        sweep.scalp = angles()
            .map(|yaw| scalp.as_ref()?.at_yaw(subject.rotation, yaw))
            .collect();
    }
}

#[derive(Default)]
pub struct Sweep {
    frames: Vec<RgbImage>,
    /// One entry per angle once measured. `None` where no head was recognized.
    scalp: Vec<Option<Coverage>>,
}

impl Sweep {
    fn yaw(&self) -> i32 {
        // Update may run again after the final readback.
        angles().nth(self.frames.len().min(COUNT - 1)).unwrap()
    }

    pub fn offset(&self) -> Vec3 {
        offset(self.yaw())
    }

    pub fn filename(&self) -> String {
        filename(self.yaw())
    }

    pub fn record(&mut self, frame: RgbImage) -> bool {
        self.frames.push(frame);
        self.frames.len() == COUNT
    }

    pub fn report(&self, sim: &Simulation) -> Result<Report, Box<dyn std::error::Error>> {
        if self.frames.len() != COUNT || sim.tick() != qa::TICK {
            return Err("incomplete turntable or unexpected replay tick".into());
        }
        Ok(Report {
            schema_version: 1,
            mode: "qa-holdout",
            seed: crate::REGION.seed,
            tick: sim.tick(),
            replay_digest: sim.digest()?,
            tune: self.check(&TUNE, 0, 75),
            holdout: self.check(&HOLDOUT, TUNE.len(), 80),
        })
    }

    fn check(&self, angles: &[i32], start: usize, min_ratio_pct: u32) -> Split {
        let shots: Vec<_> = angles
            .iter()
            .enumerate()
            .map(|(index, &yaw)| {
                let i = start + index;
                let mut shot = analyze(&self.frames[i], yaw);
                if let Some(coverage) = self.scalp.get(i).cloned().flatten() {
                    shot.judge_by(coverage);
                }
                // Only reject the later copy. Holdout content cannot change tune results.
                if self.frames[..i].contains(&self.frames[i]) {
                    shot.errors.push("duplicate pixels");
                }
                shot
            })
            .collect();
        let pairs: Vec<_> = shots
            .iter()
            .zip(shots.iter().rev())
            .take(shots.len() / 2)
            .enumerate()
            .map(|(i, (left, right))| {
                let a = &self.frames[start + i];
                let b = &self.frames[start + angles.len() - 1 - i];
                let overlap = a
                    .rows()
                    .zip(b.rows())
                    .map(|(row, other)| {
                        row.zip(other.rev())
                            .filter(|(l, r)| foreground(l) && foreground(r))
                            .count() as u32
                    })
                    .sum::<u32>();
                Pair::compare(left, right, overlap, min_ratio_pct)
            })
            .collect();
        Split {
            passed: !pairs.is_empty()
                && pairs.iter().all(|p| p.passed)
                && shots.iter().all(|s| s.errors.is_empty()),
            min_ratio_pct,
            min_mirror_dice_pct: MIN_MIRROR_DICE_PCT,
            shots,
            pairs,
        }
    }
}

pub fn planned_pngs() -> Vec<String> {
    angles().map(filename).collect()
}

pub(crate) fn filename(yaw: i32) -> String {
    format!("{}-yaw{yaw:+}.png", split(yaw))
}

#[derive(Serialize)]
pub struct Report {
    schema_version: u32,
    mode: &'static str,
    seed: u64,
    tick: u64,
    replay_digest: String,
    tune: Split,
    holdout: Split,
}

impl Report {
    pub fn passed(&self) -> bool {
        self.tune.passed && self.holdout.passed
    }

    pub fn failure_summary(&self) -> String {
        let mut reasons = Vec::new();
        for (name, split) in [("tune", &self.tune), ("holdout", &self.holdout)] {
            for shot in &split.shots {
                if !shot.errors.is_empty() {
                    reasons.push(format!(
                        "{name} yaw {:+}: {}",
                        shot.yaw_deg,
                        shot.errors.join(", ")
                    ));
                }
            }
            for pair in split.pairs.iter().filter(|p| !p.passed) {
                reasons.push(format!(
                    "{name} +/-{}: area {}%, median width {}%, height {}% (min {}%), mirror Dice {}% (min {}%)",
                    pair.abs_yaw_deg, pair.area_ratio_pct, pair.median_width_ratio_pct, pair.height_ratio_pct,
                    split.min_ratio_pct, pair.mirror_dice_pct, split.min_mirror_dice_pct,
                ));
            }
        }
        reasons.join("; ")
    }
}

#[derive(Serialize)]
struct Split {
    passed: bool,
    min_ratio_pct: u32,
    min_mirror_dice_pct: u32,
    shots: Vec<Shot>,
    pairs: Vec<Pair>,
}

#[derive(Serialize)]
struct Pair {
    abs_yaw_deg: i32,
    area_ratio_pct: u32,
    median_width_ratio_pct: u32,
    height_ratio_pct: u32,
    mirror_dice_pct: u32,
    passed: bool,
}

impl Pair {
    fn compare(a: &Shot, b: &Shot, overlap: u32, min_pct: u32) -> Self {
        let ratio = |a: u32, b: u32| 100 * a.min(b) / a.max(b).max(1);
        let area = ratio(a.area_px, b.area_px);
        let width = ratio(a.median_width_px, b.median_width_px);
        let height = ratio(a.height_px, b.height_px);
        let mirror_dice_pct = 200 * overlap / (a.area_px + b.area_px).max(1);
        Self {
            abs_yaw_deg: b.yaw_deg,
            area_ratio_pct: area,
            median_width_ratio_pct: width,
            height_ratio_pct: height,
            mirror_dice_pct,
            passed: a.yaw_deg == -b.yaw_deg
                && area.min(width).min(height) >= min_pct
                && mirror_dice_pct >= MIN_MIRROR_DICE_PCT,
        }
    }
}

#[derive(Serialize)]
struct Shot {
    yaw_deg: i32,
    path: String,
    area_px: u32,
    width_px: u32,
    median_width_px: u32,
    height_px: u32,
    second_island_px: u32,
    crown_px: u32,
    crown_patch_px: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    scalp: Option<Coverage>,
    errors: Vec<&'static str>,
}

const EXPOSED: &str = "exposed scalp";

impl Shot {
    /// Measured coverage replaces the colour verdict. The pixel counts stay reported.
    fn judge_by(&mut self, coverage: Coverage) {
        self.errors.retain(|&e| e != EXPOSED);
        if !coverage.passed {
            self.errors.push(EXPOSED);
        }
        self.scalp = Some(coverage);
    }
}

// Eight-connected components keep diagonal strands together. Return the two largest areas.
fn islands(mask: &mut [bool], width: usize) -> [u32; 2] {
    let height = mask.len() / width;
    let mut largest = [0, 0];
    let mut stack = Vec::new();
    for i in 0..mask.len() {
        if !std::mem::take(&mut mask[i]) {
            continue;
        }
        stack.push(i);
        let mut area = 0;
        while let Some(p) = stack.pop() {
            area += 1;
            let (x, y) = (p % width, p / width);
            for row in y.saturating_sub(1)..=(y + 1).min(height - 1) {
                for col in x.saturating_sub(1)..=(x + 1).min(width - 1) {
                    let neighbor = row * width + col;
                    if std::mem::take(&mut mask[neighbor]) {
                        stack.push(neighbor);
                    }
                }
            }
        }
        if area > largest[0] {
            largest = [area, largest[0]];
        } else {
            largest[1] = largest[1].max(area);
        }
    }
    largest
}

fn foreground(pixel: &image::Rgb<u8>) -> bool {
    pixel.0.into_iter().any(|c| c > 12)
}

fn analyze(frame: &RgbImage, yaw_deg: i32) -> Shot {
    let (w, h) = frame.dimensions();
    let mut mask = Vec::with_capacity((w * h) as usize);
    let (mut left, mut right, mut top, mut bottom) = (w, 0, h, 0);
    let mut area_px = 0u32;
    let mut row_widths = vec![0; h as usize];
    for (x, y, pixel) in frame.enumerate_pixels() {
        let visible = foreground(pixel);
        mask.push(visible);
        if visible {
            area_px += 1;
            row_widths[y as usize] += 1;
            left = left.min(x);
            right = right.max(x + 1);
            top = top.min(y);
            bottom = bottom.max(y + 1);
        }
    }
    let width_px = right.saturating_sub(left);
    let height_px = bottom.saturating_sub(top);
    // A trailing ribbon can widen the bounds on one side. Compare typical occupied
    // width across the body, preserving the full bounds for the clipping check.
    row_widths.retain(|&n| n > 0);
    row_widths.sort_unstable();
    let median_width_px = row_widths.get(row_widths.len() / 2).copied().unwrap_or(0);
    let mut errors = Vec::new();
    if area_px < w * h / 50 || height_px < h / 2 || width_px < w / 20 {
        errors.push("blank or undersized");
    }
    if left == 0 || top == 0 || right == w || bottom == h {
        errors.push("clipped");
    }
    let (crown_px, crown_patch_px) = crown(frame, &mask, top, height_px);
    if crown_px < 32 {
        errors.push("missing crown");
    } else if crown_patch_px >= 12 && crown_patch_px * 100 >= crown_px * 5 {
        errors.push(EXPOSED);
    }
    let [_, second_island_px] = islands(&mut mask, w.max(1) as usize);
    if second_island_px >= 16.max(area_px.div_ceil(500)) {
        errors.push("detached silhouette");
    }
    Shot {
        yaw_deg,
        path: filename(yaw_deg),
        area_px,
        width_px,
        median_width_px,
        height_px,
        second_island_px,
        crown_px,
        crown_patch_px,
        scalp: None,
        errors,
    }
}

// Calibrated for the dark-haired traveler under Midday/Clear. Skip narrow flyaways,
// sample the central 60% of each row, and stop above the forehead.
fn crown(frame: &RgbImage, mask: &[bool], top: u32, height: u32) -> (u32, u32) {
    let w = frame.width() as usize;
    let row = |y: u32| &mask[y as usize * w..(y as usize + 1) * w];
    let Some(start) = (top..top + height / 10)
        .find(|&y| row(y).iter().filter(|&&v| v).count() >= (height / 10) as usize)
    else {
        return (0, 0);
    };
    let depth = height / 20;
    let mut warm = vec![false; w * depth as usize];
    let mut samples = 0;
    for y in start..start + depth {
        let line = row(y);
        let Some(left) = line.iter().position(|&v| v) else {
            continue;
        };
        let right = line.iter().rposition(|&v| v).unwrap() + 1;
        let inset = (right - left) / 5;
        for x in left + inset..right - inset {
            if line[x] {
                samples += 1;
                let [r, g, b] = frame[(x as u32, y)].0;
                warm[(y - start) as usize * w + x] = r >= 150
                    && g >= 90
                    && b >= 65
                    && r.saturating_sub(g) >= 12
                    && g >= b
                    && g - b <= 65;
            }
        }
    }
    (samples, islands(&mut warm, w)[0])
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgb;
    use serde_json::json;

    const SKIN: Rgb<u8> = Rgb([238, 183, 151]);

    fn fixture(index: usize, width: u32) -> RgbImage {
        let left = 160 - width / 2;
        RgbImage::from_fn(320, 240, |x, y| {
            if (20..220).contains(&y) && (left..left + width).contains(&x) {
                if (48..68).contains(&y) {
                    SKIN
                } else {
                    Rgb([60 + index as u8, 54, 108])
                }
            } else {
                Rgb([0; 3])
            }
        })
    }

    fn replay() -> Simulation {
        let bundle = elnath_worldgen::generate(crate::REGION).unwrap();
        let mut sim = Simulation::new(&bundle, 1).unwrap();
        for _ in 0..qa::TICK {
            sim.step(&[elnath_sim::RegionIntent::Move([0; 3])]).unwrap();
        }
        sim
    }

    #[test]
    fn camera_and_report_require_distinct_complete_splits() {
        let sim = replay();
        let mut sweep = Sweep::default();
        let mut paths = std::collections::HashSet::new();
        for (i, yaw) in [-60, -30, 30, 60, -45, 45].into_iter().enumerate() {
            assert!(sweep.report(&sim).is_err());
            let offset = sweep.offset();
            assert_eq!(offset.x.atan2(offset.z).to_degrees().round() as i32, yaw);
            assert!(paths.insert(sweep.filename()));
            assert_eq!(sweep.record(fixture(i, 60)), i == 5);
        }
        let report = sweep.report(&sim).unwrap();
        assert!(report.passed());
        let value = json!(report);
        assert_eq!(value["replay_digest"], sim.digest().unwrap());
        for (name, expected) in [("tune", vec![-60, -30, 30, 60]), ("holdout", vec![-45, 45])] {
            let shots = value[name]["shots"].as_array().unwrap();
            assert_eq!(shots.len(), expected.len());
            for (shot, yaw) in shots.iter().zip(expected) {
                assert_eq!(shot["yaw_deg"], yaw);
                assert_eq!(shot["path"], format!("{name}-yaw{yaw:+}.png"));
                assert!(shot["area_px"].as_u64().unwrap() > 0);
            }
        }
        assert_eq!(value, json!(sweep.report(&sim).unwrap()));
        sweep.frames[5] = sweep.frames[0].clone();
        let duplicate = sweep.report(&sim).unwrap();
        assert!(!duplicate.passed());
        assert_eq!(json!(duplicate.tune), value["tune"]);
        assert_eq!(duplicate.holdout.shots[1].errors, ["duplicate pixels"]);
        assert_eq!(
            duplicate.failure_summary(),
            "holdout yaw +45: duplicate pixels"
        );
    }

    #[test]
    fn complete_sweep_rejects_the_wrong_tick() {
        let mut sim = replay();
        let sweep = Sweep {
            frames: (0..COUNT).map(|i| fixture(i, 100)).collect(),
            ..default()
        };
        sim.step(&[elnath_sim::RegionIntent::Move([0; 3])]).unwrap();
        assert!(sweep.report(&sim).is_err());
    }

    #[test]
    fn split_ratios_accept_the_exact_floor_and_reject_one_point_less() {
        let sim = replay();
        let mut sweep = Sweep {
            frames: (0..COUNT).map(|i| fixture(i, 100)).collect(),
            ..default()
        };
        for (index, floor, name) in [(0, 75, "tune"), (4, 80, "holdout")] {
            sweep.frames[index] = fixture(index, floor);
            let report = sweep.report(&sim).unwrap();
            assert!(report.passed());
            assert_eq!(
                json!(report)[name]["pairs"][0]["median_width_ratio_pct"],
                floor
            );
            sweep.frames[index] = fixture(index, floor - 1);
            let report = sweep.report(&sim).unwrap();
            assert!(!report.passed());
            assert!(report.failure_summary().starts_with(&format!("{name} +/-")));
            assert!(
                report
                    .failure_summary()
                    .contains(&format!("median width {}%", floor - 1))
            );
            sweep.frames[index] = fixture(index, 100);
        }
    }

    #[test]
    fn pair_thresholds_are_independent_and_detect_collapse_in_each_direction() {
        let sim = replay();
        let mut sweep = Sweep {
            frames: (0..6).map(|i| fixture(i, 100)).collect(),
            ..default()
        };
        for i in 0..6 {
            sweep.frames[i] = fixture(i, 48);
            let report = sweep.report(&sim).unwrap();
            assert_eq!(report.tune.passed, i >= 4);
            assert_eq!(report.holdout.passed, i < 4);
            sweep.frames[i] = fixture(i, 100);
        }
        sweep.frames[1] = fixture(1, 78);
        sweep.frames[4] = fixture(4, 78);
        let report = sweep.report(&sim).unwrap();
        assert!(report.tune.passed);
        assert!(!report.holdout.passed);
        assert_eq!(report.holdout.pairs[0].median_width_ratio_pct, 78);
    }

    #[test]
    fn narrow_trailing_ribbon_does_not_count_as_body_collapse() {
        let mut ribbon = fixture(0, 60);
        for y in 80..90 {
            for x in 50..130 {
                ribbon[(x, y)] = Rgb([200, 40, 70]);
            }
        }
        let sweep = Sweep {
            frames: vec![ribbon, fixture(1, 60)],
            ..default()
        };
        let result = sweep.check(&[-60, 60], 0, 75);
        assert_eq!(result.shots[0].width_px, 140);
        assert_eq!(result.pairs[0].median_width_ratio_pct, 100);
        assert!(result.passed);
    }

    #[test]
    fn mirrored_overlap_catches_displaced_equal_area_silhouettes() {
        let left = fixture(0, 60);
        let mut shifted = RgbImage::new(320, 240);
        image::imageops::overlay(&mut shifted, &fixture(1, 60), 55, 0);
        let sweep = Sweep {
            frames: vec![left, shifted],
            ..default()
        };
        let result = sweep.check(&HOLDOUT, 0, 80);
        assert_eq!(result.pairs[0].area_ratio_pct, 100);
        assert!(result.pairs[0].mirror_dice_pct < MIN_MIRROR_DICE_PCT);
        assert!(!result.passed);
    }

    #[test]
    fn island_cutoff_rounds_up_at_two_per_thousand() {
        // Keep total foreground fixed at 50,499. The exact cutoff is 100.998 pixels.
        let mut image = fixture(0, 252);
        for x in 10..20 {
            for y in 100..110 {
                image[(x, y)] = SKIN;
            }
        }
        image[(34, 219)] = Rgb([0; 3]);
        let below = analyze(&image, 30);
        assert_eq!((below.area_px, below.second_island_px), (50_499, 100));
        assert!(below.errors.is_empty());
        image[(35, 219)] = Rgb([0; 3]);
        image[(20, 109)] = SKIN;
        let above = analyze(&image, 30);
        assert_eq!((above.area_px, above.second_island_px), (50_499, 101));
        assert_eq!(above.errors, ["detached silhouette"]);
    }

    #[test]
    fn narrow_top_without_a_crown_fails_even_on_a_connected_body() {
        let mut image = fixture(0, 60);
        for y in 20..40 {
            for x in 130..190 {
                if x != 160 {
                    image[(x, y)] = Rgb([0; 3]);
                }
            }
        }
        assert_eq!(analyze(&image, 45).errors, ["missing crown"]);
    }

    #[test]
    fn blank_clipped_and_severed_frames_fail() {
        let blank = RgbImage::new(320, 240);
        assert!(analyze(&blank, 30).errors.contains(&"blank or undersized"));
        let mut image = fixture(0, 60);
        for x in 0..320 {
            image[(x, 120)] = Rgb([0; 3]);
        }
        assert!(analyze(&image, 30).errors.contains(&"detached silhouette"));
        let mut clipped = fixture(0, 60);
        for y in 0..20 {
            clipped[(160, y)] = SKIN;
        }
        assert!(analyze(&clipped, 30).errors.contains(&"clipped"));
    }

    #[test]
    fn measured_coverage_replaces_the_colour_verdict_in_both_directions() {
        let sim = replay();
        let mut sweep = Sweep {
            frames: (0..COUNT).map(|i| fixture(i, 100)).collect(),
            ..default()
        };
        let coverage = |exposed: usize| Coverage {
            visible_vertices: 100,
            exposed_vertices: exposed,
            ratio: 1. - exposed as f32 / 100.,
            passed: exposed == 0,
            exposed_regions: None,
        };
        // Forehead between two parted locks, under a covered scalp.
        for y in 21..28 {
            for x in 155..165 {
                sweep.frames[2][(x, y)] = SKIN;
            }
        }
        let exposed = "tune yaw +30: exposed scalp";
        assert_eq!(sweep.report(&sim).unwrap().failure_summary(), exposed);
        // An unrecognized head leaves the colour verdict in place.
        sweep.scalp = vec![None; COUNT];
        assert_eq!(sweep.report(&sim).unwrap().failure_summary(), exposed);

        sweep.scalp = vec![Some(coverage(0)); COUNT];
        let report = sweep.report(&sim).unwrap();
        assert!(report.passed());
        assert!(report.tune.shots[2].crown_patch_px >= 70);
        // Bare skin fails even where its colour looks like hair.
        sweep.scalp[5] = Some(coverage(50));
        let report = sweep.report(&sim).unwrap();
        assert_eq!(report.failure_summary(), "holdout yaw +45: exposed scalp");
        assert_eq!(json!(report)["holdout"]["shots"][1]["scalp"]["ratio"], 0.5);
    }

    #[test]
    fn crown_requires_a_contiguous_patch_and_excludes_face_and_trim() {
        let mut image = fixture(0, 60);
        for y in 20..30 {
            image[(131, y)] = SKIN;
            for x in (144..177).step_by(3) {
                if y % 3 == 0 {
                    image[(x, y)] = SKIN;
                }
            }
        }
        let clean = analyze(&image, 45);
        assert!(clean.errors.is_empty());
        assert_eq!(clean.crown_patch_px, 1);
        for y in 21..28 {
            for x in 155..165 {
                image[(x, y)] = SKIN;
            }
        }
        let exposed = analyze(&image, 45);
        assert!(exposed.crown_patch_px >= 70);
        assert_eq!(exposed.errors, ["exposed scalp"]);
    }
}
