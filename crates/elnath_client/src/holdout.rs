//! Clean-room, single-pose turntable. The camera and report share one shot order.
use crate::{
    Chase, Player,
    avatar::PlayerRig,
    locomotion::Skeleton,
    motion_qa::scalp::{Coverage, Meshes, Scalp},
    qa,
    render_qa::{
        clay,
        parity::{self, Geometry, Verdict},
    },
    silk,
};
use bevy::{camera::visibility::RenderLayers, post_process::bloom::Bloom, prelude::*};
use elnath_sim::Simulation;
use image::RgbImage;
use serde::Serialize;
use sha2::{Digest, Sha256};

const LAYER: usize = 1;
/// The front and both profiles are tuned too. 0 has no mirrored partner.
pub(crate) const TUNE: [i32; 7] = [-90, -60, -30, 0, 30, 60, 90];
pub(crate) const HOLDOUT: [i32; 2] = [-45, 45];
const COUNT: usize = TUNE.len() + HOLDOUT.len();
/// The seeded angle comes last.
const SHOTS: usize = COUNT + 1;
const MIN_MIRROR_DICE_PCT: u32 = 55;

/// The seeded angle stays this far from every fixed one, or it would repeat it.
const SEEDED_GAP_DEG: i32 = 5;
const SEEDED_DOMAIN: &[u8] = b"elnath-qa-holdout-yaw-v1";

fn angles() -> impl Iterator<Item = i32> {
    TUNE.into_iter().chain(HOLDOUT)
}

/// A view nobody picked. It follows from the finished avatar file, so it moves
/// whenever the model does and cannot be tuned for in advance.
fn seeded_yaw(avatar_sha256: &str) -> i32 {
    let digest = Sha256::new()
        .chain_update(SEEDED_DOMAIN)
        .chain_update(crate::REGION.seed.to_le_bytes())
        .chain_update(avatar_sha256)
        .finalize();
    let free: Vec<_> = (-90..=90)
        .filter(|yaw| angles().all(|fixed| (fixed - yaw).abs() >= SEEDED_GAP_DEG))
        .collect();
    let pick = u64::from_le_bytes(digest[..8].try_into().unwrap());
    free[(pick % free.len() as u64) as usize]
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

/// Everything but the backdrop, which has to wait for the camera to spawn.
pub(crate) fn register(app: &mut App) {
    app.add_systems(
        Update,
        (
            isolate,
            clay::dress.run_if(|suite: Res<qa::Suite>| {
                suite.sweep.as_ref().is_some_and(Sweep::wears_clay)
            }),
        ),
    )
    .add_systems(PostUpdate, measure_scalp.after(TransformSystems::Propagate));
    crate::render_qa::hold_springs(app);
    clay::on_shots(app, sample);
}

/// Keeps the geometry of the shot being taken until its pixels arrive.
fn sample(mut suite: ResMut<qa::Suite>, posed: clay::Posed) {
    if let Some(sweep) = suite.bypass_change_detection().sweep.as_mut() {
        sweep.sampled = posed.geometry();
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
        sweep.scalp = sweep
            .yaws()
            .map(|yaw| scalp.as_ref()?.at_yaw(subject.rotation, yaw))
            .collect();
    }
}

/// Every angle in Beauty, then every angle again in Clay.
pub struct Sweep {
    avatar_sha256: String,
    seeded_yaw: i32,
    /// Beauty only.
    frames: Vec<RgbImage>,
    /// One entry per angle once measured. `None` where no head was recognized.
    scalp: Vec<Option<Coverage>>,
    sampled: Option<Geometry>,
    /// One per frame, taken when its Clay arrives. `None` if nothing was posed.
    beauty: Vec<Option<Geometry>>,
    parity: Vec<Verdict>,
}

impl Sweep {
    pub fn new(avatar_sha256: String) -> Self {
        Self {
            seeded_yaw: seeded_yaw(&avatar_sha256),
            avatar_sha256,
            frames: Vec::new(),
            scalp: Vec::new(),
            sampled: None,
            beauty: Vec::new(),
            parity: Vec::new(),
        }
    }

    /// The fixed angles, then the seeded one.
    fn yaws(&self) -> impl Iterator<Item = i32> + use<> {
        angles().chain([self.seeded_yaw])
    }

    /// The Beauty shots are done.
    fn wears_clay(&self) -> bool {
        self.frames.len() == SHOTS
    }

    fn yaw(&self) -> i32 {
        let index = if self.wears_clay() {
            self.parity.len()
        } else {
            self.frames.len()
        };
        // Update may run again after the final readback.
        self.yaws().nth(index.min(SHOTS - 1)).unwrap()
    }

    pub fn offset(&self) -> Vec3 {
        offset(self.yaw())
    }

    pub fn filename(&self) -> String {
        if self.wears_clay() {
            clay_filename(self.yaw())
        } else {
            self.beauty_filename(self.frames.len())
        }
    }

    fn beauty_filename(&self, index: usize) -> String {
        angles()
            .nth(index)
            .map_or_else(|| format!("seeded-yaw{:+}.png", self.seeded_yaw), filename)
    }

    pub fn planned_pngs(&self) -> Vec<String> {
        (0..SHOTS)
            .map(|index| self.beauty_filename(index))
            .chain(self.yaws().map(clay_filename))
            .collect()
    }

    /// Takes the pixels of the shot sampled last. True once every pair is judged.
    pub fn record(&mut self, frame: RgbImage) -> bool {
        let geometry = self.sampled.take();
        if !self.wears_clay() {
            self.frames.push(frame);
            self.beauty.push(geometry);
            return false;
        }
        let beauty = self
            .beauty
            .get_mut(self.parity.len())
            .and_then(Option::take);
        let name = format!("yaw{:+}", self.yaw());
        self.parity.push(parity::judge(
            &name,
            beauty.as_ref(),
            geometry.as_ref(),
            &frame,
        ));
        self.parity.len() == SHOTS
    }

    pub fn report(&self, sim: &Simulation) -> Result<Report, Box<dyn std::error::Error>> {
        if self.frames.len() != SHOTS || self.parity.len() != SHOTS || sim.tick() != qa::TICK {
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
            seeded: self.seeded(),
            parity: self.parity.iter().map(|pair| pair.report.clone()).collect(),
            parity_failures: self
                .parity
                .iter()
                .filter_map(|pair| pair.failure.clone())
                .collect(),
        })
    }

    /// One shot without a mirrored partner, so only its own checks count.
    fn seeded(&self) -> Seeded {
        let mut shot = self.shot(COUNT, self.seeded_yaw);
        shot.path = self.beauty_filename(COUNT);
        Seeded {
            yaw_deg: self.seeded_yaw,
            avatar_sha256: self.avatar_sha256.clone(),
            passed: shot.errors.is_empty(),
            shot,
        }
    }

    fn shot(&self, i: usize, yaw: i32) -> Shot {
        let mut shot = analyze(&self.frames[i], yaw);
        if let Some(coverage) = self.scalp.get(i).cloned().flatten() {
            shot.judge_by(coverage);
        }
        // Only reject the later copy. Holdout content cannot change tune results.
        if self.frames[..i].contains(&self.frames[i]) {
            shot.errors.push("duplicate pixels");
        }
        shot
    }

    fn check(&self, angles: &[i32], start: usize, min_ratio_pct: u32) -> Split {
        let shots: Vec<_> = angles
            .iter()
            .enumerate()
            .map(|(index, &yaw)| self.shot(start + index, yaw))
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

fn clay_filename(yaw: i32) -> String {
    format!("clay-yaw{yaw:+}.png")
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
    seeded: Seeded,
    /// One Beauty and Clay pair per angle.
    parity: Vec<serde_json::Value>,
    #[serde(skip)]
    parity_failures: Vec<String>,
}

#[derive(Serialize)]
struct Seeded {
    yaw_deg: i32,
    /// With the region seed, this fixes the angle.
    avatar_sha256: String,
    passed: bool,
    shot: Shot,
}

impl Report {
    pub fn passed(&self) -> bool {
        self.tune.passed
            && self.holdout.passed
            && self.seeded.passed
            && self.parity_failures.is_empty()
    }

    pub fn failure_summary(&self) -> String {
        let mut reasons = Vec::new();
        let blame = |name: &str, shot: &Shot| {
            (!shot.errors.is_empty())
                .then(|| format!("{name} yaw {:+}: {}", shot.yaw_deg, shot.errors.join(", ")))
        };
        for (name, split) in [("tune", &self.tune), ("holdout", &self.holdout)] {
            reasons.extend(split.shots.iter().filter_map(|shot| blame(name, shot)));
            for pair in split.pairs.iter().filter(|p| !p.passed) {
                reasons.push(format!(
                    "{name} +/-{}: area {}%, median width {}%, height {}% (min {}%), mirror Dice {}% (min {}%)",
                    pair.abs_yaw_deg, pair.area_ratio_pct, pair.median_width_ratio_pct, pair.height_ratio_pct,
                    split.min_ratio_pct, pair.mirror_dice_pct, split.min_mirror_dice_pct,
                ));
            }
        }
        reasons.extend(blame("seeded", &self.seeded.shot));
        reasons.extend(self.parity_failures.iter().cloned());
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
    use crate::render_qa::clay::tests::{SIZE, grey, parts, shoot};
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

    /// A finished run over these Beauty frames, with a Clay pair for each.
    fn finished(frames: Vec<RgbImage>) -> Sweep {
        let mut sweep = Sweep::new("test".into());
        for frame in frames {
            sweep.sampled = Some(shoot(&parts()));
            assert!(!sweep.record(frame));
        }
        for i in 1..=SHOTS {
            sweep.sampled = Some(shoot(&parts()));
            assert_eq!(sweep.record(grey(SIZE)), i == SHOTS);
        }
        sweep
    }

    fn full(width: u32) -> Sweep {
        finished((0..SHOTS).map(|i| fixture(i, width)).collect())
    }

    fn partial(frames: Vec<RgbImage>) -> Sweep {
        Sweep {
            frames,
            ..Sweep::new("test".into())
        }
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
        let mut sweep = Sweep::new("test".into());
        let seeded = sweep.seeded_yaw;
        let yaws = [-90, -60, -30, 0, 30, 60, 90, -45, 45, seeded];
        let planned = sweep.planned_pngs();
        let mut paths = Vec::new();
        for (i, yaw) in yaws.into_iter().chain(yaws).enumerate() {
            assert!(sweep.report(&sim).is_err());
            assert_eq!(sweep.wears_clay(), i >= SHOTS);
            let offset = sweep.offset();
            assert_eq!(offset.x.atan2(offset.z).to_degrees().round() as i32, yaw);
            paths.push(sweep.filename());
            sweep.sampled = Some(shoot(&parts()));
            let frame = if i < SHOTS {
                fixture(i, 60)
            } else {
                grey(SIZE)
            };
            assert_eq!(sweep.record(frame), i == 2 * SHOTS - 1);
        }
        assert_eq!(paths, planned);
        let distinct: std::collections::HashSet<_> = paths.iter().collect();
        assert_eq!(distinct.len(), 2 * SHOTS);
        let report = sweep.report(&sim).unwrap();
        assert!(report.passed());
        let value = json!(report);
        assert_eq!(value["replay_digest"], sim.digest().unwrap());
        for (name, expected) in [("tune", &yaws[..7]), ("holdout", &yaws[7..9])] {
            let shots = value[name]["shots"].as_array().unwrap();
            assert_eq!(shots.len(), expected.len());
            for (shot, yaw) in shots.iter().zip(expected) {
                assert_eq!(shot["yaw_deg"], *yaw);
                assert_eq!(shot["path"], format!("{name}-yaw{yaw:+}.png"));
                assert!(shot["area_px"].as_u64().unwrap() > 0);
            }
        }
        assert_eq!(value, json!(sweep.report(&sim).unwrap()));
        // The seeded view and every pair are in the report, apart from the splits.
        assert_eq!(value["seeded"]["yaw_deg"], seeded);
        assert_eq!(value["seeded"]["avatar_sha256"], "test");
        assert_eq!(value["seeded"]["passed"], true);
        let path = format!("seeded-yaw{seeded:+}.png");
        assert_eq!(value["seeded"]["shot"]["path"], path);
        let pairs = value["parity"].as_array().unwrap();
        assert_eq!(pairs.len(), SHOTS);
        for (pair, yaw) in pairs.iter().zip(yaws) {
            assert_eq!(pair["name"], format!("yaw{yaw:+}"));
            assert_eq!(pair["passed"], true);
        }
        sweep.frames[8] = sweep.frames[0].clone();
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
    fn seeded_yaw_is_fixed_by_the_avatar_and_clear_of_the_fixed_angles() {
        let mut picked = std::collections::HashSet::new();
        for i in 0..500 {
            let hash = format!("{i:064x}");
            let yaw = seeded_yaw(&hash);
            assert_eq!(yaw, seeded_yaw(&hash));
            assert_eq!(yaw, Sweep::new(hash).seeded_yaw);
            assert!((-90..=90).contains(&yaw));
            assert!(angles().all(|fixed| (fixed - yaw).abs() >= SEEDED_GAP_DEG));
            picked.insert(yaw);
        }
        assert!(picked.len() > 50, "{}", picked.len());
    }

    /// The scene is rasterized and recorded as a run does it, through `record`.
    #[test]
    fn moved_or_swapped_clay_geometry_fails_the_report() {
        let sim = replay();
        let (tick, digest) = (sim.tick(), sim.digest().unwrap());
        let report = |index: usize, change: &dyn Fn(&mut Geometry)| {
            let mut sweep = Sweep::new("test".into());
            for i in 0..2 * SHOTS {
                let mut geometry = shoot(&parts());
                if i == SHOTS + index {
                    change(&mut geometry);
                }
                sweep.sampled = Some(geometry);
                sweep.record(if i < SHOTS {
                    fixture(i, 100)
                } else {
                    grey(SIZE)
                });
            }
            sweep.report(&sim).unwrap()
        };
        let same = report(0, &|_| {});
        assert!(same.passed(), "{}", same.failure_summary());

        let moved = report(0, &|clay| {
            let mut moved = parts();
            moved[1].vertices[2].position.z += 1e-3;
            *clay = shoot(&moved);
        });
        let swapped = report(3, &|clay| {
            let covered = clay.coverage.iter().position(|&c| c).unwrap();
            clay.ids[covered] += 1;
        });
        let hidden = report(9, &|clay| *clay = shoot(&parts()[..1]));
        let yaw = same.seeded.yaw_deg;
        for (bad, index, name, count) in [
            (&moved, 0, "yaw-90".to_owned(), "depth_mismatches"),
            (&swapped, 3, "yaw+0".to_owned(), "id_mismatches"),
            (&hidden, 9, format!("yaw{yaw:+}"), "coverage_mismatches"),
        ] {
            assert!(!bad.passed());
            // Only the changed pair fails, and the pixel checks still pass.
            assert!(bad.tune.passed && bad.holdout.passed && bad.seeded.passed);
            assert_eq!(bad.parity_failures.len(), 1);
            let summary = bad.failure_summary();
            assert!(
                summary.starts_with(&format!("parity {name}: ")),
                "{summary}"
            );
            assert_eq!(bad.parity[index]["passed"], false);
            assert!(bad.parity[index][count].as_u64().unwrap() > 0);
        }
        assert_eq!(swapped.parity[3]["id_mismatches"], 1);
        // Reports read the region and never move it.
        assert_eq!((sim.tick(), sim.digest().unwrap()), (tick, digest));
    }

    #[test]
    fn clay_without_posed_geometry_fails_the_report() {
        let sim = replay();
        let mut sweep = Sweep::new("test".into());
        for i in 0..2 * SHOTS {
            sweep.record(fixture(i, 100));
        }
        let report = sweep.report(&sim).unwrap();
        assert!(!report.passed());
        assert_eq!(report.parity_failures.len(), SHOTS);
    }

    #[test]
    fn complete_sweep_rejects_the_wrong_tick() {
        let mut sim = replay();
        let sweep = full(100);
        sim.step(&[elnath_sim::RegionIntent::Move([0; 3])]).unwrap();
        assert!(sweep.report(&sim).is_err());
    }

    #[test]
    fn split_ratios_accept_the_exact_floor_and_reject_one_point_less() {
        let sim = replay();
        let mut sweep = full(100);
        for (index, floor, name) in [(0, 75, "tune"), (7, 80, "holdout")] {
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
        let mut sweep = full(100);
        for i in (0..COUNT).filter(|&i| TUNE.get(i) != Some(&0)) {
            sweep.frames[i] = fixture(i, 48);
            let report = sweep.report(&sim).unwrap();
            assert_eq!(report.tune.passed, i >= TUNE.len());
            assert_eq!(report.holdout.passed, i < TUNE.len());
            sweep.frames[i] = fixture(i, 100);
        }
        sweep.frames[1] = fixture(1, 78);
        sweep.frames[7] = fixture(7, 78);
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
        let sweep = partial(vec![ribbon, fixture(1, 60)]);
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
        let sweep = partial(vec![left, shifted]);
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
        let mut sweep = full(100);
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
                sweep.frames[4][(x, y)] = SKIN;
            }
        }
        let exposed = "tune yaw +30: exposed scalp";
        assert_eq!(sweep.report(&sim).unwrap().failure_summary(), exposed);
        // An unrecognized head leaves the colour verdict in place.
        sweep.scalp = vec![None; SHOTS];
        assert_eq!(sweep.report(&sim).unwrap().failure_summary(), exposed);

        sweep.scalp = vec![Some(coverage(0)); SHOTS];
        let report = sweep.report(&sim).unwrap();
        assert!(report.passed());
        assert!(report.tune.shots[4].crown_patch_px >= 70);
        // Bare skin fails even where its colour looks like hair.
        sweep.scalp[8] = Some(coverage(50));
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
