//! Solo presentation overrides. No camera or preset enters the region journal.
use crate::{Chase, Player, RegionJournal, Valley};
use bevy::{prelude::*, time::TimeUpdateStrategy};
use elnath_sim::{Simulation, TimeOfDay, Weather, WorldClock};
use serde::Serialize;
use std::path::{Path, PathBuf};

pub const TICK: u64 = 3 * elnath_core::TICKS_PER_SECOND as u64;

const LIGHTS: [(TimeOfDay, Weather, Vec3); 4] = [
    (TimeOfDay::Dawn, Weather::Breeze, Vec3::new(-5., 3., 4.)),
    (TimeOfDay::Midday, Weather::Clear, Vec3::new(1., 8., 4.)),
    (TimeOfDay::Dusk, Weather::Rain, Vec3::new(6., 2., 1.)),
    // The moon. It stands on the traveler's side of the facade.
    (TimeOfDay::Night, Weather::Rain, Vec3::new(-3., 6., 5.)),
];

// Framed on a house by the plaza instead of the traveler.
const FACADE: &str = "facade";

// Name, focus height in metres, eye offset in the subject's local space (+Z forward).
const VIEWS: [(&str, f32, Vec3); 5] = [
    ("plaza", 0.8, Vec3::new(-2.67, 8.5, 7.54)),
    ("front", 1.48, Vec3::new(0., 0.03, 0.68)),
    ("three-quarter", 0.89, Vec3::new(1.48, 0.18, 1.65)),
    ("back-side", 0.89, Vec3::new(-1.22, 0.18, -1.85)),
    (FACADE, 2.1, Vec3::new(-5., -0.1, 8.)),
];
const SHOTS: usize = VIEWS.len() * LIGHTS.len();

#[derive(Serialize)]
pub struct SceneStats {
    pub gaze_rigs: usize,
    pub spring_roots: usize,
    pub active_animation_players: usize,
    pub face_materials: usize,
    pub hair_materials: usize,
    pub eye_materials: usize,
    pub outline_materials: usize,
    pub visible_outlines: usize,
    pub render_style: &'static str,
    pub gpu_grass_blades: u64,
}

#[derive(Serialize)]
pub struct Metrics {
    pub mean_luminance: f64,
    pub luminance_variance: f64,
}

#[derive(Serialize)]
struct Shot {
    path: String,
    view: &'static str,
    time: TimeOfDay,
    weather: Weather,
    #[serde(flatten)]
    metrics: Metrics,
}

#[derive(Serialize)]
struct Report<'a> {
    schema_version: u32,
    seed: u64,
    replay_digest: String,
    tick: u64,
    world_clock: WorldClock,
    avatar_path: &'a Path,
    scene: &'a SceneStats,
    shots: &'a [Shot],
}

#[derive(Resource)]
pub struct Suite {
    pub sweep: Option<crate::holdout::Sweep>,
    /// Set by `--render-qa`, which chooses its own light.
    pub fixed: Option<(TimeOfDay, Weather, Vec3)>,
    avatar_path: PathBuf,
    pub scene: Option<SceneStats>,
    shots: Vec<Shot>,
}

/// `--qa-suite`, `--qa-holdout`, `--render-qa` and `--motion-qa` show no HUD
/// and no dummy.
pub(crate) fn staged(world: &World) -> bool {
    world.contains_resource::<Suite>() || world.contains_resource::<crate::motion_qa::Run>()
}

impl Suite {
    pub fn new(avatar_path: PathBuf) -> Self {
        Self {
            sweep: None,
            fixed: None,
            avatar_path,
            scene: None,
            shots: Vec::with_capacity(SHOTS),
        }
    }

    fn light(&self) -> (TimeOfDay, Weather, Vec3) {
        if let Some(light) = self.fixed {
            return light;
        }
        if self.sweep.is_some() {
            return LIGHTS[1];
        }
        // The final readback may arrive before Update on the exit frame.
        LIGHTS[self.shots.len().min(SHOTS - 1) / VIEWS.len()]
    }

    pub fn lighting(&self) -> (TimeOfDay, Weather) {
        let (time, weather, _) = self.light();
        (time, weather)
    }

    fn view(&self) -> (&'static str, f32, Vec3) {
        if let Some(sweep) = &self.sweep {
            return ("holdout", 0.9, sweep.offset());
        }
        VIEWS[self.shots.len() % VIEWS.len()]
    }

    pub fn planned_pngs(&self) -> Vec<String> {
        if self.sweep.is_some() {
            return crate::holdout::planned_pngs();
        }
        LIGHTS
            .into_iter()
            .flat_map(|(time, weather, _)| {
                VIEWS.map(|(view, _, _)| scene_filename(time, weather, view))
            })
            .collect()
    }

    pub fn filename(&self) -> String {
        if let Some(sweep) = &self.sweep {
            return sweep.filename();
        }
        let (time, weather) = self.lighting();
        scene_filename(time, weather, self.view().0)
    }

    pub fn record(&mut self, metrics: Metrics) -> bool {
        let (time, weather) = self.lighting();
        self.shots.push(Shot {
            path: self.filename(),
            view: self.view().0,
            time,
            weather,
            metrics,
        });
        self.shots.len() == SHOTS
    }

    pub fn json(&self, sim: &Simulation) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
        if sim.tick() != TICK || self.shots.len() != SHOTS {
            return Err("incomplete QA sweep or unexpected replay tick".into());
        }
        Ok(serde_json::to_vec_pretty(&Report {
            schema_version: 2,
            seed: crate::REGION.seed,
            replay_digest: sim.digest()?,
            tick: sim.tick(),
            world_clock: sim.clock(),
            avatar_path: &self.avatar_path,
            scene: self.scene.as_ref().ok_or("missing scene statistics")?,
            shots: &self.shots,
        })?)
    }
}

fn scene_filename(time: TimeOfDay, weather: Weather, view: &str) -> String {
    format!("elnath-qa-{time:?}-{weather:?}-{view}.png")
}

// Blink timers are staggered by entity ID. A frozen tick can otherwise hide
// the irises for every angle in a sweep. Leave speech and gaze intact. A side
// lid may be authored or left by the view correction, so hold those too.
pub fn hold_eyes_open<T: Component>(
    mut faces: Query<
        (
            &mut bevy_vrm1::prelude::ExpressionOverrides,
            Option<&bevy_vrm1::prelude::ExpressionSettings>,
        ),
        With<T>,
    >,
) {
    for (mut face, settings) in &mut faces {
        for name in ["blink", "blinkLeft", "blinkRight"] {
            if let Some(lid) = face.0.get_mut(name) {
                *lid = 0.;
            } else if settings.is_some_and(|settings| settings.0.contains_key(name)) {
                face.0.insert(name.to_owned(), 0.);
            }
        }
    }
}

// Houses never rotate and their doors face +Z. The lot north-east of the plaza
// has no lamp or tree between its door and the street.
fn facade_subject(valley: &Valley, traveler: Vec3) -> Transform {
    let north_east = traveler + Vec3::new(1., 0., -1.);
    valley
        .houses
        .iter()
        .map(|house| Vec3::from_array(house.base.metres()))
        .min_by(|a, b| {
            let distance = |p: &Vec3| p.distance_squared(north_east);
            distance(a).total_cmp(&distance(b))
        })
        .map_or(
            Transform::from_translation(traveler),
            Transform::from_translation,
        )
}

type Sun = (With<DirectionalLight>, Without<Chase>, Without<Player>);

pub fn stage_shot(
    suite: Res<Suite>,
    (journal, valley): (Res<RegionJournal>, Res<Valley>),
    (mut time, fixed): (ResMut<TimeUpdateStrategy>, Res<Time<Fixed>>),
    waiting: Query<(), With<crate::avatar::Waiting>>,
    player: Single<&Transform, With<Player>>,
    mut camera: Single<&mut Transform, (With<Chase>, Without<Player>)>,
    mut sun: Single<&mut Transform, Sun>,
) {
    // Do not count asynchronous VRM loading time toward the idle pose.
    *time = TimeUpdateStrategy::ManualDuration(
        if journal.sim().tick() >= TICK || !waiting.is_empty() {
            std::time::Duration::ZERO
        } else {
            fixed.timestep()
        },
    );
    let (view, height, offset) = suite.view();
    let subject = if view == FACADE {
        facade_subject(&valley, player.translation)
    } else {
        **player
    };
    let target = subject.translation + Vec3::Y * height;
    **camera =
        Transform::from_translation(target + subject.rotation * offset).looking_at(target, Vec3::Y);
    **sun = Transform::from_translation(suite.light().2).looking_at(Vec3::ZERO, Vec3::Y);
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn qa_opens_bundled_eyes_without_changing_speech_or_external_rigs() {
        use bevy_vrm1::prelude::ExpressionOverrides;
        let mut world = World::new();
        let blinking = || {
            let mut face = ExpressionOverrides::default();
            face.0.insert("blink".into(), 1.);
            face.0.insert("aa".into(), 0.5);
            face
        };
        let traveler = world.spawn((crate::silk::Aster, blinking())).id();
        let external = world.spawn(blinking()).id();
        let mut schedule = Schedule::default();
        schedule.add_systems(hold_eyes_open::<crate::silk::Aster>);
        schedule.run(&mut world);
        let weights = &world.get::<ExpressionOverrides>(traveler).unwrap().0;
        assert_eq!(weights["blink"], 0.);
        assert_eq!(weights["aa"], 0.5);
        assert_eq!(
            world.get::<ExpressionOverrides>(external).unwrap().0["blink"],
            1.
        );
    }

    #[test]
    fn qa_holds_every_supported_lid_open_including_missing_keys() {
        use crate::expression::tests::view_settings as supporting;
        use bevy_vrm1::prelude::ExpressionOverrides;
        let face = |weights: &[(&str, f32)]| {
            let mut face = ExpressionOverrides::default();
            for &(name, weight) in weights {
                face.0.insert(name.into(), weight);
            }
            face
        };
        let mut world = World::new();
        let missing = world
            .spawn((
                crate::silk::Aster,
                face(&[("aa", 0.5)]),
                supporting(&["blink", "blinkLeft", "blinkRight", "aa"]),
            ))
            .id();
        let asymmetric = world
            .spawn((
                crate::silk::Aster,
                face(&[("blinkLeft", 0.07), ("blinkRight", 0.35), ("happy", 1.)]),
                supporting(&["blinkLeft", "blinkRight"]),
            ))
            .id();
        let unsupported = world
            .spawn((crate::silk::Aster, face(&[]), supporting(&["aa"])))
            .id();
        let mut schedule = Schedule::default();
        schedule.add_systems(hold_eyes_open::<crate::silk::Aster>);
        schedule.run(&mut world);
        let held = |id| world.get::<ExpressionOverrides>(id).unwrap().0.clone();
        let lids = [("blink", 0.), ("blinkLeft", 0.), ("blinkRight", 0.)];
        assert_eq!(
            held(missing),
            face(&[lids[0], lids[1], lids[2], ("aa", 0.5)]).0
        );
        assert_eq!(held(asymmetric), face(&[lids[1], lids[2], ("happy", 1.)]).0);
        assert!(held(unsupported).is_empty());
    }

    #[test]
    fn report_requires_complete_matrix_and_preserves_world_clock() {
        let bundle = elnath_worldgen::generate(crate::REGION).unwrap();
        let mut sim = Simulation::new(&bundle, 1).unwrap();
        let mut suite = Suite::new("hero.vrm".into());
        suite.scene = Some(SceneStats {
            gaze_rigs: 1,
            spring_roots: 2,
            active_animation_players: 3,
            face_materials: 4,
            hair_materials: 5,
            eye_materials: 6,
            outline_materials: 7,
            visible_outlines: 0,
            render_style: "hybrid",
            gpu_grass_blades: 8,
        });
        let mut paths = std::collections::HashSet::new();
        for index in 0..20 {
            assert!(paths.insert(suite.filename()));
            assert_eq!(
                suite.record(Metrics {
                    mean_luminance: 100.,
                    luminance_variance: 20.
                }),
                index == 19
            );
        }
        assert!(suite.json(&sim).is_err());
        for _ in 0..TICK {
            sim.step(&[elnath_sim::RegionIntent::Move([0; 3])]).unwrap();
        }
        let report: serde_json::Value = serde_json::from_slice(&suite.json(&sim).unwrap()).unwrap();
        assert_eq!(report["schema_version"], 2);
        assert_eq!(report["seed"], 42);
        assert_eq!(report["avatar_path"], "hero.vrm");
        assert_eq!(report["replay_digest"], sim.digest().unwrap());
        assert_eq!(report["tick"], 180);
        assert_eq!(report["world_clock"], json!(sim.clock()));
        assert_eq!(
            report["scene"],
            json!({
                "gaze_rigs": 1, "spring_roots": 2, "active_animation_players": 3,
                "face_materials": 4, "hair_materials": 5, "eye_materials": 6,
                "outline_materials": 7, "visible_outlines": 0, "render_style": "hybrid",
                "gpu_grass_blades": 8,
            })
        );
        let shots = report["shots"].as_array().unwrap();
        assert_eq!(shots.len(), 20);
        assert_eq!(
            shots[19],
            json!({
                "path": "elnath-qa-Night-Rain-facade.png", "view": "facade",
                "time": "Night", "weather": "Rain", "mean_luminance": 100., "luminance_variance": 20.,
            })
        );
        suite.shots.pop();
        assert!(suite.json(&sim).is_err());
    }
}
