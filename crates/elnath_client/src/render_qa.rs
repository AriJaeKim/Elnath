//! Hidden 1080p Vulkan check of the shared lighting. It times the scene, looks
//! for prepass holes and walks the player's avatar from sun into building shade.
//! Nothing here enters the region journal.
pub(crate) mod clay;
pub(crate) mod parity;

use crate::{
    Chase, Player, RegionJournal, Resident, Valley,
    avatar::{PlayerRig, Waiting},
    customizer::Studio,
    detail::Effects,
    look::{self, Look, Sight, Site, Still},
    qa::{self, Suite},
    scenery::Paving,
    secondary::soft_tissue::{Cost, CostReport, Held, SoftTissue, upload_bytes},
    silk::{self, Silk},
    smoke::{Capture, RUN_LIMIT},
};
use bevy::{
    anti_alias::smaa::{Smaa, SmaaPreset},
    camera::visibility::{RenderLayers, VisibleEntities},
    core_pipeline::{
        prepass::{DepthPrepass, NormalPrepass},
        schedule::camera_driver,
    },
    diagnostic::DiagnosticsStore,
    prelude::*,
    render::{
        ExtractSchedule, Render, RenderApp, RenderSystems,
        batching::gpu_preprocessing::GpuPreprocessingSupport,
        diagnostic::{DiagnosticsRecorder, RecordDiagnostics, RenderDiagnosticsPlugin},
        mesh::RenderMesh,
        occlusion_culling::OcclusionCulling,
        render_asset::{AssetExtractionSystems, ExtractedAssets},
        render_resource::{CommandEncoder, CommandEncoderDescriptor},
        renderer::{
            PendingCommandBuffers, RenderAdapterInfo, RenderDevice, RenderGraph, RenderGraphSystems,
        },
        view::screenshot::{Screenshot, ScreenshotCaptured},
    },
    time::TimeUpdateStrategy,
};
use bevy_vrm1::prelude::{ExpressionOverrides, VrmSystemSets};
use elnath_core::Proportions;
use elnath_sim::{TimeOfDay, Weather};
use image::RgbImage;
use parity::Geometry;
use serde_json::{Value, json};
use std::{
    any::TypeId,
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

pub(crate) const SIZE: (u32, u32) = (1920, 1080);
const REPORT: &str = "render_report.json";

const TARGET_P95_MS: f64 = 16.6;
const OPTIMIZED: bool = !cfg!(debug_assertions);
const MIN_SHADE_DROP_PCT: f64 = 35.;
/// Largest share of the shade range that may change across 5% of the face.
const MAX_FACE_STEP: f64 = 0.5;
/// Avatar pixels per one that may change without being lost. Where two surfaces
/// of a rig share a plane, their depths tie and the last one drawn wins. The
/// prepass changes the draw order, so it swaps a few of those pixels.
const PIXELS_PER_TIE: usize = 1000;

const WARM_FRAMES: u32 = 60;
const TIMED_FRAMES: usize = 300;
/// Idle ticks after a move, so hair and cloth catch up.
const SETTLE_FRAMES: u32 = 10;
const START_SETTLE_FRAMES: u32 = 60;
/// Frames from a change to the readback that shows it.
const EXTRACT_FRAMES: u32 = 4;
/// Held frames after a new body, blink or view, before the first of its stills.
const POSE_FRAMES: u32 = 12;
/// How often one pose may be shot again because its two control stills differ.
const MAX_RESHOOTS: usize = 2;

const AVATAR: usize = 1;
const FACE: usize = 2;
const BLOCKER: usize = 3;

/// Directions the follow camera looks in for the whole-scene stills.
const HEADINGS: usize = 4;
/// The prepass changes the draw order, which rounds blended colors differently.
const ROUNDING: u8 = 2;
/// Pixels per whole-scene still that the prepass may change by more than that,
/// for the few tied depths on the avatars.
const MAX_SCENE_PX: usize = 20;

/// Pipeline statistics worth reporting, by the end of their names.
const DRAWN: [&str; 3] = [
    "/vertex_shader_invocations",
    "/clipper_primitives_out",
    "/fragment_shader_invocations",
];

const STOPS: usize = 41;
const STRIDE_M: f32 = 0.1;
const WALL_GAP_M: f32 = 0.8;

const BODIES: [(&str, Proportions); 3] = [
    ("neutral", body(1., 0.)),
    ("low", body(0.85, 0.)),
    ("high", body(1.15, 1.)),
];
const BLINKS: [f32; 3] = [0., 0.5, 1.];

const fn body(height: f32, w: f32) -> Proportions {
    Proportions {
        height,
        shoulders: w,
        hips: w,
        waist: w,
        chest: w,
        limbs: w,
        softness: w,
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum View {
    Face,
    Body,
    /// The face again, 7 m away through a longer lens. The first cascade ends
    /// inside the head.
    Seam,
}

impl View {
    /// Focus height, eye offset and vertical field of view in degrees.
    fn lens(self) -> (f32, Vec3, f32) {
        match self {
            Self::Face => (1.45, Vec3::new(0., 0.03, 0.68), 40.),
            Self::Body => (0.86, Vec3::new(0.7, 0.2, 2.5), 55.),
            Self::Seam => (1.45, Vec3::new(0., 0.03, crate::scenery::NEAR_SHADOW_M), 4.),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Sunlight {
    /// Only the avatar casts.
    Open,
    /// The scenery casts too.
    Cast,
    /// So does a panel between the avatar and the sun.
    Blocked,
}

impl Sunlight {
    /// The shadow maps stay on, so each state differs only in what casts.
    fn casters(self) -> RenderLayers {
        RenderLayers::from_layers(match self {
            Self::Open => &[AVATAR, FACE],
            Self::Cast => &[0, AVATAR, FACE],
            Self::Blocked => &[0, AVATAR, FACE, BLOCKER],
        })
    }
}

/// What the camera draws ahead of the color pass.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Passes {
    None,
    Prepass,
    /// The prepass, with Bevy's occlusion culling on top of it.
    Culled,
}

/// One part of the check, picked with `--render-qa-part`. Every part runs when
/// none is named.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum Part {
    Timing,
    Fit,
    Look,
    Shade,
}

impl Part {
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "timing" => Some(Self::Timing),
            "fit" => Some(Self::Fit),
            "look" => Some(Self::Look),
            "shade" => Some(Self::Shade),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Step {
    Time {
        light: usize,
        cost: usize,
    },
    Scene {
        heading: usize,
        passes: Passes,
    },
    Look(Look),
    Isolate,
    Hole {
        body: usize,
        blink: f32,
        view: View,
        prepass: bool,
    },
    /// The avatar with its soft tissue at the limits, moved on the GPU or the CPU.
    Soft {
        view: View,
        path: Held,
        prepass: bool,
    },
    Shade {
        stop: usize,
        view: View,
        sun: Sunlight,
    },
    /// Each view in Beauty, then each again in Clay. The avatar keeps the clay,
    /// so these come last.
    Parity {
        view: View,
        clay: bool,
    },
}

pub(crate) const LIGHTS: [(TimeOfDay, Weather, Vec3); 3] = [
    (TimeOfDay::Midday, Weather::Clear, Vec3::new(1., 8., 4.)),
    (TimeOfDay::Night, Weather::Rain, Vec3::new(-3., 6., 5.)),
    (TimeOfDay::Dusk, Weather::Rain, Vec3::new(-6., 3., 4.)),
];

/// What each timed run draws, what it draws ahead of the color pass, and its
/// SMAA. Up to `full` each adds to the one before, so their differences are the
/// price of a step. `low` and `full` are the two levels of F9 as played, and
/// `smaa` keeps the step between their presets out of the others. Play leaves
/// occlusion culling off. `culled` and `live` add it to `prepass` and `full`, to
/// show when it would pay.
const COSTS: [(&str, Effects, Passes, SmaaPreset); 7] = [
    ("low", Effects::NONE, Passes::None, SmaaPreset::High),
    ("smaa", Effects::NONE, Passes::None, STILL_SMAA),
    ("prepass", Effects::NONE, Passes::Prepass, STILL_SMAA),
    ("shading", NO_GLOW, Passes::Prepass, STILL_SMAA),
    ("full", Effects::FULL, Passes::Prepass, STILL_SMAA),
    ("culled", Effects::NONE, Passes::Culled, STILL_SMAA),
    ("live", Effects::FULL, Passes::Culled, STILL_SMAA),
];
/// Full detail without the glow around lamps.
const NO_GLOW: Effects = Effects {
    glow: false,
    ..Effects::FULL
};
/// SMAA for every still and all timing but `low`, whatever `--detail` says.
const STILL_SMAA: SmaaPreset = SmaaPreset::Ultra;
/// Added to the p95 frame time.
const MAX_SHADING_MS: f64 = 3.;
const MAX_GLOW_MS: f64 = 2.;

/// Sets the camera's SMAA for a step. This runs on every frame, because
/// `smooth_edges` applies `Detail` when the camera appears.
fn smooth(smaa: &mut Mut<Smaa>, step: Step) {
    let preset = match step {
        Step::Time { cost, .. } => COSTS[cost].3,
        _ => STILL_SMAA,
    };
    if smaa.preset != preset {
        smaa.preset = preset;
    }
}

fn smaa_name(preset: SmaaPreset) -> &'static str {
    match preset {
        SmaaPreset::Low => "low",
        SmaaPreset::Medium => "medium",
        SmaaPreset::High => "high",
        SmaaPreset::Ultra => "ultra",
    }
}

/// Whether any step draws with occlusion culling. The rest run on any device.
fn needs_culling(steps: &[Step]) -> bool {
    steps.iter().any(|step| match *step {
        Step::Time { cost, .. } => COSTS[cost].2 == Passes::Culled,
        Step::Scene { passes, .. } => passes == Passes::Culled,
        _ => false,
    })
}

fn plan(part: Option<Part>) -> Vec<Step> {
    let mut steps = all_steps();
    steps.retain(|step| match step {
        Step::Isolate => part.is_none_or(|p| p == Part::Fit || p == Part::Shade),
        Step::Time { .. } => part.is_none_or(|p| p == Part::Timing),
        Step::Scene { .. } | Step::Hole { .. } | Step::Soft { .. } | Step::Parity { .. } => {
            part.is_none_or(|p| p == Part::Fit)
        }
        Step::Look(_) => part.is_none_or(|p| p == Part::Look),
        Step::Shade { .. } => part.is_none_or(|p| p == Part::Shade),
    });
    steps
}

fn all_steps() -> Vec<Step> {
    let mut steps = Vec::new();
    for light in 0..LIGHTS.len() {
        steps.extend((0..COSTS.len()).map(|cost| Step::Time { light, cost }));
    }
    // Off, on, then off again. The last frame proves that nothing else moved.
    for heading in 0..HEADINGS {
        for with in [Passes::Prepass, Passes::Culled] {
            let passes = [Passes::None, with, Passes::None];
            steps.extend(passes.map(|passes| Step::Scene { heading, passes }));
        }
    }
    steps.extend(look::plan(HEADINGS).into_iter().map(Step::Look));
    steps.push(Step::Isolate);
    let passes = [false, true, false];
    for body in 0..BODIES.len() {
        for blink in BLINKS {
            for view in [View::Face, View::Body] {
                steps.extend(passes.map(|prepass| Step::Hole {
                    body,
                    blink,
                    view,
                    prepass,
                }));
            }
        }
    }
    for view in [View::Face, View::Body] {
        for (path, prepass) in [(Held::Gpu, true), (Held::Cpu, false)] {
            let still = (Held::Gpu, false);
            steps.extend(
                [still, (path, prepass), still].map(|(path, prepass)| Step::Soft {
                    view,
                    path,
                    prepass,
                }),
            );
        }
    }
    for stop in 0..STOPS {
        let mut shoot = |view, suns: &[Sunlight]| {
            steps.extend(suns.iter().map(|&sun| Step::Shade { stop, view, sun }));
        };
        if stop == 0 || stop == STOPS - 1 {
            shoot(View::Body, &[Sunlight::Open, Sunlight::Cast]);
        }
        for view in [View::Face, View::Seam] {
            shoot(view, &[Sunlight::Open, Sunlight::Cast, Sunlight::Blocked]);
        }
    }
    for clay in [false, true] {
        steps.extend([View::Face, View::Body].map(|view| Step::Parity { view, clay }));
    }
    steps
}

type Error = Box<dyn std::error::Error>;

#[derive(Resource)]
pub(crate) struct Run {
    avatar_sha256: String,
    part: Option<Part>,
    dir: PathBuf,
    steps: Vec<Step>,
    index: usize,
    /// When the current step began. Each has its own time limit, because debug
    /// builds need several minutes for all the timing cases.
    began: Instant,
    frame: u32,
    waiting: bool,
    image: Option<Result<RgbImage, String>>,
    held: Vec<RgbImage>,
    reshoots: usize,
    blink: Option<f32>,
    walk: Vec<Vec3>,
    seen: Option<Instant>,
    samples: BTreeMap<String, Vec<f64>>,
    p95: Vec<f64>,
    /// Pipeline statistics per pass, and the meshes the camera sees.
    drawn: BTreeMap<String, Vec<f64>>,
    cpu: BTreeMap<&'static str, Vec<f64>>,
    drove: Option<Instant>,
    timing: Vec<Value>,
    site: Option<Site>,
    sight: Option<Sight>,
    stills: Vec<Still>,
    look: Value,
    scenes: Vec<Value>,
    holes: Vec<Value>,
    soft: Vec<Value>,
    /// The avatar carries soft tissue.
    bound: bool,
    poses: Vec<RgbImage>,
    shade: Vec<Value>,
    bodies: Vec<f64>,
    /// The posed geometry of the parity shot being taken.
    sampled: Option<Geometry>,
    /// The Beauty geometry of each view that still waits for its Clay.
    beauty: Vec<(View, Option<Geometry>)>,
    /// One record per Beauty and Clay pair.
    parity: Vec<Value>,
    failures: Vec<String>,
}

impl Run {
    pub fn new(avatar: &Path, output: &Path, part: Option<Part>) -> Result<Self, Error> {
        Ok(Self {
            avatar_sha256: crate::motion_qa::sha256(avatar)?,
            dir: crate::motion_qa::fresh_dir(output)?,
            part,
            steps: plan(part),
            index: 0,
            began: Instant::now(),
            frame: 0,
            waiting: false,
            image: None,
            held: Vec::new(),
            reshoots: 0,
            blink: None,
            walk: Vec::new(),
            seen: None,
            samples: default(),
            p95: Vec::new(),
            drawn: default(),
            cpu: default(),
            drove: None,
            timing: Vec::new(),
            site: None,
            sight: None,
            stills: Vec::new(),
            look: Value::Null,
            scenes: Vec::new(),
            holes: Vec::new(),
            soft: Vec::new(),
            bound: false,
            poses: Vec::new(),
            shade: Vec::new(),
            bodies: Vec::new(),
            sampled: None,
            beauty: Vec::new(),
            parity: Vec::new(),
            failures: Vec::new(),
        })
    }

    fn next(&mut self) {
        self.index += 1;
        self.began = Instant::now();
        self.frame = 0;
    }

    fn save(&self, frame: &RgbImage, name: &str) -> Result<(), Error> {
        Ok(frame.save(self.dir.join(name))?)
    }

    /// Goes back to the first of three stills if something moved between the two
    /// without the prepass.
    fn reshoot(&mut self, control: &Change) -> bool {
        let again = control.differing != 0 && self.reshoots < MAX_RESHOOTS;
        if again {
            self.reshoots += 1;
            self.index -= 3;
        }
        again
    }

    /// Moves on before the analysis, because a retry steps back three from there.
    fn record(&mut self, step: Step, frame: RgbImage) -> Result<(), Error> {
        self.next();
        self.analyze(step, frame)
    }

    /// The step between the two controls, once the last of three stills is
    /// recorded. `record` has already moved on by then.
    fn middle(&self) -> Step {
        self.steps[self.index - 2]
    }

    /// Holds a Beauty and Clay capture of one frozen pose to zero-pixel
    /// geometry parity.
    fn parity(
        &mut self,
        name: &str,
        beauty: Option<&Geometry>,
        clay: Option<&Geometry>,
        clay_color: &RgbImage,
    ) {
        let verdict = parity::judge(name, beauty, clay, clay_color);
        self.parity.push(verdict.report);
        self.failures.extend(verdict.failure);
    }

    /// The finished step's frame, after any frames held for the same comparison.
    fn analyze(&mut self, step: Step, frame: RgbImage) -> Result<(), Error> {
        if frame.dimensions() != SIZE {
            return Err(format!("Expected 1080p, read {:?}", frame.dimensions()).into());
        }
        self.held.push(frame);
        match step {
            Step::Time { .. } | Step::Isolate => {}
            Step::Look(look) => {
                let still = Still {
                    look,
                    sight: self.sight.unwrap(),
                    frame: self.held.pop().unwrap(),
                };
                self.save(&still.frame, &still.file())?;
                self.stills.push(still);
                // `record` has already moved on, so this is the step after the still.
                if !matches!(self.steps.get(self.index), Some(Step::Look(_))) {
                    let stills = std::mem::take(&mut self.stills);
                    let (report, failures) = look::judge(&stills, self.site.as_ref().unwrap());
                    self.look = report;
                    self.failures.extend(failures);
                }
            }
            Step::Scene { heading, .. } if self.held.len() == 3 => {
                let Step::Scene { passes, .. } = self.middle() else {
                    unreachable!("a scene comparison is three stills");
                };
                let held = std::mem::take(&mut self.held);
                let control = compare(&held[0], &held[2]);
                if self.reshoot(&control) {
                    return Ok(());
                }
                let reshoots = std::mem::take(&mut self.reshoots);
                let change = compare(&held[0], &held[1]);
                self.save(&held[0], &format!("scene-{heading}.png"))?;
                let name = format!("{passes:?}").to_lowercase();
                if let Some(failure) = scene_failure(&control, &change) {
                    self.failures
                        .push(format!("scene {heading} {name}: {failure}"));
                    self.save(&held[1], &format!("scene-{heading}-{name}.png"))?;
                }
                self.scenes.push(json!({
                    "heading": heading, "passes": name, "visible_px": change.visible,
                    "differing_px": change.differing, "max_channel_delta": change.max_delta,
                    "control_differing_px": control.differing, "control_visible_px": control.visible,
                    "reshoots": reshoots,
                }));
            }
            Step::Hole {
                body, blink, view, ..
            } if self.held.len() == 3 => {
                let held = std::mem::take(&mut self.held);
                let control = compare(&held[0], &held[2]);
                if self.reshoot(&control) {
                    return Ok(());
                }
                let reshoots = std::mem::take(&mut self.reshoots);
                let change = compare(&held[0], &held[1]);
                let name = format!("{}-blink{blink}-{view:?}", BODIES[body].0).to_lowercase();
                if control.differing != 0 {
                    self.failures.push(format!("{name}: unstable control"));
                }
                if change.holes != 0 || change.differing * PIXELS_PER_TIE > control.foreground {
                    self.failures.push(format!(
                        "{name}: {} holes and {} changed pixels with the prepass",
                        change.holes, change.differing
                    ));
                }
                if change.differing != 0 {
                    self.save(&held[1], &format!("hole-{name}.png"))?;
                }
                if control.foreground < 10_000 {
                    self.failures.push(format!("{name}: no avatar in view"));
                }
                self.holes.push(json!({
                    "body": BODIES[body].0, "blink": blink, "view": format!("{view:?}"),
                    "avatar_px": control.foreground, "holes_px": change.holes,
                    "differing_px": change.differing, "control_differing_px": control.differing,
                    "reshoots": reshoots,
                }));
                self.save(&held[0], &format!("fit-{name}.png"))?;
                self.poses.push(held.into_iter().next().unwrap());
            }
            Step::Soft { view, .. } if self.held.len() == 3 => {
                let Step::Soft { path, .. } = self.middle() else {
                    unreachable!("a soft-tissue comparison is three stills");
                };
                let held = std::mem::take(&mut self.held);
                let control = compare(&held[0], &held[2]);
                if self.reshoot(&control) {
                    return Ok(());
                }
                let reshoots = std::mem::take(&mut self.reshoots);
                let change = compare(&held[0], &held[1]);
                // The first poses are the same body at rest.
                let rest = usize::from(view == View::Body);
                let moved = self.poses.get(rest).filter(|_| self.bound);
                let moved = moved.map(|rest| compare(rest, &held[0]).differing);
                let against = if path == Held::Cpu { "cpu" } else { "prepass" };
                let name = format!("soft-{view:?}-{against}").to_lowercase();
                self.save(&held[0], &format!("soft-{view:?}.png").to_lowercase())?;
                if let Some(failure) = soft_failure(&control, &change, moved) {
                    self.failures.push(format!("{name}: {failure}"));
                    self.save(&held[1], &format!("{name}.png"))?;
                }
                self.soft.push(json!({
                    "view": format!("{view:?}"), "against": against,
                    "avatar_px": control.foreground, "holes_px": change.holes,
                    "differing_px": change.differing, "visible_px": change.visible,
                    "max_channel_delta": change.max_delta, "moved_px": moved,
                    "control_differing_px": control.differing, "reshoots": reshoots,
                }));
            }
            Step::Shade {
                stop,
                view: View::Body,
                ..
            } if self.held.len() == 2 => {
                let held = std::mem::take(&mut self.held);
                let mean = |frame| mean_luminance(frame, &held[0]);
                let (open, cast) = (mean(&held[0]), mean(&held[1]));
                self.save(&held[0], &format!("open-body-{stop:02}.png"))?;
                self.save(&held[1], &format!("shade-body-{stop:02}.png"))?;
                self.bodies.extend([open, cast]);
            }
            Step::Shade {
                stop,
                view: view @ (View::Face | View::Seam),
                ..
            } if self.held.len() == 3 => {
                let held = std::mem::take(&mut self.held);
                let Some(shade) = fraction(&held[0], &held[1], &held[2]) else {
                    for (frame, sun) in held.iter().zip(["open", "cast", "blocked"]) {
                        self.save(frame, &format!("unreadable-{sun}.png"))?;
                    }
                    return Err(format!("No measurable {view:?} at stop {stop}").into());
                };
                if shade.step > MAX_FACE_STEP {
                    self.failures.push(format!(
                        "{view:?} stop {stop}: hard shadow line {:.2}",
                        shade.step
                    ));
                }
                // Keep the stops where an edge is on the face, plus both ends.
                if stop == 0 || stop == STOPS - 1 || (0.05..0.95).contains(&shade.mean) {
                    let name = format!("shade-{view:?}-{stop:02}.png").to_lowercase();
                    self.save(&held[1], &name)?;
                }
                self.shade.push(json!({
                    "stop": stop, "view": format!("{view:?}"), "position_m": self.walk[stop].to_array(),
                    "mean_shade": shade.mean, "max_step": shade.step, "face_px": shade.pixels,
                }));
            }
            Step::Parity { view, clay } => {
                let frame = self.held.pop().unwrap();
                let name = format!("{view:?}").to_lowercase();
                let pass = if clay { "clay" } else { "beauty" };
                self.save(&frame, &format!("parity-{name}-{pass}.png"))?;
                let geometry = self.sampled.take();
                if clay {
                    let at = self.beauty.iter().position(|(v, _)| *v == view);
                    let beauty = at.and_then(|i| self.beauty.swap_remove(i).1);
                    self.parity(&name, beauty.as_ref(), geometry.as_ref(), &frame);
                } else {
                    self.beauty.push((view, geometry));
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn time(&mut self, store: &DiagnosticsStore, meshes: usize) -> bool {
        let suffix = "/elapsed_gpu";
        let whole = store
            .iter()
            .find(|d| d.path().as_str() == "render/frame/elapsed_gpu");
        let Some(at) = whole.and_then(|d| d.measurement()).map(|m| m.time) else {
            return false;
        };
        if self.seen.replace(at) == Some(at) || self.frame <= WARM_FRAMES {
            return false;
        }
        for diagnostic in store.iter() {
            // Skip passes that did not run in this frame.
            let Some(m) = diagnostic.measurement().filter(|m| m.time == at) else {
                continue;
            };
            let name = diagnostic.path().as_str().trim_start_matches("render/");
            if let Some(name) = name.strip_suffix(suffix) {
                let samples = self.samples.entry(name.to_owned()).or_default();
                samples.push(m.value);
            } else if DRAWN.iter().any(|kind| name.ends_with(kind)) {
                let drawn = self.drawn.entry(name.to_owned()).or_default();
                drawn.push(m.value);
            }
        }
        let seen = self.drawn.entry("visible_meshes".to_owned()).or_default();
        seen.push(meshes as f64);
        self.samples["frame"].len() >= TIMED_FRAMES
    }

    fn record_time(&mut self, light: usize, cost: usize, soft: &[Cost]) {
        let mut samples = std::mem::take(&mut self.samples);
        let whole = samples.remove("frame").unwrap();
        let (p50, p95) = (percentile(&whole, 50), percentile(&whole, 95));
        let (time, weather, _) = LIGHTS[light];
        let (case, _, passes, smaa) = COSTS[cost];
        // An unoptimized client starves the GPU, which then runs at a fraction
        // of its clock and reports times it would never show in play.
        if OPTIMIZED && p95 > TARGET_P95_MS {
            self.failures
                .push(format!("{time:?} {weather:?} {case}: p95 {p95:.2} ms"));
        }
        self.p95.push(p95);
        let added = |from: usize| {
            self.p95
                .len()
                .checked_sub(1 + cost - from)
                .map(|i| p95 - self.p95[i])
        };
        let (added, limit) = match case {
            "smaa" => (added(0), f64::INFINITY),
            "shading" => (added(1), MAX_SHADING_MS),
            "full" => (added(3), MAX_GLOW_MS),
            _ => (None, f64::INFINITY),
        };
        if OPTIMIZED && let Some(ms) = added.filter(|ms| *ms > limit) {
            self.failures
                .push(format!("{time:?} {weather:?} {case}: adds {ms:.2} ms"));
        }
        let drawn: BTreeMap<_, _> = std::mem::take(&mut self.drawn)
            .into_iter()
            .map(|(name, counts)| (name, percentile(&counts, 50)))
            .collect();
        let pass_ms: BTreeMap<_, _> = samples
            .into_iter()
            .map(|(name, ms)| (name, percentile(&ms, 50)))
            .filter(|(_, ms)| *ms >= 0.01)
            .collect();
        let cpu: BTreeMap<_, _> = std::mem::take(&mut self.cpu)
            .into_iter()
            .map(|(name, ms)| {
                let [p50, p95] = [50, 95].map(|p| percentile(&ms, p));
                (name, json!({ "p50_ms": p50, "p95_ms": p95 }))
            })
            .collect();
        self.timing.push(json!({
            "time": time, "weather": weather, "case": case,
            "passes": format!("{passes:?}").to_lowercase(),
            "smaa": smaa_name(smaa),
            "added_p95_ms": added, "frames": whole.len(),
            "p50_ms": p50, "p95_ms": p95, "max_ms": percentile(&whole, 100),
            "pass_p50_ms": pass_ms, "drawn_p50": drawn,
            "cpu": cpu, "soft_tissue": CostReport::new(soft),
        }));
    }

    /// Checks that need more than one step, then the report.
    fn finish(&mut self, adapter: &RenderAdapterInfo, culls: bool, tick: u64) -> Result<(), Error> {
        if !culls && needs_culling(&self.steps) {
            self.failures
                .push("this device cannot cull on the GPU".into());
        }
        // Without this, a slider or blink that did nothing would pass.
        let mut effects = BTreeMap::new();
        if self.poses.len() == BODIES.len() * BLINKS.len() * 2 {
            for (name, a, b) in [
                ("blink", 0, 4),
                ("half_blink", 0, 2),
                ("low_body", 1, 7),
                ("high_body", 1, 13),
            ] {
                let changed = compare(&self.poses[a], &self.poses[b]).differing;
                if changed < 100 {
                    self.failures
                        .push(format!("{name} changed {changed} pixels"));
                }
                effects.insert(name, changed);
            }
        }
        let drop = match self.bodies[..] {
            [open, sun, _, shade] => {
                let drop = 100. * (1. - shade / sun);
                if sun < 0.9 * open {
                    self.failures.push("the walk does not start in sun".into());
                }
                if drop < MIN_SHADE_DROP_PCT {
                    self.failures.push(format!("body dimmed only {drop:.1}%"));
                }
                Some(json!({
                    "sun_mean": sun, "shade_mean": shade, "drop_pct": drop,
                    "sun_exposure": sun / open,
                }))
            }
            _ => None,
        };
        let report = json!({
            "schema_version": 1, "mode": "render-qa", "size": [SIZE.0, SIZE.1],
            "part": self.part.map(|part| format!("{part:?}")), "optimized": OPTIMIZED,
            "avatar_sha256": self.avatar_sha256,
            "backend": format!("{:?}", adapter.backend), "adapter": adapter.name,
            "driver_info": adapter.driver_info, "gpu_culling": culls, "tick": tick,
            "target_p95_ms": TARGET_P95_MS, "min_shade_drop_pct": MIN_SHADE_DROP_PCT,
            "max_face_step": MAX_FACE_STEP, "avatar_px_per_tie": PIXELS_PER_TIE,
            "max_scene_px": MAX_SCENE_PX,
            "timing": self.timing, "scenes": self.scenes, "holes": self.holes,
            "soft_tissue": self.soft, "pose_effect_px": effects, "body_shade": drop,
            "face_shade": self.shade, "look": self.look, "parity": self.parity,
            "failures": self.failures,
        });
        std::fs::write(self.dir.join(REPORT), serde_json::to_vec_pretty(&report)?)?;
        Ok(())
    }
}

pub(crate) fn percentile(values: &[f64], pct: usize) -> f64 {
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    sorted[(sorted.len() * pct).div_ceil(100).max(1) - 1]
}

struct Change {
    foreground: usize,
    holes: usize,
    differing: usize,
    /// Pixels off by more than [`ROUNDING`] in some channel.
    visible: usize,
    max_delta: u8,
}

fn drawn(pixel: &image::Rgb<u8>) -> bool {
    pixel.0.iter().any(|&c| c > 8)
}

fn compare(before: &RgbImage, after: &RgbImage) -> Change {
    let mut change = Change {
        foreground: 0,
        holes: 0,
        differing: 0,
        visible: 0,
        max_delta: 0,
    };
    for (a, b) in before.pixels().zip(after.pixels()) {
        change.foreground += usize::from(drawn(a));
        change.holes += usize::from(drawn(a) && !drawn(b));
        change.differing += usize::from(a != b);
        let delta = (0..3).map(|c| a.0[c].abs_diff(b.0[c])).max().unwrap();
        change.visible += usize::from(delta > ROUNDING);
        change.max_delta = change.max_delta.max(delta);
    }
    change
}

/// A world surface whose prepass depth disagrees with its color pass loses
/// pixels to whatever is behind it. Nothing in the scene is black there, so look
/// for any visible change.
fn scene_failure(control: &Change, change: &Change) -> Option<String> {
    if control.visible != 0 {
        Some(format!("unstable control, {} pixels", control.visible))
    } else if change.visible > MAX_SCENE_PX {
        Some(format!(
            "{} changed pixels with the prepass",
            change.visible
        ))
    } else {
        None
    }
}

/// The shader and the CPU have to put every vertex in the same place, with no
/// gaps in the prepass, while the body is visibly away from rest.
fn soft_failure(control: &Change, change: &Change, moved: Option<usize>) -> Option<String> {
    if control.differing != 0 {
        Some("unstable control".into())
    } else if change.holes != 0 || change.visible * PIXELS_PER_TIE > control.foreground {
        Some(format!(
            "{} holes and {} changed pixels",
            change.holes, change.visible
        ))
    } else if moved.is_some_and(|px| px < 100) {
        Some(format!("moved only {} pixels", moved.unwrap_or_default()))
    } else {
        None
    }
}

/// Display light, Rec. 709 weights on decoded sRGB.
pub(crate) fn luminance(pixel: &image::Rgb<u8>) -> f64 {
    let [r, g, b] = pixel.0.map(|c| {
        let c = f64::from(c) / 255.;
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    });
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

/// Mean over the pixels the avatar covers in `mask`.
fn mean_luminance(frame: &RgbImage, mask: &RgbImage) -> f64 {
    let (sum, n) = frame
        .pixels()
        .zip(mask.pixels())
        .filter(|(_, m)| drawn(m))
        .fold((0., 0.), |(sum, n), (p, _)| (sum + luminance(p), n + 1.));
    sum / f64::max(n, 1.)
}

struct FaceShade {
    mean: f64,
    step: f64,
    pixels: usize,
}

/// How far each face pixel is from open sun (0) to full shade (1), and the
/// largest change of that across 5% of the face height, along the axes and both
/// diagonals. Skin tone and cel
/// bands cancel out. The 99.9th percentile ignores stray silhouette pixels.
fn fraction(open: &RgbImage, cast: &RgbImage, blocked: &RgbImage) -> Option<FaceShade> {
    const MIN_RANGE: f64 = 0.04;
    let (w, h) = open.dimensions();
    let mut shade = vec![f64::NAN; (w * h) as usize];
    let (mut top, mut bottom) = (h, 0);
    for y in 3..h - 3 {
        for x in 3..w - 3 {
            // Antialiased silhouettes mix in the backdrop.
            if ![(0, 0), (6, 0), (0, 6), (6, 6)]
                .iter()
                .all(|(i, j)| drawn(&open[(x + i - 3, y + j - 3)]))
            {
                continue;
            }
            let [open, cast, blocked] =
                [open, cast, blocked].map(|frame| luminance(&frame[(x, y)]));
            if open - blocked >= MIN_RANGE {
                shade[(y * w + x) as usize] = (open - cast) / (open - blocked);
                top = top.min(y);
                bottom = bottom.max(y);
            }
        }
    }
    let reach = (bottom.checked_sub(top)? / 20).max(1);
    // The same distance along both diagonals, rounded down so that a fade is
    // never measured over more than the axis steps are.
    let slant = (f64::from(reach) * std::f64::consts::FRAC_1_SQRT_2) as i64;
    let reach = i64::from(reach);
    let step = |offsets: &[(i64, i64)]| {
        let mut steps = Vec::new();
        for y in 0..i64::from(h) {
            for x in 0..i64::from(w) {
                let here = shade[(y * i64::from(w) + x) as usize];
                for &(i, j) in offsets {
                    let (i, j) = (x + i, y + j);
                    if (0..i64::from(w)).contains(&i) && j < i64::from(h) {
                        let step = (here - shade[(j * i64::from(w) + i) as usize]).abs();
                        if step.is_finite() {
                            steps.push(step);
                        }
                    }
                }
            }
        }
        steps.sort_by(f64::total_cmp);
        let at = steps.len().checked_sub(1)? * 999 / 1000;
        Some(steps[at])
    };
    // Each diagonal has its own percentile, so that neither thins out the other
    // or the axes. A face too small to hold a diagonal step has the axes alone.
    let mut largest = step(&[(reach, 0), (0, reach)]);
    if slant > 0 {
        for diagonal in [(slant, slant), (-slant, slant)] {
            largest = largest
                .into_iter()
                .chain(step(&[diagonal]))
                .reduce(f64::max);
        }
    }
    let valid: Vec<_> = shade.iter().copied().filter(|s| s.is_finite()).collect();
    largest
        .filter(|_| valid.len() >= 2000)
        .map(|step| FaceShade {
            mean: valid.iter().sum::<f64>() / valid.len() as f64,
            step,
            pixels: valid.len(),
        })
}

/// A straight walk toward the back wall of the nearest house whose far end
/// has open sky. Houses never rotate, and the midday sun stands on their +Z side.
fn walk(valley: &Valley, paving: &Paving, from: Vec3) -> Option<Vec<Vec3>> {
    let sun = LIGHTS[0].2.normalize();
    let open = |xz: Vec2| {
        let feet = valley.point(xz);
        [0.2, 0.9, 1.6].into_iter().all(|rise| {
            valley.houses.iter().all(|house| {
                let base = Vec3::from_array(house.base.metres());
                let size = Vec3::from_array(house.size_mm.map(|mm| mm as f32 / 1000.));
                (1..60).all(|i| {
                    let p = feet + Vec3::Y * rise + sun * (i as f32 * 0.2) - base;
                    p.x.abs() > size.x / 2. + 0.6
                        || p.z.abs() > size.z / 2. + 0.6
                        // Leave room for the roof.
                        || p.y > size.y * 1.5
                })
            })
        })
    };
    let mut houses: Vec<_> = valley.houses.iter().collect();
    let distance = |b: &elnath_core::Building| Vec3::from_array(b.base.metres()).distance(from);
    houses.sort_by(|a, b| distance(a).total_cmp(&distance(b)));
    houses.into_iter().find_map(|house| {
        let base = Vec3::from_array(house.base.metres()).xz();
        let wall = base.y - house.size_mm[2] as f32 / 2000. - WALL_GAP_M;
        let stops: Vec<_> = (0..STOPS)
            .rev()
            .map(|i| Vec2::new(base.x, wall - i as f32 * STRIDE_M))
            .collect();
        (stops.iter().all(|&xz| valley.clear(xz)) && open(stops[0]) && !open(stops[STOPS - 1]))
            .then(|| {
                let stand = |xz: Vec2| {
                    xz.extend(0.)
                        .xzy()
                        .with_y(paving.height(xz, valley.point(xz).y))
                };
                stops.into_iter().map(stand).collect()
            })
    })
}

/// Time the renderer spends on changed assets: extraction, then preparation.
/// The main world reads the last frame's figures in nanoseconds.
#[derive(Resource, Clone)]
struct AssetCost {
    began: Instant,
    ns: Arc<[AtomicU64; 2]>,
    /// Meshes sent to the GPU, and their bytes.
    sent: Arc<[AtomicU64; 2]>,
    /// Whether this device can cull on the GPU at all. Bevy drops to drawing
    /// everything without a word when it cannot.
    culls: Arc<AtomicBool>,
}

impl AssetCost {
    const NAMES: [&str; 2] = ["asset_extract", "asset_prepare"];
    const SENT: [&str; 2] = ["mesh_uploads", "mesh_upload_bytes"];

    fn begin(mut cost: ResMut<Self>) {
        cost.began = Instant::now();
    }

    fn end<const STAGE: usize>(cost: Res<Self>) {
        let ns = cost.began.elapsed().as_nanos() as u64;
        cost.ns[STAGE].store(ns, Ordering::Relaxed);
    }

    /// Counts what the renderer is about to send, whoever changed it.
    fn count(
        cost: Res<Self>,
        meshes: Res<ExtractedAssets<RenderMesh>>,
        support: Res<GpuPreprocessingSupport>,
    ) {
        cost.culls
            .store(support.is_culling_supported(), Ordering::Relaxed);
        let bytes = meshes.extracted.iter().map(|(_, mesh)| upload_bytes(mesh));
        cost.sent[1].store(bytes.sum(), Ordering::Relaxed);
        cost.sent[0].store(meshes.extracted.len() as u64, Ordering::Relaxed);
    }
}

/// The spring bones carry their momentum on every frame, so without this hair
/// coasts while the clock is held.
pub(crate) fn hold_springs(app: &mut App) {
    app.configure_sets(
        PostUpdate,
        VrmSystemSets::SpringBone.run_if(|time: Res<Time>| !time.delta().is_zero()),
    );
}

pub(crate) fn register(app: &mut App) {
    let cost = AssetCost {
        began: Instant::now(),
        ns: default(),
        sent: default(),
        culls: default(),
    };
    app.insert_resource(cost.clone())
        .add_plugins(RenderDiagnosticsPlugin)
        .add_systems(Update, drive.after(crate::follow))
        .add_systems(PostUpdate, blink.before(VrmSystemSets::Expressions));
    hold_springs(app);
    clay::on_shots(app, |mut run: ResMut<Run>, posed: clay::Posed| {
        if matches!(run.steps.get(run.index), Some(Step::Parity { .. })) {
            run.sampled = posed.geometry();
        }
    });
    let render = app.sub_app_mut(RenderApp);
    render
        .insert_resource(cost)
        .add_systems(
            ExtractSchedule,
            (
                AssetCost::begin.before(AssetExtractionSystems),
                AssetCost::end::<0>.after(AssetExtractionSystems),
            ),
        )
        .add_systems(
            Render,
            (
                AssetCost::count
                    .after(RenderSystems::ExtractCommands)
                    .before(AssetCost::begin),
                AssetCost::begin.before(RenderSystems::PrepareAssets),
                AssetCost::end::<1>.after(RenderSystems::PrepareAssets),
            ),
        );
    // One span around every camera, shadow and prepass, so gaps count too.
    render.add_systems(
        RenderGraph,
        (
            open_span
                .before(camera_driver)
                .in_set(RenderGraphSystems::Render),
            close_span
                .after(camera_driver)
                .in_set(RenderGraphSystems::Render),
        ),
    );
}

fn open_span(world: &mut World) {
    mark(world, |recorder, encoder| {
        recorder.begin_time_span(encoder, "frame".into());
    });
}

fn close_span(world: &mut World) {
    mark(world, |recorder, encoder| recorder.end_time_span(encoder));
}

fn mark(world: &mut World, write: impl Fn(&DiagnosticsRecorder, &mut CommandEncoder)) {
    let device = world.resource::<RenderDevice>();
    let mut encoder = device.create_command_encoder(&CommandEncoderDescriptor::default());
    write(world.resource::<DiagnosticsRecorder>(), &mut encoder);
    world
        .resource_mut::<PendingCommandBuffers>()
        .push_encoder(encoder, "render_qa");
}

fn blink(run: Res<Run>, mut faces: Query<&mut ExpressionOverrides>) {
    let Some(value) = run.blink else {
        return;
    };
    for mut face in &mut faces {
        // A custom rig drops this entry while its own blink is idle.
        face.0.insert("blink".to_owned(), value);
    }
}

#[derive(Component)]
struct Blocker;

type Eye<'w, 's> = Single<
    'w,
    's,
    (
        Entity,
        &'static mut Transform,
        &'static mut Projection,
        &'static mut Chase,
        &'static mut Smaa,
    ),
    (Without<Player>, Without<DirectionalLight>),
>;
type Sun<'w, 's> = Single<
    'w,
    's,
    (Entity, &'static mut Transform),
    (With<DirectionalLight>, Without<Player>, Without<Blocker>),
>;
type Unlayered<'w, 's> =
    Query<'w, 's, Option<&'static MeshMaterial3d<Silk>>, (With<Mesh3d>, Without<RenderLayers>)>;
type Panel<'w, 's> = Query<
    'w,
    's,
    &'static mut Transform,
    (
        With<Blocker>,
        Without<Player>,
        Without<Chase>,
        Without<DirectionalLight>,
    ),
>;

#[derive(bevy::ecs::system::SystemParam)]
struct Stage<'w, 's> {
    journal: Res<'w, RegionJournal>,
    valley: Res<'w, Valley>,
    paving: Res<'w, Paving>,
    horizon: Res<'w, crate::horizon::Horizon>,
    lamps: Query<'w, 's, Entity, With<crate::atmosphere::Lantern>>,
    capture: Res<'w, Capture>,
    adapter: Res<'w, RenderAdapterInfo>,
    diagnostics: Res<'w, DiagnosticsStore>,
    fixed: Res<'w, Time<Fixed>>,
    waiting: Query<'w, 's, (), With<Waiting>>,
    residents: Query<'w, 's, Entity, With<Resident>>,
    children: Query<'w, 's, &'static Children>,
    meshes: Unlayered<'w, 's>,
    silk: Res<'w, Assets<Silk>>,
    cost: Res<'w, AssetCost>,
    seen: Query<'w, 's, &'static VisibleEntities, With<Camera3d>>,
}

#[derive(bevy::ecs::system::SystemParam)]
struct Props<'w, 's> {
    player: Single<'w, 's, (Entity, &'static mut Transform), With<Player>>,
    eye: Eye<'w, 's>,
    sun: Sun<'w, 's>,
    panel: Panel<'w, 's>,
    studio: ResMut<'w, Studio>,
    suite: ResMut<'w, Suite>,
    effects: ResMut<'w, Effects>,
    clock: ResMut<'w, TimeUpdateStrategy>,
    soft: Query<'w, 's, &'static mut SoftTissue, With<PlayerRig>>,
}

fn drive(
    mut commands: Commands,
    mut run: ResMut<Run>,
    stage: Stage,
    mut props: Props,
    mut exit: MessageWriter<AppExit>,
) {
    match advance(&mut commands, &mut run, &stage, &mut props) {
        Ok(false) => return,
        Ok(true) => {}
        Err(err) => run.failures.push(err.to_string()),
    }
    if let Err(err) = run.finish(
        &stage.adapter,
        stage.cost.culls.load(Ordering::Relaxed),
        stage.journal.sim().tick(),
    ) {
        run.failures.push(format!("report: {err}"));
    }
    for failure in &run.failures {
        error!("Render QA failed: {failure}");
    }
    exit.write(if run.failures.is_empty() {
        AppExit::Success
    } else {
        AppExit::error()
    });
}

fn advance(
    commands: &mut Commands,
    run: &mut Run,
    stage: &Stage,
    props: &mut Props,
) -> Result<bool, Error> {
    stage.capture.check_within(run.began, RUN_LIMIT)?;
    if format!("{:?}", stage.adapter.backend) != "Vulkan" {
        return Err("Expected Vulkan".into());
    }
    let mut clock = |running: bool| {
        *props.clock = TimeUpdateStrategy::ManualDuration(if running {
            stage.fixed.timestep()
        } else {
            Duration::ZERO
        });
    };
    let step = run.steps.get(run.index).copied();
    let light = match step {
        Some(Step::Time { light, .. }) => light,
        Some(Step::Look(look)) => look.light(),
        _ => 0,
    };
    let (time, weather, toward) = LIGHTS[light];
    props.suite.fixed = Some((time, weather, toward));
    let (light_id, sun_pose) = &mut *props.sun;
    **sun_pose = Transform::from_translation(toward).looking_at(Vec3::ZERO, Vec3::Y);
    if !stage.waiting.is_empty() || !stage.horizon.settled() {
        clock(false);
        return Ok(false);
    }
    if stage.journal.sim().tick() < qa::TICK {
        clock(true);
        return Ok(false);
    }
    let Some(step) = step else {
        return Ok(true);
    };
    let (camera, eye, lens, chase, smaa) = &mut *props.eye;
    smooth(smaa, step);
    let (player, body) = &mut *props.player;
    let isolated = match step {
        Step::Time { .. } | Step::Scene { .. } => false,
        Step::Look(look) => matches!(look, Look::Portrait { .. } | Look::AvatarPan { .. }),
        _ => true,
    };
    let (effects, mut passes) = match step {
        Step::Time { cost, .. } => (COSTS[cost].1, COSTS[cost].2),
        // The lamp glow would count as light on the paving.
        Step::Look(Look::Gleam { .. } | Look::Pan(_)) => (NO_GLOW, Passes::Prepass),
        Step::Look(Look::Base { occlusion }) => (
            Effects {
                occlusion,
                ..Effects::FULL
            },
            Passes::Prepass,
        ),
        Step::Look(_) => (Effects::FULL, Passes::Prepass),
        _ => (Effects::NONE, Passes::None),
    };
    props.effects.set_if_neq(effects);
    if isolated {
        for id in stage.children.iter_descendants(*player) {
            if let Ok(material) = stage.meshes.get(id) {
                let face = material
                    .and_then(|m| stage.silk.get(&m.0))
                    .is_some_and(|m| m.kind == silk::FACE);
                commands.entity(id).insert(if face {
                    RenderLayers::from_layers(&[AVATAR, FACE])
                } else {
                    RenderLayers::layer(AVATAR)
                });
            }
        }
    }
    // The region puts the avatar back every frame. Move it on every frame too,
    // or the jump whips its hair and cloth.
    if let Step::Shade { stop, .. } = step {
        **body = Transform::from_translation(run.walk[stop]);
    }
    if let Some(image) = run.image.take() {
        run.waiting = false;
        run.record(step, image?)?;
        return Ok(false);
    }
    let dark = matches!(step, Step::Look(Look::Gleam { lamps: false, .. }));
    for lamp in &stage.lamps {
        commands.entity(lamp).insert(if dark {
            Visibility::Hidden
        } else {
            Visibility::Inherited
        });
    }
    run.frame += 1;
    let path = match step {
        Step::Soft { path, .. } => Some(path),
        _ => None,
    };
    for mut soft in &mut props.soft {
        soft.held = path;
        run.bound = true;
    }
    let mut settle = 0;
    let mut hold = EXTRACT_FRAMES;
    let mut frame_on = |view: View, layer: usize, scale: f32| {
        let (height, offset, fov) = view.lens();
        let target = body.translation + Vec3::Y * height * scale;
        **eye = Transform::from_translation(target + body.rotation * offset * scale)
            .looking_at(target, Vec3::Y);
        if let Projection::Perspective(lens) = &mut **lens {
            lens.fov = fov.to_radians();
        }
        commands.entity(*camera).insert(RenderLayers::layer(layer));
    };
    match step {
        Step::Time { light, cost } => {
            clock(true);
            draw(commands, *camera, passes);
            let drove = run.drove.replace(Instant::now());
            if run.frame <= WARM_FRAMES {
                for mut soft in &mut props.soft {
                    soft.take_costs();
                }
            } else if let Some(drove) = drove {
                let ms = drove.elapsed().as_secs_f64() * 1e3;
                run.cpu.entry("frame").or_default().push(ms);
                for (name, ns) in AssetCost::NAMES.iter().zip(stage.cost.ns.iter()) {
                    let ms = ns.load(Ordering::Relaxed) as f64 / 1e6;
                    run.cpu.entry(name).or_default().push(ms);
                }
                for (name, sent) in AssetCost::SENT.iter().zip(stage.cost.sent.iter()) {
                    let sent = sent.load(Ordering::Relaxed) as f64;
                    run.drawn.entry((*name).into()).or_default().push(sent);
                }
            }
            let meshes = stage
                .seen
                .iter()
                .map(|seen| seen.len(TypeId::of::<Mesh3d>()))
                .sum();
            if run.time(&stage.diagnostics, meshes) {
                let soft: Vec<_> = props
                    .soft
                    .iter_mut()
                    .flat_map(|mut soft| soft.take_costs())
                    .collect();
                run.record_time(light, cost, &soft);
                run.next();
            }
            return Ok(false);
        }
        Step::Scene {
            heading,
            passes: on,
        } => {
            passes = on;
            if run.held.is_empty() {
                hold = POSE_FRAMES;
            }
            // `follow` places the camera from this on the next frame.
            chase.yaw = heading as f32 * std::f32::consts::TAU / HEADINGS as f32;
        }
        Step::Look(look) => {
            hold = POSE_FRAMES;
            if run.site.is_none() {
                let bundle = elnath_worldgen::generate(stage.journal.region())?;
                let centre = bundle.region.settlement.centre.metres();
                let stops = walk(&stage.valley, &stage.paving, body.translation)
                    .ok_or("No back wall to look at")?;
                let wall = stops[STOPS - 1] + Vec3::Z * WALL_GAP_M;
                let centre = Vec3::from_array(centre);
                run.site = Some(Site::new(&stage.valley, &stage.paving, centre, wall));
            }
            match look {
                Look::Exposure { heading, .. } => {
                    chase.yaw = heading as f32 * std::f32::consts::TAU / HEADINGS as f32;
                }
                Look::AvatarPan { turn, shown } => {
                    run.blink = Some(0.);
                    frame_on(View::Face, 0, 1.);
                    let head = body.translation + Vec3::Y * View::Face.lens().0;
                    eye.rotate_around(head, look::avatar_turn(turn));
                    let layers: &[usize] = if shown { &[0, AVATAR, FACE] } else { &[0] };
                    commands
                        .entity(*camera)
                        .insert(RenderLayers::from_layers(layers));
                    commands.entity(*light_id).insert(Sunlight::Cast.casters());
                }
                Look::Portrait { body, hidden } => {
                    run.blink = Some(0.);
                    let view = if body { View::Body } else { View::Face };
                    frame_on(view, 0, 1.);
                    let layers: &[usize] = [&[0, AVATAR, FACE][..], &[0, FACE], &[0]][hidden];
                    commands
                        .entity(*camera)
                        .insert(RenderLayers::from_layers(layers));
                    commands.entity(*light_id).insert(Sunlight::Cast.casters());
                }
                _ => {}
            }
            if let Some(sight) = run.site.as_ref().and_then(|site| site.sight(look)) {
                **eye = sight.eye;
                if let Projection::Perspective(lens) = &mut **lens {
                    lens.fov = sight.fov;
                }
            }
            if let Projection::Perspective(lens) = &**lens {
                run.sight = Some(Sight {
                    eye: **eye,
                    fov: lens.fov,
                });
            }
        }
        Step::Isolate => {
            clock(false);
            if run.frame == 1 {
                commands.run_system_cached(crate::holdout::backdrop);
                for id in &stage.residents {
                    commands.entity(id).insert(Visibility::Hidden);
                }
                commands.run_system_cached(spawn_blocker);
            } else if run.frame > EXTRACT_FRAMES {
                run.walk = walk(&stage.valley, &stage.paving, body.translation)
                    .ok_or("No walk from sun into building shade")?;
                run.next();
            }
            return Ok(false);
        }
        Step::Hole {
            body: index,
            blink,
            view,
            prepass,
        } => {
            passes = Passes::before(prepass);
            if run.held.is_empty() {
                hold = POSE_FRAMES;
            }
            let shape = BODIES[index].1;
            if props.studio.profile.body != shape {
                props.studio.profile.body = shape;
            }
            run.blink = Some(blink);
            frame_on(view, AVATAR, shape.height);
        }
        Step::Soft { view, prepass, .. } => {
            passes = Passes::before(prepass);
            if run.held.is_empty() {
                hold = POSE_FRAMES;
            }
            let shape = BODIES[0].1;
            if props.studio.profile.body != shape {
                props.studio.profile.body = shape;
            }
            run.blink = Some(0.);
            frame_on(view, AVATAR, shape.height);
        }
        Step::Parity { view, clay } => {
            hold = POSE_FRAMES;
            let shape = BODIES[0].1;
            if props.studio.profile.body != shape {
                props.studio.profile.body = shape;
            }
            run.blink = Some(0.);
            frame_on(view, AVATAR, shape.height);
            if clay {
                commands.run_system_cached(clay::dress);
            }
        }
        Step::Shade { stop, view, sun } => {
            if props.studio.profile.body != BODIES[0].1 {
                props.studio.profile.body = BODIES[0].1;
            }
            run.blink = Some(0.);
            // Only the first frame set of a stop moves the avatar.
            if run.index == 0
                || !matches!(run.steps[run.index - 1], Step::Shade { stop: s, .. } if s == stop)
            {
                settle = if stop == 0 {
                    START_SETTLE_FRAMES
                } else {
                    SETTLE_FRAMES
                };
            }
            let target = body.translation + Vec3::Y * 1.45;
            let (height, offset, fov) = view.lens();
            let target = target.with_y(body.translation.y + height);
            **eye = Transform::from_translation(target + offset).looking_at(target, Vec3::Y);
            if let Projection::Perspective(lens) = &mut **lens {
                lens.fov = fov.to_radians();
            }
            commands
                .entity(*camera)
                .insert(RenderLayers::layer(if view == View::Body {
                    AVATAR
                } else {
                    FACE
                }));
            // The camera sees none of these layers but the avatar's own.
            commands.entity(*light_id).insert(sun.casters());
            for mut pose in &mut props.panel {
                *pose = Transform::from_translation(target + toward.normalize() * 6.)
                    .looking_at(target, Vec3::X);
            }
        }
    }
    draw(commands, *camera, passes);
    clock(run.frame <= settle);
    if run.frame > settle + hold && !run.waiting {
        run.waiting = true;
        commands.spawn(Screenshot::primary_window()).observe(
            |event: On<ScreenshotCaptured>, mut run: ResMut<Run>| {
                let frame = event.image.clone().try_into_dynamic();
                run.image = Some(
                    frame
                        .map(|frame| frame.into_rgb8())
                        .map_err(|err| format!("Unreadable frame: {err}")),
                );
            },
        );
    }
    Ok(false)
}

impl Passes {
    fn before(prepass: bool) -> Self {
        if prepass { Self::Prepass } else { Self::None }
    }
}

/// `Effects` adds the passes it needs. This adds them on their own.
fn draw(commands: &mut Commands, camera: Entity, passes: Passes) {
    let mut camera = commands.entity(camera);
    if passes == Passes::None {
        camera.remove::<(DepthPrepass, NormalPrepass)>();
    } else {
        camera.insert_if_new((DepthPrepass, NormalPrepass));
    }
    if passes == Passes::Culled {
        camera.insert_if_new(OcclusionCulling);
    } else {
        camera.remove::<OcclusionCulling>();
    }
}

fn spawn_blocker(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    commands.spawn((
        Blocker,
        Mesh3d(meshes.add(Cuboid::new(6., 6., 0.1))),
        MeshMaterial3d(materials.add(StandardMaterial::default())),
        RenderLayers::layer(BLOCKER),
        Transform::default(),
    ));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::framing::{BoomSpring, telephoto};

    #[test]
    fn telephoto_preserves_the_head_plane_and_clamps_before_a_wall() {
        let mut valley = Valley::new(&elnath_worldgen::generate(crate::REGION).unwrap().region);
        let mut wall = valley.houses.remove(0);
        valley.houses.clear();
        valley.ground.data_mut().fill(0.);
        let pose = Transform::from_xyz(0., 1.55, 2.453);
        // Deliberately off-axis. Euclidean distance would give the wrong scale.
        let head = Vec3::new(0.04, 1.41, 0.);
        let fov = 17_f32.to_radians();
        let mut spring = BoomSpring::default();
        let mut place =
            |valley: &Valley| telephoto(pose, fov, head, 1. / 3., valley, &mut spring, 1. / 60.);
        let check_fit = |(camera, lens): (Transform, f32)| {
            assert_eq!(camera.rotation, pose.rotation);
            assert_eq!(camera.translation.xy(), pose.translation.xy());
            let span = camera.translation.z * (lens * 0.5).tan();
            assert!((span - 2.453 * (fov * 0.5).tan()).abs() < 1e-6);
        };
        let full = place(&valley);
        check_fit(full);
        assert!((full.1.to_degrees() - 11.380).abs() < 0.0005);
        let pull = full.0.translation.z - pose.translation.z;
        assert!((pull - 1.2265).abs() < 1e-6);
        let deeper = Transform::from_xyz(0., 1.55, 2.460);
        let (eye, _) = telephoto(
            deeper,
            fov,
            head,
            1. / 3.,
            &valley,
            &mut BoomSpring::default(),
            0.,
        );
        assert!((eye.translation.z - deeper.translation.z - 1.230).abs() < 1e-6);

        // Front at 3.5 m, less 0.45 m padding and 0.20 m boom margin.
        wall.base = elnath_sim::PositionMm([0, 0, 4000]);
        wall.size_mm = [2000, 3000, 1000];
        valley.houses.push(wall);
        let partial = place(&valley);
        check_fit(partial);
        assert!((partial.0.translation.z - 2.85).abs() < 1e-5);
        assert!(full.1 < partial.1 && partial.1 < fov);
        valley.houses[0].base = elnath_sim::PositionMm([0, 0, 3500]);
        assert_eq!(place(&valley), (pose, fov));
        valley.houses.clear();
        let recovery = place(&valley);
        check_fit(recovery);
        assert!(partial.1 < recovery.1 && recovery.1 < fov);

        // A ridge between two clear endpoints must stop the dolly too.
        valley.ground = crate::HeightMap::new(3, 18, 0.25);
        valley.ground.data_mut()[12 * 3..13 * 3].fill(2.);
        let slope = telephoto(
            pose,
            fov,
            head,
            1. / 3.,
            &valley,
            &mut BoomSpring::default(),
            0.,
        );
        check_fit(slope);
        assert!((2.75..3.).contains(&slope.0.translation.z));
        assert!(slope.0.translation.y >= valley.point(slope.0.translation.xz()).y + 0.25);
    }

    #[test]
    fn telephoto_rejects_unsafe_inputs_and_allocates_nothing() {
        let valley = Valley::new(&elnath_worldgen::generate(crate::REGION).unwrap().region);
        let pose = Transform::from_xyz(0., 1.5, 2.46);
        let fov = 17_f32.to_radians();
        let mut spring = BoomSpring::default();
        let mut place =
            |strength, head| telephoto(pose, fov, head, strength, &valley, &mut spring, 1. / 60.);
        for strength in [0., -0.1, 0.5, 1., f32::INFINITY, f32::NAN] {
            assert_eq!(place(strength, Vec3::Y), (pose, fov));
        }
        for head in [Vec3::NAN, pose.translation, Vec3::Z * 3., -Vec3::Z * 100.] {
            assert_eq!(place(1. / 3., head), (pose, fov));
        }
        for strength in [0., 1. / 3.] {
            let start = Instant::now();
            let allocations = crate::heap::allocs(|| {
                for _ in 0..4096 {
                    std::hint::black_box(place(std::hint::black_box(strength), Vec3::Y));
                }
            });
            println!(
                "4096 telephoto calls at s={strength}: {:?}",
                start.elapsed()
            );
            assert_eq!(allocations, 0);
        }
    }

    #[test]
    fn studio_telephoto_is_opt_in_and_eases_back_to_the_original_lens() {
        use crate::live::tests::{client, frame, press};
        use KeyCode::*;
        let mut app = client();
        // Keep the subject bit-identical across samples. Interpolating even
        // stationary feet at different fixed-tick fractions can shift one ULP.
        let world = app.world_mut();
        let player = world
            .query_filtered::<Entity, With<Player>>()
            .single(world)
            .unwrap();
        world.entity_mut(player).remove::<crate::live::Motion>();
        let read = |app: &mut App| {
            let world = app.world_mut();
            let (pose, Projection::Perspective(lens)) = world
                .query_filtered::<(&Transform, &Projection), With<Chase>>()
                .single(world)
                .unwrap()
            else {
                panic!("expected perspective lens");
            };
            (*pose, lens.fov)
        };
        let tap = |app: &mut App, key| {
            press(app, key);
            frame(app, 16);
            app.world_mut()
                .resource_mut::<ButtonInput<KeyCode>>()
                .release(key);
        };
        let settle = |app: &mut App| {
            for _ in 0..22 {
                frame(app, 16);
            }
            read(app)
        };
        tap(&mut app, KeyK);
        let full = settle(&mut app);
        tap(&mut app, Digit3);
        let face = settle(&mut app);
        assert_eq!(face.1.to_bits(), 17_f32.to_radians().to_bits());
        tap(&mut app, Digit5);
        let corrected = settle(&mut app);
        assert!((corrected.1.to_degrees() - 11.380).abs() < 0.0005);
        assert_eq!(face.0.rotation, corrected.0.rotation);
        let offset = corrected.0.translation - face.0.translation;
        assert!(offset.normalize().dot(*face.0.back()) > 0.99999);
        tap(&mut app, Digit5);
        let mut previous = corrected.1;
        for _ in 0..15 {
            frame(&mut app, 16);
            let lens = read(&mut app).1;
            assert!(previous < lens && lens < face.1);
            previous = lens;
        }
        assert_eq!(settle(&mut app), face);
        tap(&mut app, Digit5);
        assert_eq!(settle(&mut app), corrected);
        tap(&mut app, Digit1);
        let first = read(&mut app).1;
        assert!(corrected.1 < first && first < face.1);
        assert_eq!(settle(&mut app), full);
        tap(&mut app, Digit3);
        assert_eq!(settle(&mut app), face);
        tap(&mut app, Digit5);
        assert_eq!(settle(&mut app), corrected);
        tap(&mut app, KeyK);
        assert!((corrected.1..face.1).contains(&read(&mut app).1));
        assert_eq!(settle(&mut app).1.to_bits(), 55_f32.to_radians().to_bits());
    }

    #[test]
    fn each_timing_case_sets_and_reports_its_own_smaa() {
        use crate::{
            detail::Detail,
            live::tests::{client, frame},
        };
        let [low, smaa, prepass, shading, full, culled, live] = COSTS;
        assert_eq!(
            COSTS.map(|(case, .., preset)| (case, smaa_name(preset))),
            [
                ("low", "high"),
                ("smaa", "ultra"),
                ("prepass", "ultra"),
                ("shading", "ultra"),
                ("full", "ultra"),
                ("culled", "ultra"),
                ("live", "ultra"),
            ]
        );
        // The ends are what a player gets from F9.
        for (case, detail) in [(low, Detail::Low), (full, Detail::Full)] {
            assert_eq!(case.1, detail.into());
            assert!(case.3 == crate::smaa_preset(detail));
        }
        // Between them, each step changes one thing.
        assert_eq!((low.1, low.2), (smaa.1, smaa.2));
        assert_eq!(smaa.1, prepass.1);
        assert_eq!(prepass.2, shading.2);
        assert_eq!((shading.1, shading.2), (NO_GLOW, full.2));
        assert_eq!(prepass.1, culled.1);
        assert_eq!((full.1, culled.2), (live.1, live.2));

        // The camera holds each preset whatever `--detail` chose.
        for detail in [Detail::Full, Detail::Low] {
            let mut app = client();
            app.insert_resource(detail);
            frame(&mut app, 16);
            let steps = (0..COSTS.len()).map(|cost| (Step::Time { light: 0, cost }, COSTS[cost].3));
            for (step, preset) in steps.chain([(Step::Isolate, STILL_SMAA)]) {
                let world = app.world_mut();
                let mut cameras = world.query_filtered::<&mut Smaa, With<Chase>>();
                smooth(&mut cameras.single_mut(world).unwrap(), step);
                frame(&mut app, 16);
                let world = app.world_mut();
                let held = cameras.single(world).unwrap().preset;
                assert!(held == preset, "{detail:?} {step:?} {}", smaa_name(held));
            }
        }

        // The report names the preset, and its budgets leave the SMAA step out.
        let model = std::env::temp_dir().join(format!("elnath-qa-smaa-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&model);
        std::fs::create_dir(&model).unwrap();
        std::fs::write(model.join("avatar"), b"avatar").unwrap();
        let mut run = Run::new(&model.join("avatar"), &model.join("out"), None).unwrap();
        for (cost, ms) in [1., 1.5, 2., 3., 3.25, 2., 3.].into_iter().enumerate() {
            run.samples.insert("frame".into(), vec![ms; 4]);
            run.record_time(0, cost, &[]);
        }
        std::fs::remove_dir_all(&model).unwrap();
        for (entry, (case, .., preset)) in run.timing.iter().zip(COSTS) {
            assert_eq!(entry["case"], case);
            assert_eq!(entry["smaa"], smaa_name(preset));
        }
        let added: Vec<_> = run
            .timing
            .iter()
            .map(|t| t["added_p95_ms"].as_f64())
            .collect();
        assert_eq!(
            added,
            [None, Some(0.5), None, Some(1.5), Some(0.25), None, None]
        );
    }

    fn frame(paint: impl Fn(u32, u32) -> u8) -> RgbImage {
        RgbImage::from_fn(200, 200, |x, y| image::Rgb([paint(x, y); 3]))
    }

    #[test]
    fn only_plans_that_cull_need_a_device_that_can() {
        for (part, needs) in [
            (None, true),
            (Some(Part::Timing), true),
            (Some(Part::Fit), true),
            (Some(Part::Look), false),
            (Some(Part::Shade), false),
        ] {
            assert_eq!(needs_culling(&plan(part)), needs, "{part:?}");
        }
        for (cost, (name, ..)) in COSTS.iter().enumerate() {
            let timed = needs_culling(&[Step::Time { light: 0, cost }]);
            assert_eq!(timed, ["culled", "live"].contains(name), "{name}");
        }
    }

    #[test]
    fn plan_covers_every_fit_and_ends_each_comparison_with_a_control() {
        let steps = plan(None);
        let holes: Vec<_> = steps
            .iter()
            .filter_map(|step| match *step {
                Step::Hole { prepass, .. } => Some(prepass),
                _ => None,
            })
            .collect();
        assert_eq!(holes.len(), BODIES.len() * BLINKS.len() * 2 * 3);
        assert!(holes.chunks(3).all(|c| c == [false, true, false]));
        let scenes: Vec<_> = steps
            .iter()
            .filter_map(|step| match *step {
                Step::Scene { heading, passes } => Some((heading, passes)),
                _ => None,
            })
            .collect();
        assert_eq!(scenes.len(), HEADINGS * 2 * 3);
        for (i, stills) in scenes.chunks(3).enumerate() {
            let with = [Passes::Prepass, Passes::Culled][i % 2];
            let passes = [Passes::None, with, Passes::None];
            assert_eq!(stills, passes.map(|passes| (i / 2, passes)));
        }
        let soft: Vec<_> = steps
            .iter()
            .filter_map(|step| match *step {
                Step::Soft { path, prepass, .. } => Some((path == Held::Gpu, prepass)),
                _ => None,
            })
            .collect();
        assert_eq!(soft.len(), 2 * 2 * 3);
        for stills in soft.chunks(6) {
            let still = (true, false);
            let expected = [still, (true, true), still, still, (false, false), still];
            assert_eq!(stills, expected);
        }
        let timed = steps.iter().filter(|s| matches!(s, Step::Time { .. }));
        assert_eq!(timed.count(), LIGHTS.len() * COSTS.len());
        let parts = ["timing", "fit", "look", "shade"].map(|name| plan(Part::parse(name)));
        let isolations = parts.iter().flatten().filter(|s| **s == Step::Isolate);
        assert_eq!(isolations.count(), 2);
        let mut joined = parts.concat();
        joined.retain(|s| *s != Step::Isolate);
        assert_eq!(joined.len(), steps.len() - 1);
        assert!(
            steps
                .iter()
                .all(|s| *s == Step::Isolate || joined.contains(s))
        );
        assert_eq!(Part::parse("holes"), None);
        // The backdrop hides the scene, so everything that needs it runs first.
        let isolate = steps.iter().position(|s| *s == Step::Isolate).unwrap();
        assert!(
            steps[..isolate]
                .iter()
                .all(|s| matches!(s, Step::Time { .. } | Step::Scene { .. } | Step::Look(_)))
        );
        for (_, body) in BODIES {
            let mut profile = elnath_core::CharacterProfile::default();
            profile.body = body;
            profile.clamp();
            assert_eq!(profile.body, body, "a body outside the slider range");
        }
    }

    #[test]
    fn comparison_counts_lost_pixels_apart_from_changed_ones() {
        let before = frame(|x, _| if x < 100 { 120 } else { 0 });
        let after = frame(|x, y| match (x, y) {
            (0..10, 0) => 0,
            (0..10, 1) => 121,
            (0..100, _) => 120,
            _ => 0,
        });
        let change = compare(&before, &after);
        assert_eq!(
            (
                change.foreground,
                change.holes,
                change.differing,
                change.visible,
                change.max_delta
            ),
            (20_000, 10, 20, 10, 120)
        );
    }

    #[test]
    fn unstable_first_comparison_restarts_at_the_first_step() {
        let dir = std::env::temp_dir().join(format!("elnath-reshoot-{}", std::process::id()));
        let avatar = Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
        let mut run = Run::new(&avatar, &dir, Some(Part::Fit)).unwrap();
        let still = |level| RgbImage::from_pixel(SIZE.0, SIZE.1, image::Rgb([level; 3]));
        let mut shoot = |levels: [u8; 3]| {
            for level in levels {
                run.record(run.steps[run.index], still(level)).unwrap();
            }
            (run.index, run.reshoots, run.held.len(), run.scenes.len())
        };
        assert_eq!(shoot([120, 120, 90]), (0, 1, 0, 0));
        assert_eq!(shoot([120; 3]), (3, 0, 0, 1));
        assert_eq!(shoot([120; 3]), (6, 0, 0, 2));
        assert_eq!(run.scenes[0]["reshoots"], 1);
        // Named for the middle still, not for the control after it.
        let names = [&run.scenes[0]["passes"], &run.scenes[1]["passes"]];
        assert_eq!(names, ["prepass", "culled"]);
        let is_soft = |step: &Step| matches!(step, Step::Soft { .. });
        run.index = run.steps.iter().position(is_soft).unwrap();
        for _ in 0..6 {
            run.record(run.steps[run.index], still(120)).unwrap();
        }
        let names = [&run.soft[0]["against"], &run.soft[1]["against"]];
        assert_eq!(names, ["prepass", "cpu"]);
        assert!(run.failures.is_empty(), "{:?}", run.failures);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn parity_records_pairs_and_fails_the_run_on_a_mismatch() {
        use super::parity::tests::{clay_color, geometry};
        let dir = std::env::temp_dir().join(format!("elnath-parity-{}", std::process::id()));
        let avatar = Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
        let mut run = Run::new(&avatar, &dir, Some(Part::Fit)).unwrap();
        run.parity("same", Some(&geometry()), Some(&geometry()), &clay_color());
        assert!(run.failures.is_empty(), "{:?}", run.failures);
        let mut shifted = geometry();
        shifted.ids[1] = 2;
        run.parity("shifted", Some(&geometry()), Some(&shifted), &clay_color());
        run.parity(
            "short",
            Some(&geometry()),
            Some(&geometry()),
            &RgbImage::new(1, 1),
        );
        std::fs::remove_dir_all(dir).unwrap();
        let passed: Vec<_> = run.parity.iter().map(|r| r["passed"] == true).collect();
        assert_eq!(passed, [true, false, false]);
        assert_eq!(run.parity[1]["id_mismatches"], 1);
        assert_eq!(run.failures.len(), 2, "{:?}", run.failures);
        assert!(run.failures[0].starts_with("parity shifted"));
        assert!(run.failures[1].starts_with("parity short"));
    }

    /// Takes the planned steps as a run does, with the CPU geometry and no GPU.
    #[test]
    fn parity_steps_pair_each_view_and_report_a_moved_vertex() {
        use clay::tests::{grey, parts, shoot};
        let avatar = Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
        let steps = plan(Some(Part::Fit));
        let first = steps.len() - 4;
        assert!(matches!(steps[first - 1], Step::Soft { .. }));
        assert_eq!(steps[first..], all_steps()[all_steps().len() - 4..]);
        for moved in [false, true] {
            let dir =
                std::env::temp_dir().join(format!("elnath-pair-{}-{moved}", std::process::id()));
            let mut run = Run::new(&avatar, &dir, Some(Part::Fit)).unwrap();
            run.index = first;
            for (i, step) in steps[first..].iter().enumerate() {
                let mut scene = parts();
                if moved && i == 3 {
                    scene[1].vertices[2].position.z += 1e-3;
                }
                // Full-size buffers, because a frame must be 1080p.
                let small = shoot(&scene);
                let at = |x: u32, y: u32| (y / 23 * 64 + (x / 30).min(63)) as usize;
                let pixels = || (0..SIZE.1).flat_map(|y| (0..SIZE.0).map(move |x| (x, y)));
                run.sampled = Some(Geometry {
                    size: SIZE,
                    coverage: pixels().map(|(x, y)| small.coverage[at(x, y)]).collect(),
                    ids: pixels().map(|(x, y)| small.ids[at(x, y)]).collect(),
                    depth_m: pixels().map(|(x, y)| small.depth_m[at(x, y)]).collect(),
                });
                run.record(*step, grey(SIZE)).unwrap();
            }
            let names: Vec<_> = run.parity.iter().map(|r| r["name"].clone()).collect();
            assert_eq!(names, ["face", "body"]);
            assert_eq!(run.parity[0]["passed"], true);
            assert_eq!(run.parity[1]["passed"], !moved);
            assert_eq!(run.failures.len(), usize::from(moved));
            assert!(run.beauty.is_empty());
            assert!(dir.join("parity-body-clay.png").exists());
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    /// No site is set, so judging before the last still would panic here.
    #[test]
    fn looks_are_held_until_the_last_still_is_shot() {
        let dir = std::env::temp_dir().join(format!("elnath-looks-{}", std::process::id()));
        let avatar = Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
        let mut run = Run::new(&avatar, &dir, Some(Part::Look)).unwrap();
        run.sight = Some(Sight {
            eye: Transform::IDENTITY,
            fov: 1.,
        });
        run.index = run.steps.len() - 3;
        for held in 1..=2 {
            let still = RgbImage::new(SIZE.0, SIZE.1);
            run.record(run.steps[run.index], still).unwrap();
            assert_eq!(run.stills.len(), held);
        }
        assert!(matches!(run.steps[run.index..], [Step::Look(_)]));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn scene_gate_fails_on_lost_surfaces_but_not_on_rounding() {
        // A wall in front of a sky that is just as bright, so no pixel is black.
        let wall = frame(|_, _| 120);
        let lost = |n: u32| frame(move |x, y| if y * 200 + x < n { 150 } else { 121 });
        let steady = compare(&wall, &wall);
        let limit = MAX_SCENE_PX as u32;
        let gate = |after: &RgbImage| scene_failure(&steady, &compare(&wall, after));
        assert_eq!(gate(&lost(0)), None);
        assert_eq!(gate(&lost(limit)), None);
        assert!(gate(&lost(limit + 1)).unwrap().contains("21 changed"));
        let moved = compare(&wall, &lost(1));
        assert!(scene_failure(&moved, &steady).unwrap().contains("unstable"));
    }

    #[test]
    fn soft_tissue_gate_fails_on_gaps_misplaced_vertices_and_a_body_at_rest() {
        let body = frame(|x, _| if x < 100 { 120 } else { 0 });
        let steady = compare(&body, &body);
        let gate = |after: &RgbImage, moved| soft_failure(&steady, &compare(&body, after), moved);
        assert_eq!(gate(&body, Some(100)), None);
        assert_eq!(gate(&body, None), None);
        assert!(gate(&body, Some(99)).unwrap().contains("99"));
        // 20 of 20,000 body pixels may tie. A single hole may not appear.
        let off = |n: u32| {
            frame(move |x, y| match x {
                0..100 if y * 100 + x < n => 150,
                0..100 => 120,
                _ => 0,
            })
        };
        assert_eq!(gate(&off(20), None), None);
        assert!(gate(&off(21), None).unwrap().contains("21 changed"));
        let hole = frame(|x, y| if x < 100 && (x, y) != (5, 5) { 120 } else { 0 });
        assert!(gate(&hole, None).unwrap().contains("1 holes"));
        let moving = soft_failure(&compare(&body, &off(1)), &steady, None);
        assert!(moving.unwrap().contains("unstable"));
    }

    #[test]
    fn face_fraction_tells_a_hard_line_from_a_fade_and_ignores_skin_bands() {
        // Two cel bands, each darkened by its own amount in full shade.
        let open = frame(|x, _| if x % 40 < 20 { 220 } else { 160 });
        let blocked = frame(|x, _| if x % 40 < 20 { 150 } else { 90 });
        let mixed = |amount: fn(u32) -> f32| {
            frame(|x, y| {
                let [a, b] = [&open, &blocked].map(|f| luminance(&f[(x, y)]) as f32);
                let light = a + (b - a) * amount(y);
                (Color::linear_rgb(light, light, light).to_srgba().red * 255.).round() as u8
            })
        };
        let hard = fraction(&open, &mixed(|y| f32::from(y > 100)), &blocked).unwrap();
        assert!(hard.step > 0.95, "{}", hard.step);
        let soft = fraction(&open, &mixed(|y| y as f32 / 200.), &blocked).unwrap();
        assert!(soft.step < 0.1, "{}", soft.step);
        assert!((soft.mean - 0.5).abs() < 0.02);
        assert!(fraction(&open, &open, &open).is_none());
    }

    #[test]
    fn face_fraction_finds_a_diagonal_break_and_passes_a_diagonal_fade() {
        let open = frame(|_, _| 220);
        let blocked = frame(|_, _| 90);
        let [lit, dark] = [&open, &blocked].map(|f| luminance(&f[(0, 0)]));
        let (w, h) = open.dimensions();
        // The reach that `fraction` takes from the shaded rows.
        let reach = f64::from((h - 7) / 20);
        // Shade ramping from none to full over `width` pixels across a 45 degree
        // line, leaning either way.
        let ramp = |width: f64, lean: f64| {
            frame(move |x, y| {
                let across = (lean * (f64::from(x) - f64::from(w) / 2.) + f64::from(y)
                    - f64::from(h) / 2.)
                    / std::f64::consts::SQRT_2;
                let light = (lit + (dark - lit) * (across / width + 0.5).clamp(0., 1.)) as f32;
                (Color::linear_rgb(light, light, light).to_srgba().red * 255.).round() as u8
            })
        };
        // Across the axes alone this break reads 0.71 of `reach / width`.
        let width = reach / (MAX_FACE_STEP * 1.2);
        for lean in [1., -1.] {
            let broken = fraction(&open, &ramp(width, lean), &blocked).unwrap();
            assert!(broken.step > MAX_FACE_STEP, "{lean}: {}", broken.step);
            assert!(broken.step < 0.7, "{lean}: {}", broken.step);
            let smooth = fraction(&open, &ramp(8. * reach, lean), &blocked).unwrap();
            assert!(smooth.step < 0.2, "{lean}: {}", smooth.step);
        }
    }

    #[test]
    fn percentiles_use_the_nearest_rank() {
        let values: Vec<_> = (1..=300).rev().map(f64::from).collect();
        assert_eq!(
            [50, 95, 100].map(|p| percentile(&values, p)),
            [150., 285., 300.]
        );
        assert_eq!(percentile(&[7.], 50), 7.);
    }

    #[test]
    fn shade_walk_runs_from_open_sun_to_a_back_wall() {
        let bundle = elnath_worldgen::generate(crate::REGION).unwrap();
        let valley = Valley::new(&bundle.region);
        let centre = Vec3::from_array(bundle.region.settlement.centre.metres());
        let stops = walk(&valley, &Paving::default(), centre).unwrap();
        assert_eq!(stops.len(), STOPS);
        assert!(
            stops
                .windows(2)
                .all(|w| (w[1].z - w[0].z - STRIDE_M).abs() < 0.001)
        );
        assert!(stops.iter().all(|p| valley.clear(p.xz())));
    }
}
