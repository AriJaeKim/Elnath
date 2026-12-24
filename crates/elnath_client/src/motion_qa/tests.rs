use super::{
    angles::{self, Lens, Sweep, View},
    continuity::{self, Joint, Limit, check},
    scalp::{Part, Role, Scalp, Vertex},
    *,
};
use bevy::gltf::gltf::{Gltf, animation::util::ReadOutputs};
use std::collections::BTreeSet;

const DT_S: f32 = 1. / 60.;

fn asset(name: &str) -> Gltf {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../assets/avatars")
        .join(name);
    Gltf::open(path).unwrap()
}

/// The bundled traveler in its bind pose, classified like the live meshes.
fn traveler() -> Vec<Part> {
    bind_pose("traveler-layered.vrm")
}

fn bind_pose(file: &str) -> Vec<Part> {
    let model = asset(file);
    let data = model.blob.as_deref().unwrap();
    let skin = model.skins().next().unwrap();
    let head = skin.joints().position(|j| j.name() == Some("head"));
    model
        .meshes()
        .flat_map(|mesh| mesh.primitives().collect::<Vec<_>>())
        .map(|part| {
            let reader = part.reader(|_| Some(data));
            let vertices = reader
                .read_positions()
                .unwrap()
                .zip(reader.read_normals().unwrap())
                .zip(reader.read_joints(0).unwrap().into_u16())
                .zip(reader.read_weights(0).unwrap().into_f32())
                .map(|(((p, n), joints), weights)| {
                    let share = joints.iter().zip(weights);
                    Vertex {
                        rest_y: p[1],
                        position: p.into(),
                        normal: n.into(),
                        on_head: share
                            .filter(|(j, _)| Some(usize::from(**j)) == head)
                            .map(|(_, w)| w)
                            .sum::<f32>()
                            > 0.5,
                    }
                })
                .collect();
            let indices: Vec<_> = reader.read_indices().unwrap().into_u32().collect();
            let material = part.material();
            let name = material.name().unwrap();
            let (kind, _) = crate::silk::surface(name);
            Part {
                role: crate::silk::scalp_role(name, Some(kind)),
                vertices,
                triangles: indices.as_chunks::<3>().0.to_vec(),
            }
        })
        .collect()
}

fn points(parts: &[Part]) -> Vec<Vec3> {
    let all = parts.iter().flat_map(|p| &p.vertices);
    all.map(|v| v.position).collect()
}

fn lens(eye: Transform) -> Lens {
    let clip = bevy::camera::CameraProjection::get_clip_from_view(&PerspectiveProjection {
        aspect_ratio: 16. / 9.,
        ..default()
    });
    Lens {
        eye: eye.translation,
        clip_from_world: clip * eye.to_matrix().inverse(),
    }
}

fn subject() -> Transform {
    Transform::from_xyz(3., 1., -2.).with_rotation(Quat::from_rotation_y(1.1))
}

/// A complete sweep of `parts` moved to a turned, displaced player.
fn sweep(mut parts: Vec<Part>) -> Sweep {
    let subject = subject();
    for v in parts.iter_mut().flat_map(|p| &mut p.vertices) {
        v.position = subject.transform_point(v.position);
        v.normal = subject.rotation * v.normal;
    }
    let points = points(&parts);
    let scalp = Scalp::new(&parts);
    let mut sweep = Sweep::default();
    for i in 0..angles::COUNT {
        let yaw = angles::yaw(i);
        let lens = lens(angles::camera(&subject, yaw));
        sweep
            .0
            .push(View::new(yaw, &subject, &lens, &points, scalp.as_ref()));
        sweep.attach(i, format!("hash {i}"));
    }
    sweep
}

#[test]
fn tune_and_withheld_angles_frame_the_traveler_and_serialize() {
    let sweep = sweep(traveler());
    let json = sweep.json();
    assert_eq!(
        json["tune_angles_deg"],
        serde_json::json!([-60, -30, 30, 60])
    );
    assert_eq!(json["holdout_angles_deg"], serde_json::json!([-45, 45]));
    assert_eq!(json["tune_pass"], true, "{json:#}");
    assert_eq!(json["holdout_pass"], true, "{json:#}");
    let views = json["angles"].as_array().unwrap();
    assert_eq!(views.len(), 6);
    for (view, (split, yaw)) in views.iter().zip([
        ("tune", -60),
        ("tune", -30),
        ("tune", 30),
        ("tune", 60),
        ("holdout", -45),
        ("holdout", 45),
    ]) {
        assert_eq!(view["yaw_deg"], yaw);
        assert_eq!(view["split"], split);
        assert_eq!(view["png"], format!("motion-{split}-yaw{yaw:+}.png"));
        assert!(view["png_sha256"].is_string());
        assert_eq!(view["errors"], serde_json::json!([]));
        let framing = &view["framing"];
        assert_eq!(framing["passed"], true);
        let measured = framing["camera_yaw_deg"].as_f64().unwrap();
        assert!((measured - f64::from(yaw)).abs() < 0.01, "{measured}");
        for axis in 0..2 {
            assert!(framing["ndc_min"][axis].as_f64().unwrap() < 0.);
            assert!(framing["ndc_max"][axis].as_f64().unwrap() > 0.);
        }
        assert!(view["scalp"]["visible_vertices"].as_u64().unwrap() > 0);
    }
    let names: BTreeSet<_> = views.iter().map(|v| v["png"].as_str().unwrap()).collect();
    assert_eq!(names.len(), 6);
}

#[test]
fn framing_rejects_clipping_wrong_yaw_and_nonfinite_points() {
    let subject = subject();
    let body = [subject.translation, subject.translation + Vec3::Y * 1.7];
    let passes = |yaw, eye: Transform, points: &[Vec3]| {
        let view = View::new(yaw, &subject, &lens(eye), points, None);
        serde_json::to_value(view).unwrap()["framing"]["passed"] == true
    };
    let eye = angles::camera(&subject, 45);
    assert!(passes(45, eye, &body));
    assert!(!passes(-45, eye, &body));
    assert!(!passes(30, eye, &body));
    assert!(!passes(45, eye, &[]));
    assert!(!passes(45, eye, &[body[0], Vec3::NAN]));
    assert!(!passes(45, eye, &[body[0], body[0] + Vec3::Y * 4.]));
    // A point behind the camera must not project back into the frame.
    assert!(!passes(
        45,
        eye,
        &[body[0], eye.translation + eye.back() * 3.]
    ));
}

#[test]
fn a_holdout_only_regression_leaves_the_tune_verdict_alone() {
    let mut sweep = sweep(traveler());
    assert!(sweep.failures().is_empty());
    let hash = "hash 0".to_string();
    sweep.attach(5, hash);
    let json = sweep.json();
    assert_eq!(json["tune_pass"], true);
    assert_eq!(json["holdout_pass"], false);
    assert_eq!(sweep.failures(), ["holdout yaw +45: duplicate pixels"]);
}

#[test]
fn unfinished_angles_are_unknown_rather_than_passed() {
    let empty = Sweep::default().json();
    assert!(empty["tune_pass"].is_null() && empty["holdout_pass"].is_null());
    assert_eq!(empty["angles"], serde_json::json!([]));
    let mut partial = sweep(traveler());
    partial.0.pop();
    let json = partial.json();
    assert_eq!(json["tune_pass"], true);
    assert!(json["holdout_pass"].is_null());
}

fn sine(frames: usize) -> Vec<Vec<Joint>> {
    (0..frames)
        .map(|i| {
            let angle = 0.4 * (std::f32::consts::TAU * i as f32 / frames as f32).sin();
            // Alternate the sign, which leaves the pose unchanged.
            let q = Quat::from_rotation_x(angle);
            vec![
                ("hips", Quat::IDENTITY),
                ("left_arm", if i % 2 == 0 { q } else { -q }),
            ]
        })
        .collect()
}

const LIMIT: Limit = Limit {
    body: 1.,
    legs: 25.,
};

#[test]
fn clean_loop_passes_and_every_pop_position_fails() {
    let clean = sine(120);
    let good = check(&clean, DT_S, true, LIMIT);
    assert!(good.passed, "{good:?}");
    for at in [0, 1, 60, 118, 119] {
        let mut popped = clean.clone();
        popped[at][1].1 *= Quat::from_rotation_z(0.1);
        let bad = check(&popped, DT_S, true, LIMIT);
        assert!(!bad.passed);
        assert!(bad.errors[0].starts_with("left_arm pops at frame"));
    }
}

#[test]
fn seam_break_fails_only_when_the_clip_repeats() {
    // Three quarters of a period: smooth inside, discontinuous on repeat.
    let open: Vec<_> = sine(160).into_iter().take(120).collect();
    assert!(check(&open, DT_S, false, LIMIT).passed);
    let looped = check(&open, DT_S, true, LIMIT);
    assert!(!looped.passed);
    let value = serde_json::to_value(&looped).unwrap();
    assert!(value["seam_step_deg"].as_f64().unwrap() > 20.);
}

#[test]
fn invalid_frames_fail_without_reporting_a_peak() {
    for bad in [
        Quat::NAN,
        Quat::from_xyzw(0., 0., 0., 0.),
        Quat::from_xyzw(f32::INFINITY, 0., 0., 1.),
    ] {
        let mut frames = sine(60);
        frames[17][1].1 = bad;
        for looped in [false, true] {
            let result = check(&frames, DT_S, looped, LIMIT);
            assert!(!result.passed);
            assert_eq!(result.errors, ["invalid left_arm rotation at frame 17"]);
            assert_eq!(result.peak_jump, continuity::Jumps::default());
        }
    }
    let mut missing = sine(60);
    missing[9].pop();
    assert!(!check(&missing, DT_S, true, LIMIT).passed);
    assert!(!check(&sine(60)[..2], DT_S, true, LIMIT).passed);
    assert!(!check(&sine(60), 0., true, LIMIT).passed);
}

/// The public idle clip resampled at the capture rate.
fn idle() -> Vec<Vec<Joint>> {
    let clip = asset("traveler.vrma");
    let data = clip.blob.as_deref().unwrap();
    let tracks: Vec<_> = clip
        .animations()
        .flat_map(|a| a.channels().collect::<Vec<_>>())
        .filter_map(|channel| {
            let reader = channel.reader(|_| Some(data));
            let times: Vec<f32> = reader.read_inputs()?.collect();
            let ReadOutputs::Rotations(turns) = reader.read_outputs()? else {
                return None;
            };
            let turns: Vec<_> = turns.into_f32().map(Quat::from_array).collect();
            Some((times, turns))
        })
        .collect();
    assert_eq!(tracks.len(), 15);
    IDLE_LOOP
        .enumerate()
        .map(|(i, _)| {
            let t = i as f32 * DT_S;
            let sample = |(times, turns): &(Vec<f32>, Vec<Quat>)| {
                let next = times.partition_point(|&x| x <= t).clamp(1, times.len() - 1);
                let (a, b) = (times[next - 1], times[next]);
                turns[next - 1].slerp(turns[next], ((t - a) / (b - a)).clamp(0., 1.))
            };
            tracks.iter().map(|t| ("idle", sample(t))).collect()
        })
        .collect()
}

fn gait(run: bool) -> (Vec<Vec<Joint>>, f32) {
    let mut world = World::new();
    let actor = world.spawn_empty().id();
    let [rig, ..] = crate::locomotion::test_rig(&mut world, actor);
    world.get::<Skeleton>(rig).unwrap().gait_cycle(run)
}

#[test]
fn shipped_idle_and_production_gaits_loop_without_a_pop() {
    let (walk, walk_dt) = gait(false);
    let (run, run_dt) = gait(true);
    for (name, frames, dt, limit) in [
        ("idle", idle(), DT_S, continuity::IDLE),
        ("walk", walk, walk_dt, continuity::WALK),
        ("run", run, run_dt, continuity::RUN),
    ] {
        assert!((dt - DT_S).abs() < 0.0005, "{name} dt {dt}");
        let clean = check(&frames, dt, true, limit);
        println!("{name}: {}", serde_json::to_string(&clean).unwrap());
        assert!(clean.passed, "{name} {:?}", clean.errors);
        // Both limits must catch a one-frame pop twice their own size.
        for joint in 0..frames[0].len() {
            let name = frames[0][joint].0;
            let leg = ["thigh", "shin", "foot"].iter().any(|s| name.ends_with(s));
            let angle = dt * if leg { limit.legs } else { limit.body };
            for at in [0, frames.len() / 3, frames.len() - 1] {
                let mut popped = frames.clone();
                popped[at][joint].1 *= Quat::from_rotation_x(angle);
                assert!(!check(&popped, dt, true, limit).passed, "{name} {at}");
            }
        }
        let mut lost = frames.clone();
        lost[3][0].1 = Quat::NAN;
        assert!(!check(&lost, dt, true, limit).passed);
    }
}

#[test]
fn joint_verdict_ranks_failure_above_missing_clips() {
    let clip = |frames: &[Vec<Joint>]| Some(check(frames, DT_S, true, LIMIT));
    let mut joints = Joints::default();
    assert_eq!(joints.verdict(), None);
    joints.session = clip(&sine(120));
    assert_eq!(joints.verdict(), None);
    let mut popped = sine(120);
    popped[60][1].1 = Quat::from_rotation_z(1.);
    joints.walk_loop = clip(&popped);
    assert_eq!(joints.verdict(), Some(false));
    assert_eq!(joints.failures().len(), 1);
    assert!(joints.failures()[0].starts_with("walk loop: left_arm pops"));
    joints.walk_loop = clip(&sine(120));
    joints.idle_loop = clip(&sine(120));
    joints.run_loop = clip(&sine(120));
    assert_eq!(joints.verdict(), Some(true));
}

fn ratios(parts: &[Part]) -> Vec<(i32, f32, bool)> {
    let scalp = Scalp::new(parts).unwrap();
    crate::holdout::angles()
        .map(|yaw| {
            let c = scalp.at_yaw(Quat::IDENTITY, yaw).unwrap();
            (yaw, c.ratio, c.passed)
        })
        .collect()
}

#[test]
fn bundled_scalp_is_covered_until_hair_is_missing_or_shifted() {
    let covered = ratios(&traveler());
    println!("covered {covered:?}");
    assert!(covered.iter().all(|r| r.2), "{covered:?}");

    let mut bald = traveler();
    bald.retain(|p| p.role != Role::Cover);
    assert!(ratios(&bald).iter().all(|r| r.1 == 0. && !r.2));

    for shift in [Vec3::Y * 0.3, Vec3::NEG_Y * 0.08, Vec3::NEG_Z * 0.08] {
        let mut slipped = traveler();
        for part in slipped.iter_mut().filter(|p| p.role == Role::Cover) {
            for v in part.vertices.iter_mut().filter(|v| v.on_head) {
                v.position += shift;
            }
        }
        let slipped = ratios(&slipped);
        println!("shift {shift} {slipped:?}");
        assert!(slipped.iter().all(|r| !r.2), "{shift} {slipped:?}");
    }
}

#[test]
fn yura_hair_locks_cover_her_scalp_until_they_are_removed() {
    let mut parts = bind_pose("yura.vrm");
    let covered = ratios(&parts);
    println!("covered {covered:?}");
    assert!(covered.iter().all(|r| r.2), "{covered:?}");
    parts.retain(|p| p.role != Role::Cover);
    assert!(ratios(&parts).iter().all(|r| r.1 == 0. && !r.2));
}

#[test]
fn clothing_near_a_bald_head_does_not_count_as_cover() {
    let role = |name: &str| crate::silk::scalp_role(name, Some(crate::silk::surface(name).0));
    // The same full cap, repainted. Only its material decides the role.
    let capped = |name: &str| {
        let mut parts = dome(|_| true);
        parts[1].role = role(name);
        ratios(&parts)
    };
    for name in [
        "hair",
        "lilac",
        "hair.lilac",
        "CS.lock3.hair",
        "headgear.ribbon",
        "headgear.boot",
        "headgear.gold",
    ] {
        assert!(capped(name).iter().all(|r| r.1 == 1. && r.2), "{name}");
    }
    for name in [
        "boot",
        "leather",
        "cotton",
        "satin",
        "gold",
        "tights",
        "jacket.teal",
        "jacket.hair",
        "boot.hair",
        "skirt.hair",
        "boot.lock.hair",
        "padlock3.hair",
        "lock3.boot",
        "headgear",
        "scarf.boot",
        "teal",
        "unknown",
        "",
    ] {
        assert!(capped(name).iter().all(|r| r.1 == 0. && !r.2), "{name}");
    }

    // A boot-painted shell around the traveler's bald head.
    let mut bald = traveler();
    bald.retain(|p| p.role != Role::Cover);
    let mut boots = dome(|_| true).pop().unwrap();
    boots.role = role("boot");
    for v in &mut boots.vertices {
        v.position = v.position * 2. + Vec3::Y * 1.55;
    }
    bald.push(boots);
    assert!(ratios(&bald).iter().all(|r| r.1 == 0. && !r.2));
    // The same mesh does hide the scalp once it is headgear.
    bald.last_mut().unwrap().role = role("headgear.boot");
    assert!(ratios(&bald).iter().all(|r| r.2));
}

#[test]
fn bundled_gate_requires_three_measured_passes() {
    let clip = || Some(check(&sine(120), DT_S, true, LIMIT));
    let measured = || Joints {
        session: clip(),
        idle_loop: clip(),
        walk_loop: clip(),
        run_loop: clip(),
    };
    let full = sweep(traveler());
    assert_eq!(regression(&full, &measured()), None);

    let reason = regression(&Sweep::default(), &Joints::default()).unwrap();
    for name in ["tune_pass", "holdout_pass", "joint_continuity_pass"] {
        assert!(reason.contains(&format!("{name} unmeasured")), "{reason}");
    }
    // Each verdict must fail the gate alone.
    let only = |name| Some(format!("motion regression: {name} unmeasured"));
    let without = |split: &str| {
        let mut sweep = sweep(traveler());
        let yaw = crate::holdout::angles().position(|y| crate::holdout::split(y) == split);
        sweep.0.remove(yaw.unwrap());
        sweep
    };
    assert_eq!(regression(&without("tune"), &measured()), only("tune_pass"));
    assert_eq!(
        regression(&without("holdout"), &measured()),
        only("holdout_pass")
    );
    let mut joints = measured();
    joints.idle_loop = None;
    assert_eq!(regression(&full, &joints), only("joint_continuity_pass"));

    let mut parts = traveler();
    parts.retain(|p| p.role != Role::Cover);
    let reason = regression(&sweep(parts), &measured()).unwrap();
    assert!(reason.contains("holdout_pass failed") && reason.contains("exposed scalp"));
}

#[test]
fn bald_angles_fail_both_splits_in_the_report() {
    let mut bald = traveler();
    bald.retain(|p| p.role != Role::Cover);
    let sweep = sweep(bald);
    let json = sweep.json();
    assert_eq!(json["tune_pass"], false);
    assert_eq!(json["holdout_pass"], false);
    assert_eq!(json["angles"][4]["scalp"]["ratio"], 0.);
    assert_eq!(sweep.failures().len(), 6);
    assert_eq!(sweep.failures()[4], "holdout yaw -45: exposed scalp");
}

#[test]
fn an_unrecognizable_head_is_unmeasured_rather_than_bald() {
    let mut parts = traveler();
    parts.retain(|p| p.role != Role::Head);
    assert!(Scalp::new(&parts).is_none());
    let json = sweep(parts).json();
    assert!(json["tune_pass"].is_null() && json["holdout_pass"].is_null());
    assert!(json["angles"][0]["scalp"].is_null());
}

/// A sphere with a slightly larger cap over its upper half.
fn dome(cap: impl Fn(Vec3) -> bool) -> Vec<Part> {
    const RINGS: u32 = 24;
    const SEGMENTS: u32 = 48;
    let sphere = |role, radius: f32, keep: &dyn Fn(Vec3) -> bool| {
        let mut vertices = Vec::new();
        let mut triangles = Vec::new();
        for r in 0..=RINGS {
            for s in 0..=SEGMENTS {
                let (sin, cos) = (std::f32::consts::PI * r as f32 / RINGS as f32).sin_cos();
                let around = std::f32::consts::TAU * s as f32 / SEGMENTS as f32;
                let normal = Vec3::new(sin * around.sin(), cos, sin * around.cos());
                vertices.push(Vertex {
                    rest_y: normal.y * radius,
                    position: normal * radius,
                    normal,
                    on_head: true,
                });
            }
        }
        for r in 0..RINGS {
            for s in 0..SEGMENTS {
                let a = r * (SEGMENTS + 1) + s;
                let b = a + SEGMENTS + 1;
                for t in [[a, b, a + 1], [a + 1, b, b + 1]] {
                    let mid = t.map(|i| vertices[i as usize].normal).iter().sum::<Vec3>();
                    if keep(mid.normalize()) {
                        triangles.push(t);
                    }
                }
            }
        }
        Part {
            role,
            vertices,
            triangles,
        }
    };
    vec![
        sphere(Role::Head, 0.1, &|_| true),
        sphere(Role::Cover, 0.11, &cap),
    ]
}

#[test]
fn a_one_sided_hole_fails_only_the_angles_that_see_it() {
    assert!(ratios(&dome(|n| n.y > 0.)).iter().all(|r| r.1 == 1.));
    // Hair behind the head must not hide a bald front.
    let back = ratios(&dome(|n| n.z < -0.2));
    assert!(back.iter().all(|r| !r.2), "{back:?}");
    // A bald patch above the left ear is out of sight from the other side.
    let hole = Vec3::new(0.8, 0.55, 0.).normalize();
    let holed = ratios(&dome(|n| n.y > 0. && n.dot(hole) < 0.96));
    for (yaw, ratio, passed) in holed {
        assert_eq!(passed, yaw < 0, "yaw {yaw} ratio {ratio}");
    }
}

#[test]
fn qa_checks_leave_replay_and_the_existing_suites_alone() {
    let play = |checks: bool| {
        let bundle = elnath_worldgen::generate(crate::REGION).unwrap();
        let mut sim = elnath_sim::Simulation::new(&bundle, 1).unwrap();
        for tick in 0..WARMUP + SAMPLES {
            if checks && tick == WARMUP {
                assert!(sweep(traveler()).failures().is_empty());
                assert!(check(&idle(), DT_S, true, continuity::IDLE).passed);
            }
            let step = elnath_sim::MM_PER_TICK as i16;
            let x = if tick % 2 == 0 { step } else { -step };
            sim.step(&[elnath_sim::RegionIntent::Move([x, 0, 0])])
                .unwrap();
        }
        sim.digest().unwrap()
    };
    assert_eq!(play(false), play(true));

    let motion: BTreeSet<_> = (0..angles::COUNT)
        .map(|i| angles::png(angles::yaw(i)))
        .chain(SHOTS.map(|id| format!("motion-{id}.png")))
        .collect();
    assert_eq!(motion.len(), 9);
    let mut suite = crate::qa::Suite::new("hero.vrm".into());
    let stock = suite.planned_pngs();
    assert!(stock.iter().all(|name| name.starts_with("elnath-qa-")));
    suite.sweep = Some(default());
    let turntable = suite.planned_pngs();
    assert_eq!(
        turntable,
        [
            "tune-yaw-60.png",
            "tune-yaw-30.png",
            "tune-yaw+30.png",
            "tune-yaw+60.png",
            "holdout-yaw-45.png",
            "holdout-yaw+45.png"
        ]
    );
    assert!(
        stock
            .iter()
            .chain(&turntable)
            .all(|name| !motion.contains(name))
    );
}

#[test]
fn turntable_waits_for_the_final_tick_and_moves_only_the_camera() {
    let mut app = App::new();
    let run = Run {
        mode: Mode::Stock,
        path: default(),
        avatar_sha256: default(),
        expected: None,
        dir: default(),
        samples: vec![],
        shots: default(),
        readback_failed: false,
        poses: vec![],
        sweep: default(),
        model: None,
        staged: None,
    };
    app.insert_resource(run).add_systems(Update, orbit);
    let world = app.world_mut();
    let player = world.spawn((Player, subject())).id();
    let start = Transform::from_xyz(0., 2., 4.);
    let camera = world
        .spawn((
            Chase {
                yaw: 0.,
                distance: 4.,
            },
            start,
        ))
        .id();
    app.update();
    assert_eq!(app.world().get::<Transform>(camera), Some(&start));
    assert_eq!(app.world().resource::<Run>().staged, None);
    app.world_mut().resource_mut::<Run>().model = Some(Model {
        points: vec![],
        scalp: None,
    });
    app.update();
    let world = app.world();
    assert_eq!(world.get::<Transform>(player), Some(&subject()));
    let expected = angles::camera(&subject(), -60);
    assert_eq!(world.get::<Transform>(camera), Some(&expected));
    assert_eq!(world.resource::<Run>().staged, Some(0));
}
