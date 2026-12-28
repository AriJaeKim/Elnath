//! The scripted input session on the CPU, through the live client's own systems
//! and a rig with the proportions of each shipped player.
use super::{continuity::*, *};
use crate::{
    live::tests::{client, frame, press, sim},
    locomotion::{fit_rig, test_rig},
};

const TICK_MS: u64 = 17;

type Bind = [(&'static str, [f32; 3]); 8];

const ASTER: Bind = [
    ("hips", [0., 0.85, 0.]),
    ("spine", [0., 0.99, 0.]),
    ("head", [0., 1.41, 0.]),
    ("thigh", [0.083, 0.826, 0.]),
    ("shin", [0.083, 0.47, 0.]),
    ("foot", [0.083, 0.096, 0.]),
    ("arm", [0.165, 1.26, 0.]),
    ("elbow", [0.426, 1.26, 0.]),
];

const YURA: Bind = [
    ("hips", [0., 0.9276, 0.0084]),
    ("spine", [0., 1.0815, 0.0332]),
    ("head", [0., 1.4184, -0.0059]),
    ("thigh", [0.0897, 0.9195, -0.0012]),
    ("shin", [0.0844, 0.5004, -0.0105]),
    ("foot", [0.0888, 0.0872, -0.0376]),
    ("arm", [0.1154, 1.3009, -0.0292]),
    ("elbow", [0.3353, 1.3009, -0.0292]),
];

struct Session {
    actor: Vec<Quat>,
    /// Local joints as the bones hold them.
    raw: Vec<Vec<Joint>>,
    poses: Vec<Vec<Joint>>,
    headings: Vec<Vec<Joint>>,
}

/// Bind position of a joint. The right limbs mirror the left ones.
fn at(bind: &Bind, joint: &str) -> Vec3 {
    let (_, at) = bind.iter().find(|(name, _)| *name == joint).unwrap();
    (*at).into()
}

fn fitted(world: &mut World, player: Entity, bind: Bind) -> Entity {
    let [rig, ..] = test_rig(world, player);
    fit_rig(world, rig, |joint| at(&bind, joint));
    rig
}

/// The same proportions bound the way an import is, below a hip parent with
/// this rotation and with a roll on the hip bone.
fn imported(world: &mut World, player: Entity, bind: Bind, parent: Quat) -> Entity {
    use bevy_vrm1::prelude::*;
    let mut joint = |name, side: f32| {
        let mut rest = Transform::from_translation(at(&bind, name) * Vec3::new(side, 1., 1.));
        let mut model = rest;
        if name == "hips" {
            rest.translation = parent.inverse() * rest.translation;
            rest.rotation = Quat::from_rotation_z(0.3);
            model.rotation = parent * rest.rotation;
        }
        world
            .spawn((rest, RestTransform(rest), RestGlobalTransform(model.into())))
            .id()
    };
    let bones = (
        HipsBoneEntity(joint("hips", 1.)),
        SpineBoneEntity(joint("spine", 1.)),
        HeadBoneEntity(joint("head", 1.)),
        LeftUpperLegBoneEntity(joint("thigh", 1.)),
        LeftLowerLegBoneEntity(joint("shin", 1.)),
        LeftFootBoneEntity(joint("foot", 1.)),
        LeftUpperArmBoneEntity(joint("arm", 1.)),
        LeftLowerArmBoneEntity(joint("elbow", 1.)),
    );
    let right = (
        RightUpperLegBoneEntity(joint("thigh", -1.)),
        RightLowerLegBoneEntity(joint("shin", -1.)),
        RightFootBoneEntity(joint("foot", -1.)),
        RightUpperArmBoneEntity(joint("arm", -1.)),
        RightLowerArmBoneEntity(joint("elbow", -1.)),
    );
    world
        .spawn((
            ChildOf(player),
            Transform::default(),
            Response::default(),
            Initialized,
            RestWorldTransform::default(),
            bones,
            right,
        ))
        .id()
}

/// Every turn of the script and the run to rest after the last one.
fn play(spawn: impl FnOnce(&mut World, Entity) -> Entity) -> Session {
    let mut app = client();
    crate::secondary::register(&mut app);
    let world = app.world_mut();
    let player = world
        .query_filtered::<Entity, With<Player>>()
        .single(world)
        .unwrap();
    let rig = spawn(world, player);
    let mut out = Session {
        actor: vec![],
        raw: vec![],
        poses: vec![],
        headings: vec![],
    };
    for tick in 0..WARMUP + 400 {
        assert_eq!(sim(&app).tick(), tick);
        if let Some(key) = tick.checked_sub(WARMUP).and_then(script) {
            press(&mut app, key);
        }
        app.world_mut()
            .resource_mut::<Time<Fixed>>()
            .set_timestep(Duration::from_millis(TICK_MS));
        frame(&mut app, TICK_MS);
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .reset_all();
        if tick < WARMUP {
            continue;
        }
        let world = app.world();
        let local = |e| world.get::<Transform>(e).unwrap().rotation;
        let skeleton = world.get::<Skeleton>(rig).unwrap();
        let mut pose: Vec<Joint> = skeleton
            .joints()
            .into_iter()
            .map(|(name, e)| (name, local(e)))
            .collect();
        out.actor.push(local(player));
        out.raw.push(pose.clone());
        // A test rig has no rest components, and nothing above its hips.
        let (_, hips) = skeleton.joints()[0];
        let parent = world.get(rig).map_or(Quat::IDENTITY, |root| {
            rest_parent(root, world.get(hips).unwrap(), world.get(hips).unwrap())
        });
        let heading = split_heading(local(player), skeleton.heading(), parent, &mut pose).unwrap();
        out.poses.push(pose);
        out.headings.push(vec![heading]);
    }
    out
}

const DT_S: f32 = 1. / 60.;

#[test]
fn scripted_turns_stay_inside_the_session_limits_on_both_player_rigs() {
    for (name, bind) in [("Aster", ASTER), ("Yura", YURA)] {
        let run = play(|world, player| fitted(world, player, bind));
        for (track, frames, limit) in [
            ("session", &run.poses, SESSION),
            ("heading", &run.headings, HEADING),
        ] {
            let result = check(frames, DT_S, false, limit);
            println!(
                "{name} {track}: {}",
                serde_json::to_string(&result).unwrap()
            );
            assert!(result.passed, "{name} {track}: {:?}", result.errors);
        }
        // The actor does snap round. A body that shared its turn must fail, and
        // so must a turn that the hips take without the heading.
        let snap: Vec<_> = run.actor.iter().map(|&q| vec![("heading", q)]).collect();
        let bare = check(&snap, DT_S, false, HEADING);
        assert!(bare.peak_jump.body.unwrap().radps > 180., "{bare:?}");
        let hips = check(&run.raw, DT_S, false, SESSION);
        assert!(hips.errors[0].starts_with("hips pops"), "{hips:?}");
    }
}

#[test]
fn a_rotated_hip_parent_shows_the_same_turn() {
    let parent = Quat::from_rotation_x(std::f32::consts::FRAC_PI_2);
    let upright = play(|world, player| fitted(world, player, ASTER));
    let run = play(|world, player| imported(world, player, ASTER, parent));
    let hips = |frames: &[Vec<Joint>]| {
        let hips: Vec<_> = frames.iter().map(|pose| vec![pose[0]]).collect();
        assert!(hips.iter().all(|pose| pose[0].0 == "hips"));
        check(&hips, DT_S, false, SESSION)
    };
    let result = check(&run.poses, DT_S, false, SESSION);
    assert!(result.passed, "{:?}", result.errors);
    assert!(check(&run.headings, DT_S, false, HEADING).passed);
    let peak = |frames: &[Vec<Joint>]| hips(frames).peak_jump.body.unwrap().radps;
    let [rotated, plain] = [&run, &upright].map(|run| peak(&run.poses));
    assert!((rotated - plain).abs() < 0.1, "{rotated} {plain}");
    // Taking the model-frame offset straight off the local hips invents a pop.
    let naive: Vec<_> = run
        .raw
        .iter()
        .zip(&run.actor)
        .zip(&run.headings)
        .map(|((raw, actor), heading)| {
            let mut pose = raw.clone();
            let offset = (actor.inverse() * heading[0].1).normalize();
            split_heading(*actor, offset, Quat::IDENTITY, &mut pose).unwrap();
            pose
        })
        .collect();
    assert!(peak(&naive) > 180., "{}", peak(&naive));
}

#[test]
fn a_malformed_raw_rotation_is_rejected_before_the_split() {
    let good = Quat::from_rotation_y(0.4);
    for bad in [
        Quat::from_xyzw(0., 0., 0., 2.),
        Quat::from_xyzw(0., 0., 0., 0.),
        Quat::from_xyzw(f32::INFINITY, 0., 0., 1.),
        Quat::NAN,
    ] {
        for (at, name) in ["actor", "heading offset", "hip parent", "hips"]
            .into_iter()
            .enumerate()
        {
            let mut q = [good; 4];
            q[at] = bad;
            let mut pose = [("hips", q[3])];
            assert_eq!(
                split_heading(q[0], q[1], q[2], &mut pose),
                Err(format!("invalid {name} rotation"))
            );
            // The raw value stays for the report, where it fails as well.
            assert_eq!(
                pose[0].1.to_array().map(f32::to_bits),
                q[3].to_array().map(f32::to_bits)
            );
        }
        let frames = vec![vec![("hips", bad)]; 3];
        assert!(!check(&frames, DT_S, false, SESSION).passed);
    }
    let mut pose = [("hips", good)];
    assert!(split_heading(good, good, good, &mut pose).is_ok());
    assert!(split_heading(good, good, good, &mut []).is_err());
}

#[test]
fn heading_limit_admits_the_fastest_documented_pivot_and_little_more() {
    // Peak acceleration of a quintic from rest to rest is 10 / sqrt(3) x / T^2.
    let peak = 10. / 3_f32.sqrt() * std::f32::consts::PI * DT_S
        / crate::locomotion::PIVOT_DURATION_S.powi(2);
    assert!((HEADING.body - 0.5..HEADING.body).contains(&peak), "{peak}");
}
