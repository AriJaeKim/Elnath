//! Hidden Vulkan baseline. Only input keys reach the solo journal.
use crate::{
    Chase, RegionJournal,
    avatar::{PlayerRig, Waiting},
    secondary::{
        Mode, Response,
        bind::Inventory,
        spring::{Managed, Owned, Stats},
    },
    smoke::{Capture, write_png},
};
use bevy::{
    prelude::*,
    render::{
        renderer::RenderAdapterInfo,
        view::screenshot::{Screenshot, ScreenshotCaptured},
    },
    time::TimeUpdateStrategy,
};
use bevy_vrm1::prelude::{Initialized, SpringRoot};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::{Path, PathBuf},
    time::Duration,
};

const WARMUP: u64 = 120;
const SAMPLES: u64 = 1200;
const SHOTS: [u64; 3] = [0, 329, 492];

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
}

type Error = Box<dyn std::error::Error>;

fn sha256(path: &Path) -> std::io::Result<String> {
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
            return Err("Keep motion QA outside Git".into());
        }
        if !dir.exists() {
            fs::create_dir(&dir)?;
        }
        if fs::read_dir(&dir)?.next().is_some() {
            return Err("Motion QA requires a fresh directory".into());
        }
        Ok(Self {
            mode,
            path: path.to_owned(),
            avatar_sha256,
            expected,
            dir,
            samples: Vec::with_capacity(SAMPLES as usize),
            shots: default(),
        })
    }

    fn report(
        &self,
        inventory: &Inventory,
        adapter: &RenderAdapterInfo,
        journal: &RegionJournal,
        failure: Option<&str>,
    ) -> Result<(), Error> {
        let metadata = serde_json::json!({
            "schema_version":1, "build_sha":option_env!("ELNATH_BUILD_SHA"),
            "build_dirty":option_env!("ELNATH_BUILD_DIRTY")==Some("true"),
            "expected_inventory":self.expected,
            "avatar_sha256":self.avatar_sha256, "secondary":self.mode, "seed":crate::REGION.seed,
            "backend":format!("{:?}",adapter.backend),"adapter":adapter.name,"driver":adapter.driver,"driver_info":adapter.driver_info,
            "clock":"manual", "render_hz":elnath_core::TICKS_PER_SECOND, "warmup_ticks":WARMUP,
            "skipped_ticks":failure.is_none().then(|| journal.sim().tick().saturating_sub(WARMUP + self.samples.len() as u64)),
            "inventory": inventory, "failure":failure, "png_sha256":self.shots,
            "atlas_digest":journal.as_ref().digest()?, "tick":journal.sim().tick(),
            "uncovered":["regional deformation","surface contacts","cloth","30/120 Hz","visual-only maneuvers"]
        });
        let report = Report {
            metadata,
            samples: &self.samples,
        };
        let file = fs::File::create_new(self.dir.join("motion_report.json"))?;
        let mut writer = std::io::BufWriter::new(file);
        serde_json::to_writer(&mut writer, &report)?;
        std::io::Write::flush(&mut writer)?;
        Ok(())
    }
}

pub(crate) fn register(app: &mut App) {
    app.add_systems(
        PreUpdate,
        drive
            .after(bevy::input::InputSystems)
            .before(crate::live::sample),
    )
    .add_systems(Last, record);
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
    let key = match id {
        120..150 | 312..324 => KeyCode::KeyW,
        150..180 | 324..336 => KeyCode::KeyS,
        300..312 => KeyCode::KeyD,
        336..348 => KeyCode::KeyA,
        480 => KeyCode::Space,
        _ => return,
    };
    keys.press(key);
}

type PlayerSprings<'w, 's> = Query<
    'w,
    's,
    (
        &'static Inventory,
        &'static Response,
        Option<&'static Owned>,
    ),
    (With<PlayerRig>, With<Initialized>),
>;

#[derive(bevy::ecs::system::SystemParam)]
struct Scene<'w, 's> {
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

fn record(
    mut commands: Commands,
    scene: Scene,
    mut run: ResMut<Run>,
    mut clock: ResMut<TimeUpdateStrategy>,
    fixed: Res<Time<Fixed>>,
    mut exit: MessageWriter<AppExit>,
) {
    let result = (|| -> Result<bool, Error> {
        scene.capture.check()?;
        let adapter = &*scene.adapter;
        if format!("{:?}", adapter.backend) != "Vulkan" {
            return Err("Expected Vulkan".into());
        }
        let journal = &*scene.journal;
        let tick = journal.sim().tick();
        if tick == 0 && !scene.waiting.is_empty() {
            return Ok(false);
        }
        let (inventory, response, owned) = scene
            .player
            .single()
            .map_err(|_| "Missing initialized player")?;
        let failure = if !inventory.valid() || inventory.chains == 0 {
            Some("invalid or absent spring binding")
        } else if run
            .expected
            .is_some_and(|expected| inventory.counts() != expected)
        {
            Some("spring inventory mismatch")
        } else if (run.mode == Mode::Xpbd) != owned.is_some()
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
            run.report(inventory, adapter, journal, Some(reason))?;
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
                if stats.max_length_error_mm > 0.5 {
                    error!("Tail length error {} mm", stats.max_length_error_mm);
                    return Err("Spring length tolerance exceeded".into());
                }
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
            run.samples.push(Sample {
                tick,
                sample_id: id,
                time_s: id as f64 / f64::from(elnath_core::TICKS_PER_SECOND),
                replay_digest: journal.sim().digest()?,
                wind_mps: wind.to_array(),
                solver,
                joints_m,
            });
            if SHOTS.contains(&id) {
                commands.spawn(Screenshot::primary_window()).observe(
                    move |event: On<ScreenshotCaptured>,
                          mut run: ResMut<Run>,
                          mut exit: MessageWriter<AppExit>| {
                        let path = run.dir.join(format!("motion-{id}.png"));
                        match write_png(event.image.clone(), &path).and_then(|_| Ok(sha256(&path)?))
                        {
                            Ok(hash) => {
                                run.shots.insert(id, hash);
                            }
                            Err(err) => {
                                error!("Motion readback failed: {err}");
                                exit.write(AppExit::error());
                            }
                        }
                    },
                );
            }
        }
        if tick < WARMUP + SAMPLES || run.shots.len() != SHOTS.len() {
            return Ok(false);
        }
        if tick != WARMUP + SAMPLES || sha256(&run.path)? != run.avatar_sha256 {
            return Err("Tick overflow or changed avatar".into());
        }
        run.report(inventory, adapter, journal, None)?;
        Ok(true)
    })();
    match result {
        Ok(false) => return,
        Ok(true) => exit.write(AppExit::Success),
        Err(err) => {
            error!("Motion QA failed: {err}");
            exit.write(AppExit::error())
        }
    };
}
