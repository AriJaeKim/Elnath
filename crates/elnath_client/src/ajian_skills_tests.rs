//! The analytical skills on the live rig: climbing, reversing,
//! jumping and landing.
use super::*;

const SPEEDS: [(&str, f32); 2] = [("walk", WALK_MPS), ("run", RUN_MPS)];

// A drive up (or down) an even slope along +Z, with the trunk unwound first.
fn slope(body: &Body, grade: f32) -> (Rig, Drive) {
    let mut rig = Rig::built(grade, body);
    let drive = Drive::start(&mut rig);
    let mut valley = rig.app.world_mut().resource_mut::<Valley>();
    for (i, height) in valley.ground.data_mut().iter_mut().enumerate() {
        *height = (i / 64) as f32 * grade;
    }
    (rig, drive)
}

// Every joint of the posed trunk and legs. All must be unit quaternions.
fn joints(rig: &Rig) -> Vec<Quat> {
    let world = rig.app.world();
    let skel = world.get::<Skeleton>(rig.root).unwrap();
    let legs = skel.sides.iter().flat_map(|s| [s.thigh, s.shin, s.foot]);
    let all: Vec<_> = [skel.hips, skel.spine, skel.head]
        .into_iter()
        .chain(legs)
        .map(|j| world.get::<Transform>(j.entity).unwrap().rotation)
        .collect();
    assert!(all.iter().all(|q| q.is_finite() && q.is_normalized()));
    all
}

#[test]
fn a_climb_lifts_the_swinging_shoe_and_keeps_the_planted_one_down() {
    for ((pace, speed), (name, body)) in SPEEDS
        .into_iter()
        .flat_map(|pace| BODIES.map(|body| (pace, body)))
    {
        for grade in [0.25, -0.25] {
            // The same walk twice, once without the skills.
            let (mut rig, mut drive) = slope(body, grade);
            let (mut bare, mut bare_drive) = slope(body, grade);
            let (mut worst, mut planted, mut raised) = (0_f32, [0; 2], [0_f32; 2]);
            for tick in 0..240 {
                drive.tick(&mut rig, speed, 0., grade * speed, 0.);
                bare_drive.tick(&mut bare, speed, 0., grade * speed, 0.);
                bare.gait().skills.reset();
                let p = drive.pose(&mut rig, STEP_S);
                let q = bare_drive.pose(&mut bare, STEP_S);
                joints(&rig);
                if tick < 90 {
                    continue;
                }
                assert!((rig.gait().skills.grade() - grade).abs() < 1e-3);
                for side in 0..2 {
                    let low = |p: &Posed| {
                        [p.heel[side], p.toe[side]]
                            .map(|at| at.y - at.z * grade)
                            .into_iter()
                            .fold(f32::MAX, f32::min)
                    };
                    if drive.stance[side] {
                        planted[side] += 1;
                        worst = worst.max(low(&p).abs());
                    } else {
                        raised[side] = raised[side].max(low(&p) - low(&q));
                    }
                }
            }
            println!(
                "{name} {pace} {grade}: planted {planted:?}, worst {:.2} mm, raised {:.1?} mm",
                worst * 1e3,
                raised.map(|x| x * 1e3)
            );
            assert!(planted.iter().all(|&n| n > 20), "{planted:?}");
            assert!(worst < 0.003, "{name} {pace} {grade}: {worst}");
            assert!(raised.iter().all(|&x| x > 0.003), "{raised:?}");
        }
    }
}

#[test]
fn flat_ground_and_single_curbs_never_start_the_stair_stride() {
    for (_, speed) in SPEEDS {
        let mut rig = Rig::built(0., &YURA);
        let mut drive = Drive::start(&mut rig);
        for tick in 0..240 {
            let rise = if tick == 120 { 0.045 / STEP_S } else { 0. };
            drive.tick(&mut rig, speed, 0., rise, 0.);
            let gait = rig.gait();
            let (phase, step) = (gait.phase, gait.stride_m() * 0.5);
            let stairs = gait.skills.stairs(phase, speed, 0., step, 1.);
            assert_eq!(stairs, default(), "{speed} tick {tick}");
        }
    }
}

#[test]
fn a_live_reversal_braces_into_the_turn_without_a_pop() {
    for ((pace, speed), (name, body)) in SPEEDS
        .into_iter()
        .flat_map(|pace| BODIES.map(|body| (pace, body)))
    {
        // Exactly half a turn has no side.
        for turn in [3., -3.] {
            let mut rig = Rig::built(0., body);
            let mut drive = Drive::start(&mut rig);
            let (mut last, mut spin, mut jump) = (None::<Quat>, 0_f32, 0_f32);
            let (mut roll, mut drop, mut before) = (0_f32, 0_f32, Vec3::ZERO);
            for tick in 0..200 {
                // The second reversal interrupts the recovery from the first.
                let yaw = match tick {
                    120 => turn,
                    135 => -turn,
                    _ => 0.,
                };
                drive.tick(&mut rig, speed, yaw, 0., 0.);
                drive.pose(&mut rig, STEP_S);
                let spine = joints(&rig)[1];
                if let Some(last) = last.filter(|_| tick > 60) {
                    let delta = spine * last.inverse();
                    let delta = if delta.w < 0. { -delta } else { delta };
                    let now = delta.to_scaled_axis() / STEP_S;
                    spin = spin.max(now.length());
                    jump = jump.max((now - before).length());
                    before = now;
                }
                last = Some(spine);
                let brace = rig.gait().skills.brace();
                if (120..135).contains(&tick) {
                    assert!(brace.roll * turn <= 1e-4, "{brace:?}");
                    roll = roll.max(brace.roll.abs());
                    drop = drop.max(brace.drop_m);
                }
            }
            println!(
                "{name} {pace} {turn:.1}: spine {spin:.1} rad/s, jump {jump:.1}, roll {roll:.3}, drop {drop:.3}"
            );
            assert!(roll > 0.02 && drop > 0.008, "{roll} {drop}");
            assert!(spin < 9. && jump < 4., "{name} {pace}: {spin} {jump}");
            assert_eq!(rig.gait().skills.brace(), default());
        }
    }
}

#[test]
fn a_jump_or_dash_cancels_the_brace() {
    for dash in [false, true] {
        let mut rig = Rig::built(0., &YURA);
        let mut drive = Drive::start(&mut rig);
        for tick in 0..120 {
            let yaw = if tick == 60 { PI } else { 0. };
            let height = if !dash && tick > 64 { 0.3 } else { 0. };
            rig.gait().dashing = dash && tick > 64;
            drive.tick(&mut rig, RUN_MPS, yaw, 0., height);
            drive.pose(&mut rig, STEP_S);
            joints(&rig);
            let brace = rig.gait().skills.brace();
            if tick == 64 {
                assert!(brace.pitch > 0.01);
            }
            // Left alone it would still hold half its lean here.
            if tick > 76 {
                assert!(brace.pitch < 0.02, "dash {dash} tick {tick}: {brace:?}");
            }
        }
    }
}

#[test]
fn bad_speeds_and_climbs_never_reach_the_skeleton() {
    let (mut rig, mut drive) = slope(&YURA, 0.25);
    for tick in 0..120 {
        drive.tick(&mut rig, WALK_MPS, 0., 0.25 * WALK_MPS, 0.);
        if tick % 20 == 10 {
            for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
                rig.gait().skills.advance(WALK_MPS, bad, false);
            }
        }
        drive.pose(&mut rig, STEP_S);
        joints(&rig);
    }
}

#[test]
fn climbing_reversing_and_landing_never_allocate() {
    let (mut rig, mut drive) = slope(&YURA, 0.25);
    let world = rig.app.world_mut();
    let mut restore_sys = bevy::ecs::system::IntoSystem::into_system(restore_clip);
    let mut pose_sys = bevy::ecs::system::IntoSystem::into_system(pose);
    restore_sys.initialize(world);
    pose_sys.initialize(world);
    let mut used = [false; 3];
    let mut live = |rig: &mut Rig, tick: usize| {
        let yaw = if tick % 90 == 60 { PI } else { 0. };
        let up = if (tick / 90 * 90 + 60 <= tick) == (tick / 90 % 2 == 0) {
            -1.
        } else {
            1.
        };
        let height = if (20..30).contains(&(tick % 90)) {
            0.3
        } else {
            0.
        };
        drive.tick(rig, WALK_MPS, yaw, up * 0.25 * WALK_MPS, height);
        let gait = rig.gait();
        used[0] |= gait.skills.grade().abs() > 0.2;
        used[1] |= gait.skills.brace().pitch > 0.05;
        used[2] |= gait.crouch > 0.1;
        let world = rig.app.world_mut();
        world
            .resource_mut::<Time>()
            .advance_by(std::time::Duration::from_secs_f32(STEP_S));
        let mut actor = world.get_mut::<Transform>(rig.actor).unwrap();
        (actor.translation, actor.rotation) = (drive.pos, Quat::from_rotation_y(drive.heading));
        restore_sys.run((), world).unwrap();
        pose_sys.run((), world).unwrap();
    };
    for tick in 0..90 {
        live(&mut rig, tick);
    }
    let allocs = crate::heap::allocs(|| {
        for tick in 90..360 {
            live(&mut rig, tick);
        }
    });
    assert_eq!(used, [true; 3], "climb, reversal, landing");
    assert_eq!(allocs, 0);
}

const TAKEOFF_MPS: f32 = 4.5;
const FALL_MPS2: f32 = 9.9;

// Vertical speed and height of a level jump that leaves the ground at `start`.
fn hop(tick: usize, start: usize) -> (f32, f32) {
    let t = (tick as f32 - start as f32 + 1.) * STEP_S;
    let height = TAKEOFF_MPS * t - 0.5 * FALL_MPS2 * t * t;
    if t <= 0. || height <= 0. {
        return (0., 0.);
    }
    (TAKEOFF_MPS - FALL_MPS2 * t, height)
}

fn arms(rig: &Rig) -> [Quat; 2] {
    let world = rig.app.world();
    let skel = world.get::<Skeleton>(rig.root).unwrap();
    let arms = [0, 1].map(|i| skel.sides[i].arm.entity);
    let arms = arms.map(|arm| world.get::<Transform>(arm).unwrap().rotation);
    assert!(arms.iter().all(|q| q.is_finite() && q.is_normalized()));
    arms
}

#[test]
fn a_live_jump_moves_the_upper_body_and_leaves_the_legs_alone() {
    for ((name, body), speed) in BODIES
        .into_iter()
        .flat_map(|body| [0., WALK_MPS, RUN_MPS].map(|speed| (body, speed)))
    {
        // The same jump twice, once without the skill.
        let (mut rig, mut bare) = (Rig::built(0., body), Rig::built(0., body));
        let (mut drive, mut bare_drive) = (Drive::start(&mut rig), Drive::start(&mut bare));
        let (mut raised, mut looked, mut spin) = (0_f32, 0_f32, [0_f32; 2]);
        let mut last = None;
        for tick in 0..240 {
            let (rise, height) = hop(tick, 90);
            drive.tick(&mut rig, speed, 0., rise, height);
            bare_drive.tick(&mut bare, speed, 0., rise, height);
            bare.gait().skills.reset();
            let p = drive.pose(&mut rig, STEP_S);
            let q = bare_drive.pose(&mut bare, STEP_S);
            let (with, without) = (joints(&rig), joints(&bare));
            let (arm, still) = (arms(&rig), arms(&bare));
            // Pelvis and legs, and so the shoes, are the same to the bit.
            assert_eq!(with[0], without[0], "{name} {speed} tick {tick}");
            assert_eq!(with[3..], without[3..], "{name} {speed} tick {tick}");
            assert_eq!((p.heel, p.toe), (q.heel, q.toe));
            if !(90..230).contains(&tick) {
                assert_eq!(
                    (&with, arm),
                    (&without, still),
                    "{name} {speed} tick {tick}"
                );
            }
            for side in 0..2 {
                raised = raised.max(arm[side].angle_between(still[side]));
            }
            looked = looked.max(with[2].angle_between(without[2]));
            let now = [with[2], arm[0], arm[1]];
            if let Some(last) = last.filter(|_| tick > 60) {
                let last: [Quat; 3] = last;
                let turn = |i: usize| now[i].angle_between(last[i]) / STEP_S;
                spin = [spin[0].max(turn(0)), spin[1].max(turn(1)).max(turn(2))];
            }
            last = Some(now);
        }
        println!("{name} {speed}: arms {raised:.2} rad, head {looked:.2} rad, spin {spin:.1?}");
        assert!(raised > 0.3 && looked > 0.08, "{name} {speed}");
        assert!(spin[0] < 9. && spin[1] < 13., "{name} {speed}: {spin:?}");
    }
}

#[test]
fn a_dash_dodge_landing_or_teleport_ends_the_jump_and_a_fall_never_starts_it() {
    let leap = |rig: &mut Rig| rig.gait().skills.leap();
    for end in ["dash", "dodge", "land", "teleport"] {
        let mut rig = Rig::built(0., &YURA);
        let mut drive = Drive::start(&mut rig);
        for tick in 0..120 {
            let over = tick > 75;
            rig.gait().dashing = end == "dash" && over;
            rig.gait().dodging = end == "dodge" && over;
            let (rise, height) = if end == "land" && over {
                (0., 0.)
            } else {
                hop(tick, 60)
            };
            if end == "teleport" && tick == 76 {
                drive.pos.x += 20.;
            }
            drive.tick(&mut rig, RUN_MPS, 0., rise, height);
            drive.pose(&mut rig, STEP_S);
            joints(&rig);
            let arms = leap(&mut rig).arms;
            if tick == 75 {
                assert!(arms > 0.2, "{end}: {arms}");
            }
            if tick == 76 && end == "teleport" {
                assert_eq!(leap(&mut rig), default());
            }
            if tick > 105 {
                assert!(arms.abs() < 0.02, "{end} tick {tick}: {arms}");
            }
        }
    }
    let mut rig = Rig::built(0., &YURA);
    let mut drive = Drive::start(&mut rig);
    for tick in 0..60 {
        let t = tick as f32 * STEP_S;
        drive.tick(&mut rig, RUN_MPS, 0., -FALL_MPS2 * t, 5. - 4. * t);
        assert_eq!(leap(&mut rig), default());
    }
}

#[test]
fn jumping_never_allocates() {
    let mut rig = Rig::built(0., &YURA);
    let mut drive = Drive::start(&mut rig);
    let world = rig.app.world_mut();
    let mut restore_sys = bevy::ecs::system::IntoSystem::into_system(restore_clip);
    let mut pose_sys = bevy::ecs::system::IntoSystem::into_system(pose);
    restore_sys.initialize(world);
    pose_sys.initialize(world);
    let mut most = 0_f32;
    let mut live = |rig: &mut Rig, tick: usize| {
        let (rise, height) = hop(tick % 90, 20);
        drive.tick(rig, WALK_MPS, 0., rise, height);
        most = most.max(rig.gait().skills.leap().arms);
        let world = rig.app.world_mut();
        world
            .resource_mut::<Time>()
            .advance_by(std::time::Duration::from_secs_f32(STEP_S));
        let mut actor = world.get_mut::<Transform>(rig.actor).unwrap();
        (actor.translation, actor.rotation) = (drive.pos, Quat::from_rotation_y(drive.heading));
        restore_sys.run((), world).unwrap();
        pose_sys.run((), world).unwrap();
    };
    for tick in 0..90 {
        live(&mut rig, tick);
    }
    let allocs = crate::heap::allocs(|| {
        for tick in 90..360 {
            live(&mut rig, tick);
        }
    });
    assert!(most > 0.3, "{most}");
    assert_eq!(allocs, 0);
}
