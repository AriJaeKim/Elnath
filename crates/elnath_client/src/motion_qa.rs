//! Hidden Vulkan baseline. Only input keys reach the solo journal.
mod angles;
mod continuity;
pub(crate) mod scalp;
#[cfg(test)]
mod session_tests;
#[cfg(test)]
mod tests;

use crate::{
    Chase, Player, RegionJournal,
    avatar::{PlayerRig, Waiting},
    locomotion::Skeleton,
    secondary::{
        Mode, Response,
        bind::Inventory,
        soft_tissue::SoftTissue,
        spring::{Managed, Owned, Stats},
    },
    smoke::{Capture, write_png},
};
use angles::{Lens, View};
use bevy::{
    prelude::*,
    render::{
        renderer::RenderAdapterInfo,
        view::screenshot::{Screenshot, ScreenshotCaptured},
    },
    time::TimeUpdateStrategy,
};
use bevy_vrm1::prelude::{
    Initialized, RestGlobalTransform, RestTransform, RestWorldTransform, SpringRoot,
};
use continuity::Continuity;
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    time::Duration,
};

// Presentation-only poses. Entry and release each take one third of the clip.
pub(crate) fn hold(frame: u64, start: u64, end: u64) -> f32 {
    let t = (frame.saturating_sub(start).min(end.saturating_sub(frame)) as f32 * 3.
        / (end - start) as f32)
        .min(1.);
    t * t * (3. - 2. * t)
}

pub(crate) fn contacts_enabled() -> bool {
    std::env::var_os("ELNATH_QA_DISABLE_CONTACTS").is_none()
}

const WARMUP: u64 = 120;
const SAMPLES: u64 = 1200;
const SHOTS: [u64; 3] = [0, 329, 492];
// One 3.2 s period of the public idle clip. The jump has settled by then and
// the regional squat has not begun.
const IDLE_LOOP: std::ops::Range<usize> = 640..832;

#[derive(Serialize)]
struct Sample {
    tick: u64,
    sample_id: u64,
    time_s: f64,
    replay_digest: String,
    wind_mps: [f32; 3],
    solver: Option<Stats>,
    // World positions after the plugin's last propagation, including terminal tails.
    joints_m: Vec<Vec<[f32; 3]>>,
}

#[derive(Serialize)]
struct Report<'a> {
    #[serde(flatten)]
    metadata: serde_json::Value,
    samples: &'a [Sample],
}

#[derive(Resource)]
pub(crate) struct Run {
    mode: Mode,
    path: PathBuf,
    avatar_sha256: String,
    expected: Option<[usize; 3]>,
    dir: PathBuf,
    samples: Vec<Sample>,
    shots: std::collections::BTreeMap<u64, String>,
    readback_failed: bool,
    // Local rotations per sample. The report keeps only their summary.
    poses: Vec<Vec<continuity::Joint>>,
    // The way the body faces per sample, split off the hips in `poses`.
    headings: Vec<Vec<continuity::Joint>>,
    sweep: angles::Sweep,
    // Posed once at the final tick, then shared by all six viewpoints.
    model: Option<Model>,
    staged: Option<usize>,
}

struct Model {
    points: Vec<Vec3>,
    scalp: Option<scalp::Scalp>,
}

/// Null entries were not measured. That is neither a pass nor a failure.
#[derive(Default, Serialize)]
struct Joints {
    session: Option<Continuity>,
    heading: Option<Continuity>,
    idle_loop: Option<Continuity>,
    walk_loop: Option<Continuity>,
    run_loop: Option<Continuity>,
}

impl Joints {
    fn clips(&self) -> [(&'static str, Option<&Continuity>); 5] {
        [
            ("session", self.session.as_ref()),
            ("heading", self.heading.as_ref()),
            ("idle loop", self.idle_loop.as_ref()),
            ("walk loop", self.walk_loop.as_ref()),
            ("run loop", self.run_loop.as_ref()),
        ]
    }

    fn verdict(&self) -> Option<bool> {
        let clips = self.clips();
        if clips.iter().any(|(_, c)| c.is_some_and(|c| !c.passed)) {
            return Some(false);
        }
        clips.iter().all(|(_, c)| c.is_some()).then_some(true)
    }

    fn failures(&self) -> Vec<String> {
        self.clips()
            .into_iter()
            .filter_map(|(name, c)| Some((name, c.filter(|c| !c.passed)?)))
            .map(|(name, c)| format!("{name}: {}", c.errors.join(", ")))
            .collect()
    }
}

/// Why a run of a shipped rig must fail. Only three measured passes return `None`.
fn regression(sweep: &angles::Sweep, joints: &Joints) -> Option<String> {
    let mut found: Vec<_> = [
        ("tune_pass", sweep.verdict(&crate::holdout::TUNE)),
        ("holdout_pass", sweep.verdict(&crate::holdout::HOLDOUT)),
        ("joint_continuity_pass", joints.verdict()),
    ]
    .into_iter()
    .filter_map(|(name, verdict)| match verdict {
        Some(true) => None,
        Some(false) => Some(format!("{name} failed")),
        None => Some(format!("{name} unmeasured")),
    })
    .collect();
    if found.is_empty() {
        return None;
    }
    found.extend(sweep.failures());
    found.extend(joints.failures());
    Some(format!("motion regression: {}", found.join("; ")))
}

type Error = Box<dyn std::error::Error>;

pub(crate) fn sha256(path: &Path) -> std::io::Result<String> {
    use std::{fmt::Write, io::Read};
    let mut hash = Sha256::new();
    let mut file = fs::File::open(path)?;
    let mut buffer = [0; 16384];
    loop {
        let n = file.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        hash.update(&buffer[..n]);
    }
    let mut hex = String::with_capacity(64);
    for byte in hash.finalize() {
        write!(hex, "{byte:02x}").unwrap();
    }
    Ok(hex)
}

/// An empty directory outside Git. Captures can show a private local avatar.
pub(crate) fn fresh_dir(output: &Path) -> Result<PathBuf, Error> {
    let dir = if output.exists() {
        output.canonicalize()?
    } else {
        let absolute = std::path::absolute(output)?;
        absolute
            .parent()
            .ok_or("Missing output parent")?
            .canonicalize()?
            .join(absolute.file_name().ok_or("Missing directory name")?)
    };
    if dir.ancestors().any(|p| p.join(".git").exists()) {
        return Err("Keep QA captures outside Git".into());
    }
    if !dir.exists() {
        fs::create_dir(&dir)?;
    }
    if fs::read_dir(&dir)?.next().is_some() {
        return Err("QA requires a fresh directory".into());
    }
    Ok(dir)
}

impl Run {
    pub fn new(
        path: &Path,
        output: &Path,
        expected: Option<[usize; 3]>,
        mode: Mode,
    ) -> Result<Self, Error> {
        if option_env!("ELNATH_BUILD_SHA").is_none() || option_env!("ELNATH_BUILD_DIRTY").is_none()
        {
            return Err("Build provenance unavailable".into());
        }
        let avatar_sha256 = sha256(path)?;
        let dir = fresh_dir(output)?;
        // Leave a durable failure record even if the renderer aborts before
        // Last runs. Only a fully flushed report replaces this marker.
        let marker = serde_json::json!({
            "schema_version":1, "build_sha":option_env!("ELNATH_BUILD_SHA"),
            "build_dirty":option_env!("ELNATH_BUILD_DIRTY")==Some("true"),
            "avatar_sha256":avatar_sha256, "secondary":mode, "expected_inventory":expected,
            "failure":"motion capture interrupted", "samples":[]
        });
        write_report(&dir.join("motion_report.json"), &marker)?;
        Ok(Self {
            mode,
            path: path.to_owned(),
            avatar_sha256,
            expected,
            dir,
            samples: Vec::with_capacity(SAMPLES as usize),
            shots: default(),
            readback_failed: false,
            poses: Vec::with_capacity(SAMPLES as usize),
            headings: Vec::with_capacity(SAMPLES as usize),
            sweep: default(),
            model: None,
            staged: None,
        })
    }

    fn continuity(&self, rig: Option<&Skeleton>) -> Joints {
        use continuity::*;
        let dt = 1. / elnath_core::TICKS_PER_SECOND as f32;
        let cycle = |run, limit| {
            let (frames, dt) = rig?.gait_cycle(run);
            Some(check(&frames, dt, true, limit))
        };
        // A clip beside a local avatar has its own, unknown period.
        let own_clip = self.path.with_extension("vrma").is_file();
        Joints {
            session: (!self.poses.is_empty()).then(|| check(&self.poses, dt, false, SESSION)),
            heading: (!self.headings.is_empty()).then(|| check(&self.headings, dt, false, HEADING)),
            idle_loop: self
                .poses
                .get(IDLE_LOOP)
                .filter(|_| !own_clip)
                .map(|frames| check(frames, dt, true, IDLE)),
            walk_loop: cycle(false, WALK),
            run_loop: cycle(true, RUN),
        }
    }

    fn report(
        &self,
        scene: &Scene,
        joints: &Joints,
        enforced: bool,
        failure: Option<&str>,
    ) -> Result<(), Error> {
        let inventory = scene.player.single().ok().map(|(inventory, ..)| inventory);
        let adapter = &*scene.adapter;
        let journal = &*scene.journal;
        let digest = match journal.as_ref().digest() {
            Ok(digest) => Some(digest),
            Err(_) if failure.is_some() => None,
            Err(err) => return Err(err.into()),
        };
        let mut uncovered = if let Some(regional) = scene.regional.as_deref() {
            let mut gaps = vec![
                "dense surface intersections",
                "30/120 Hz",
                "human motion review",
            ];
            if !regional.has_cloth() {
                gaps.push("cloth");
            }
            gaps
        } else {
            vec![
                "regional deformation",
                "surface contacts",
                "cloth",
                "30/120 Hz",
                "visual-only maneuvers",
            ]
        };
        if self.model.as_ref().is_none_or(|m| m.scalp.is_none()) {
            uncovered.push("scalp coverage");
        }
        if !scene.soft.is_empty() {
            uncovered.retain(|gap| *gap != "regional deformation");
            uncovered.push("garment contact with soft tissue");
        }
        if joints.idle_loop.is_none() {
            uncovered.push("idle loop seam");
        }
        let mut metadata = serde_json::json!({
            "schema_version":1, "build_sha":option_env!("ELNATH_BUILD_SHA"),
            "build_dirty":option_env!("ELNATH_BUILD_DIRTY")==Some("true"),
            "expected_inventory":self.expected,
            "avatar_sha256":self.avatar_sha256, "secondary":self.mode, "seed":crate::REGION.seed,
            "backend":format!("{:?}",adapter.backend),"adapter":adapter.name,"driver":adapter.driver,"driver_info":adapter.driver_info,
            "clock":"manual", "render_hz":elnath_core::TICKS_PER_SECOND, "warmup_ticks":WARMUP,
            "skipped_ticks":failure.is_none().then(|| journal.sim().tick().saturating_sub(WARMUP + self.samples.len() as u64)),
            "inventory": inventory, "failure":failure, "png_sha256":self.shots,
            "atlas_digest":digest, "tick":journal.sim().tick(),
            "regional":scene.regional.as_deref(),
            "regional_contacts":scene.regional.as_ref().map(|_|contacts_enabled()),
            "uncovered":uncovered,
            "joint_continuity":joints, "joint_continuity_pass":joints.verdict(),
            // Both shipped player rigs pass the limits. Local rigs are not held to them.
            "regressions_fail_run":enforced
        });
        // Absent for an avatar without soft-tissue masks.
        if let Ok(soft) = scene.soft.single() {
            metadata["soft_tissue"] = serde_json::to_value(soft.report())?;
        }
        // Kept apart from png_sha256, which covers the three timed shots.
        if let (Some(all), serde_json::Value::Object(sweep)) =
            (metadata.as_object_mut(), self.sweep.json())
        {
            all.extend(sweep);
        }
        let report = Report {
            metadata,
            samples: &self.samples,
        };
        let temp = self.dir.join("motion_report.tmp");
        write_report(&temp, &report)?;
        fs::rename(temp, self.dir.join("motion_report.json"))?;
        Ok(())
    }
}

fn write_report(path: &Path, report: &impl Serialize) -> Result<(), Error> {
    let mut writer = std::io::BufWriter::new(fs::File::create_new(path)?);
    serde_json::to_writer(&mut writer, report)?;
    writer.flush()?;
    writer.get_ref().sync_all()?;
    Ok(())
}

pub(crate) fn register(app: &mut App) {
    app.add_systems(
        PreUpdate,
        drive
            .after(bevy::input::InputSystems)
            .before(crate::live::sample),
    )
    .add_systems(
        Update,
        (
            orbit.after(crate::follow),
            crate::holdout::isolate.run_if(|run: Res<Run>| run.model.is_some()),
        ),
    )
    // The exit set reads the exit this may request.
    .add_systems(Last, record.before(bevy::app::OnAppExitSystems));
}

// Only after the clock has frozen. The input script and samples never see it.
fn orbit(
    mut run: ResMut<Run>,
    player: Single<&Transform, With<Player>>,
    mut camera: Single<&mut Transform, (With<Chase>, Without<Player>)>,
) {
    if run.model.is_some() {
        let index = run.sweep.captured();
        **camera = angles::camera(&player, angles::yaw(index));
        run.staged = Some(index);
    }
}

fn drive(
    journal: Res<RegionJournal>,
    mut keys: ResMut<ButtonInput<KeyCode>>,
    mut camera: Single<&mut Chase>,
) {
    keys.reset_all();
    camera.yaw = 0.;
    // Each input is sampled just before its fixed tick. Stay near the spawn plaza.
    let Some(id) = journal.sim().tick().checked_sub(WARMUP) else {
        return;
    };
    if let Some(key) = script(id) {
        keys.press(key);
    }
}

/// The key held for each sample of the session.
fn script(id: u64) -> Option<KeyCode> {
    Some(match id {
        120..150 | 312..324 => KeyCode::KeyW,
        150..180 | 324..336 => KeyCode::KeyS,
        300..312 => KeyCode::KeyD,
        336..348 => KeyCode::KeyA,
        480 => KeyCode::Space,
        _ => return None,
    })
}

type PlayerSprings<'w, 's> = Query<
    'w,
    's,
    (
        &'static Inventory,
        &'static Response,
        Option<&'static Owned>,
        Option<&'static Skeleton>,
        Has<crate::avatar::Shipped>,
    ),
    (With<PlayerRig>, With<Initialized>),
>;

#[derive(bevy::ecs::system::SystemParam)]
struct Scene<'w, 's> {
    regional: Option<Res<'w, crate::secondary::render::Metrics>>,
    soft: Query<'w, 's, &'static SoftTissue, With<PlayerRig>>,
    capture: Res<'w, Capture>,
    adapter: Res<'w, RenderAdapterInfo>,
    journal: Res<'w, RegionJournal>,
    waiting: Query<'w, 's, (), With<Waiting>>,
    player: PlayerSprings<'w, 's>,
    stock: Query<'w, 's, (), With<SpringRoot>>,
    managed: Query<'w, 's, (), With<Managed>>,
    globals: Query<'w, 's, &'static GlobalTransform>,
    props: Query<'w, 's, &'static bevy_vrm1::prelude::SpringJointProps>,
}

#[derive(bevy::ecs::system::SystemParam)]
struct Turntable<'w, 's> {
    meshes: scalp::Meshes<'w, 's>,
    rig: Query<'w, 's, (Entity, &'static ChildOf), With<PlayerRig>>,
    camera: Query<'w, 's, (&'static Camera, &'static GlobalTransform), With<Chase>>,
    locals: Query<'w, 's, &'static Transform>,
    roots: Query<'w, 's, &'static RestWorldTransform>,
    rests: Query<'w, 's, (&'static RestTransform, &'static RestGlobalTransform)>,
}

impl Turntable<'_, '_> {
    fn model(&self, scene: &Scene, rig: Option<&Skeleton>) -> Option<Model> {
        let (root, _) = self.rig.single().ok()?;
        let parts = self
            .meshes
            .pose(root, rig.map(Skeleton::head), &scene.globals)?;
        Some(Model {
            points: parts
                .iter()
                .flat_map(|p| p.vertices.iter().map(|v| v.position))
                .collect(),
            scalp: scalp::Scalp::new(&parts),
        })
    }

    fn actor(&self) -> Option<&Transform> {
        let (_, parent) = self.rig.single().ok()?;
        self.locals.get(parent.parent()).ok()
    }

    /// The bind rotation of the hips' parent in the model frame.
    fn hip_parent(&self, rig: &Skeleton) -> Option<Quat> {
        let (root, _) = self.rig.single().ok()?;
        let (_, hips) = rig.joints().into_iter().find(|(name, _)| *name == "hips")?;
        let (local, global) = self.rests.get(hips).ok()?;
        Some(continuity::rest_parent(
            self.roots.get(root).ok()?,
            local,
            global,
        ))
    }

    fn view(&self, model: &Model, yaw: i32) -> Option<View> {
        let subject = self.actor()?;
        let (camera, eye) = self.camera.single().ok()?;
        let lens = Lens {
            eye: eye.translation(),
            clip_from_world: camera.clip_from_view() * eye.to_matrix().inverse(),
        };
        Some(View::new(
            yaw,
            subject,
            &lens,
            &model.points,
            model.scalp.as_ref(),
        ))
    }
}

// Hash each verified PNG, or stop the run on the next frame.
fn shoot(
    commands: &mut Commands,
    name: String,
    store: impl Fn(&mut Run, String) + Send + Sync + 'static,
) {
    commands.spawn(Screenshot::primary_window()).observe(
        move |event: On<ScreenshotCaptured>, mut run: ResMut<Run>| {
            let path = run.dir.join(&name);
            match write_png(event.image.clone(), &path).and_then(|_| Ok(sha256(&path)?)) {
                Ok(hash) => store(&mut run, hash),
                Err(err) => {
                    error!("Motion readback failed: {err}");
                    run.readback_failed = true;
                }
            }
        },
    );
}

fn record(
    mut commands: Commands,
    scene: Scene,
    turntable: Turntable,
    mut run: ResMut<Run>,
    mut clock: ResMut<TimeUpdateStrategy>,
    fixed: Res<Time<Fixed>>,
    mut exit: MessageWriter<AppExit>,
) {
    let result = (|| -> Result<bool, Error> {
        scene.capture.check()?;
        if run.readback_failed {
            return Err("Motion readback failed".into());
        }
        let adapter = &*scene.adapter;
        if format!("{:?}", adapter.backend) != "Vulkan" {
            return Err("Expected Vulkan".into());
        }
        let journal = &*scene.journal;
        let tick = journal.sim().tick();
        if tick == 0 && !scene.waiting.is_empty() {
            return Ok(false);
        }
        let (inventory, response, owned, rig, _) = scene
            .player
            .single()
            .map_err(|_| "Missing initialized player")?;
        if let Some(reason) = scene.regional.as_ref().and_then(|m| m.failure) {
            return Err(reason.into());
        }
        let failure = if !inventory.valid() || inventory.chains == 0 && scene.regional.is_none() {
            Some("invalid or absent spring binding")
        } else if run
            .expected
            .is_some_and(|expected| inventory.counts() != expected)
        {
            Some("spring inventory mismatch")
        } else if (run.mode == Mode::Xpbd && inventory.chains > 0) != owned.is_some()
            || owned.is_some_and(|rig| !rig.matches(inventory))
            || inventory.joints.iter().any(|chain| {
                scene.stock.contains(chain[0]) == owned.is_some()
                    || chain
                        .iter()
                        .any(|&e| scene.managed.contains(e) != owned.is_some())
            })
        {
            Some("spring ownership mismatch")
        } else if owned.is_some_and(|rig| rig.stats.invalid) {
            Some("invalid spring pose")
        } else {
            None
        };
        if let Some(reason) = failure {
            return Err(reason.into());
        }
        *clock = TimeUpdateStrategy::ManualDuration(if tick < WARMUP + SAMPLES {
            fixed.timestep()
        } else {
            Duration::ZERO
        });
        if tick <= WARMUP {
            return Ok(false);
        }
        if run.samples.len() < SAMPLES as usize {
            let id = tick - WARMUP - 1;
            if id != run.samples.len() as u64 {
                return Err("Missing motion sample".into());
            }
            let solver = if let Some(rig) = owned {
                let stats = rig
                    .measure(&scene.globals, &scene.props)
                    .ok_or("Missing solved joint")?;
                Some(stats)
            } else {
                None
            };
            let wind = if owned.is_some() {
                Vec3::ZERO
            } else {
                response.wind()
            };
            if !wind.is_finite() {
                return Err("Nonfinite stock wind".into());
            }
            let mut joints_m = Vec::new();
            for chain in &inventory.joints {
                let mut positions = Vec::new();
                for &entity in chain {
                    let pose = scene
                        .globals
                        .get(entity)
                        .map_err(|_| "Missing joint transform")?;
                    if !pose.affine().is_finite() {
                        return Err("Nonfinite stock pose".into());
                    }
                    positions.push(pose.translation().to_array());
                }
                joints_m.push(positions);
            }
            let length_error = solver.as_ref().map(|stats| stats.max_length_error_mm);
            run.samples.push(Sample {
                tick,
                sample_id: id,
                time_s: id as f64 / f64::from(elnath_core::TICKS_PER_SECOND),
                replay_digest: journal.sim().digest()?,
                wind_mps: wind.to_array(),
                solver,
                joints_m,
            });
            if let Some(mm) = length_error.filter(|&mm| mm > 0.5) {
                return Err(format!("Spring length tolerance exceeded: {mm} mm").into());
            }
            if let Some(rig) = rig {
                let mut pose = rig
                    .joints()
                    .into_iter()
                    .map(|(name, e)| Some((name, turntable.locals.get(e).ok()?.rotation)))
                    .collect::<Option<Vec<_>>>()
                    .ok_or("Missing humanoid joint")?;
                let actor = turntable.actor().ok_or("Missing player transform")?;
                let parent = turntable.hip_parent(rig).ok_or("Missing hip rest pose")?;
                let heading =
                    continuity::split_heading(actor.rotation, rig.heading(), parent, &mut pose);
                let finite = pose.iter().all(|(_, q)| q.is_finite());
                // The report still shows the raw pose of a rejected frame.
                run.poses.push(pose);
                run.headings.push(vec![heading?]);
                if !finite {
                    return Err("Nonfinite humanoid pose".into());
                }
            }
            if SHOTS.contains(&id) {
                shoot(
                    &mut commands,
                    format!("motion-{id}.png"),
                    move |run, hash| {
                        run.shots.insert(id, hash);
                    },
                );
            }
        }
        if tick < WARMUP + SAMPLES || run.shots.len() != SHOTS.len() {
            return Ok(false);
        }
        if let Some(m) = &scene.regional
            && !m.check()?
        {
            return Ok(false);
        }
        if tick != WARMUP + SAMPLES {
            return Err("Tick overflow".into());
        }
        let Some(model) = &run.model else {
            run.model = Some(
                turntable
                    .model(&scene, rig)
                    .ok_or("Unreadable avatar meshes")?,
            );
            // Residents and scenery would otherwise hide the avatar. The three
            // timed shots are already saved.
            commands.run_system_cached(crate::holdout::backdrop);
            return Ok(false);
        };
        let index = run.sweep.captured();
        if index < angles::COUNT {
            // Wait for `orbit` to move the camera, then for the readback.
            if run.staged == Some(index) && run.sweep.0.len() == index {
                let yaw = angles::yaw(index);
                let view = turntable
                    .view(model, yaw)
                    .ok_or("Missing turntable camera")?;
                run.sweep.0.push(view);
                shoot(&mut commands, angles::png(yaw), move |run, hash| {
                    run.sweep.attach(index, hash);
                });
            }
            return Ok(false);
        }
        if sha256(&run.path)? != run.avatar_sha256 {
            return Err("Changed avatar".into());
        }
        Ok(true)
    })();
    if matches!(result, Ok(false)) {
        return;
    }
    let (rig, bundled) = scene
        .player
        .single()
        .map_or((None, false), |(_, _, _, rig, bundled)| (rig, bundled));
    let joints = run.continuity(rig);
    // Fit the limits to local rigs before letting them fail a contact capture.
    let failure = result
        .err()
        .map(|err| err.to_string())
        .or_else(|| bundled.then(|| regression(&run.sweep, &joints)).flatten());
    if let Some(reason) = &failure {
        error!("Motion QA failed: {reason}");
    }
    if let Err(err) = run.report(&scene, &joints, bundled, failure.as_deref()) {
        error!("Motion report failed: {err}");
        exit.write(AppExit::error());
    } else if failure.is_some() {
        exit.write(AppExit::error());
    } else {
        exit.write(AppExit::Success);
    }
}
