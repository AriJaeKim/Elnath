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

/// Every turn of the script and the run to rest after the last one.
fn play(bind: Bind) -> Session {
    let mut app = client();
    crate::secondary::register(&mut app);
    let world = app.world_mut();
    let player = world
        .query_filtered::<Entity, With<Player>>()
        .single(world)
        .unwrap();
    let [rig, ..] = test_rig(world, player);
    fit_rig(world, rig, |joint| {
        let (_, at) = bind.iter().find(|(name, _)| *name == joint).unwrap();
        (*at).into()
    });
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
        let heading = split_heading(local(player), skeleton.heading(), &mut pose);
        out.poses.push(pose);
        out.headings.push(vec![heading]);
    }
    out
}

const DT_S: f32 = 1. / 60.;

#[test]
fn scripted_turns_stay_inside_the_session_limits_on_both_player_rigs() {
    for (name, bind) in [("Aster", ASTER), ("Yura", YURA)] {
        let run = play(bind);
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
fn heading_limit_admits_the_fastest_documented_pivot_and_little_more() {
    // Peak acceleration of a quintic from rest to rest is 10 / sqrt(3) x / T^2.
    let peak = 10. / 3_f32.sqrt() * std::f32::consts::PI * DT_S
        / crate::locomotion::PIVOT_DURATION_S.powi(2);
    assert!((HEADING.body - 0.5..HEADING.body).contains(&peak), "{peak}");
}
