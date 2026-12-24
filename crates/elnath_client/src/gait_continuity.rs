//! Frame-to-frame joint speed of the posed skeleton, at the 60 Hz pose tick.
//! Speed is the shortest arc between two frames. A jump is the change of that
//! angular velocity from one frame to the next, so a one-frame snap shows even
//! when neither frame is fast.
use super::*;

const LEGS: [&str; 3] = ["thigh", "shin", "foot"];
const ARMS: [&str; 2] = ["arm", "elbow"];
const AT: Vec3 = Vec3::new(4., 0., 4.);
// The simulation's own jump, in quarter millimetres a tick.
const JUMP_QMM: i32 = 300;
const FALL_QMM: i32 = 11;
// The legs reach before contact, so the landing starts this many frames early.
const REACH_FRAMES: usize = 10;
// Settled frames recorded before the first hop.
const LEAD: usize = 3;
// Stride phases tried around one cycle.
const PHASES: usize = 48;
const GRADES: [f32; 3] = [0., 0.25, -0.25];

struct Frame {
    joints: Vec<(&'static str, Quat)>,
    // Clearance of each sole square to the ground under it, in metres.
    soles: [f32; 2],
    // Each sole from the actor's origin, in metres.
    feet: [Vec3; 2],
}

impl Frame {
    fn low(&self) -> f32 {
        self.soles[0].min(self.soles[1])
    }
}

struct Rig {
    app: App,
    grade: f32,
    actor: Entity,
    root: Entity,
    // Dash pose from tick 0 of a ride until this one.
    dash_ticks: i32,
}

impl Rig {
    // `grade` is the rise of the ground per metre travelled.
    fn new(grade: f32) -> Self {
        let mut ground = crate::HeightMap::new(9, 9, 1.);
        for (i, height) in ground.data_mut().iter_mut().enumerate() {
            *height = (i / 9) as f32 * grade;
        }
        let mut app = App::new();
        app.insert_resource(Valley {
            id: crate::REGION,
            ground,
            houses: vec![],
        })
        .init_resource::<ClipPose>()
        .add_systems(Update, (restore_clip, pose).chain());
        let world = app.world_mut();
        let actor = world.spawn(Transform::from_translation(AT)).id();
        let [root, ..] = test_rig(world, actor);
        Self {
            app,
            grade,
            actor,
            root,
            dash_ticks: 0,
        }
    }

    fn gait(&mut self) -> &mut Gait {
        let world = self.app.world_mut();
        &mut world
            .get_mut::<Response>(self.root)
            .unwrap()
            .into_inner()
            .gait
    }

    fn frame(&mut self, height: f32) -> Frame {
        let floor = self.app.world().resource::<Valley>().point(AT.xz()).y;
        let world = self.app.world_mut();
        world
            .get_mut::<Transform>(self.actor)
            .unwrap()
            .translation
            .y = floor + height;
        self.app.update();
        let world = self.app.world();
        let rig = world.get::<Skeleton>(self.root).unwrap();
        let bone = |joint: Joint| *world.get::<Transform>(joint.entity).unwrap();
        let mut joints = vec![
            ("hips", bone(rig.hips).rotation),
            ("spine", bone(rig.spine).rotation),
            ("head", bone(rig.head).rotation),
        ];
        let pivot = bone(rig.hips).translation;
        let feet = rig.sides.map(|side| {
            joints.extend([
                ("thigh", bone(side.thigh).rotation),
                ("shin", bone(side.shin).rotation),
                ("foot", bone(side.foot).rotation),
                ("arm", bone(side.arm).rotation),
                ("elbow", bone(side.elbow).rotation),
            ]);
            let [thigh, shin, foot] =
                [side.thigh, side.shin, side.foot].map(|j| j.model.translation);
            let hip = bone(side.thigh).rotation;
            let knee = hip * bone(side.shin).rotation;
            let ankle = thigh + pivot - rig.hips.rest.translation
                + hip * (shin - thigh)
                + knee * (foot - shin);
            let sole = ankle + knee * bone(side.foot).rotation * Vec3::NEG_Y * foot.y;
            pivot + bone(rig.hips).rotation * (sole - pivot)
        });
        let soles = feet.map(|sole| (height + sole.y - self.grade * sole.z) / self.grade.hypot(1.));
        assert!(
            joints
                .iter()
                .all(|(_, q)| q.is_finite() && q.is_normalized())
        );
        assert!(bone(rig.hips).is_finite() && soles.iter().all(|y| y.is_finite()));
        Frame {
            joints,
            soles,
            feet,
        }
    }

    // One exact period without repeating its first frame.
    fn cycle(&mut self, speed: f32) -> (Vec<Frame>, f32) {
        self.gait().speed = speed;
        let period = self.gait().stride_m() / speed;
        let count = (period / STEP_S).round();
        let frames = (0..count as usize)
            .map(|i| {
                self.gait().phase = TAU * i as f32 / count;
                self.frame(0.)
            })
            .collect();
        (frames, period / count)
    }

    // Settle at `speed`, wait `delay` ticks to vary the stride phase, then
    // jump and recover. Returns the frames and the first grounded index. The
    // first airborne frame is index 3.
    fn jump(&mut self, speed: f32, delay: usize) -> (Vec<Frame>, usize) {
        self.hops(speed, delay, &[(0, JUMP_QMM, 90)])
    }

    // Each hop starts at a height with a rise, both in quarter millimetres,
    // and rests on the ground for some ticks after it.
    fn hops(
        &mut self,
        speed: f32,
        delay: usize,
        hops: &[(i32, i32, usize)],
    ) -> (Vec<Frame>, usize) {
        self.ride(delay, hops, |_| speed)
    }

    // `pace` gives the ground speed of every tick. Tick 0 is frame 3, the first
    // of the hops.
    fn ride(
        &mut self,
        delay: usize,
        hops: &[(i32, i32, usize)],
        pace: impl Fn(i32) -> f32,
    ) -> (Vec<Frame>, usize) {
        let mut before = Vec3::ZERO;
        let mut now = -(LEAD as i32 + 120 + delay as i32);
        let mut advance = |rig: &mut Self, rise: f32, height: f32| {
            let v = Vec3::new(0., rise, pace(now));
            rig.gait().dashing = (0..rig.dash_ticks).contains(&now);
            rig.gait().advance(v, v - before, 0., height + 0.004, None);
            before = v;
            now += 1;
        };
        for _ in 0..120 + delay {
            advance(self, 0., 0.);
        }
        let mut tick = |rig: &mut Self, rise: f32, height: f32| {
            advance(rig, rise, height);
            rig.frame(height)
        };
        let mut frames: Vec<_> = (0..LEAD).map(|_| tick(self, 0., 0.)).collect();
        let mut landed = 0;
        for &(mut y, mut rise, rest) in hops {
            loop {
                let next = (y + rise).max(0);
                let v = (next - y) as f32 * 0.00025 / STEP_S;
                (y, rise) = (next, rise - FALL_QMM);
                frames.push(tick(self, v, y as f32 * 0.00025));
                if y == 0 {
                    break;
                }
            }
            landed = frames.len() - 1;
            frames.extend((0..rest).map(|_| tick(self, 0., 0.)));
        }
        (frames, landed)
    }
}

// The fastest speed and largest jump among the named joints, in rad/s.
fn peaks(frames: &[Frame], names: &[&str], dt: f32, looped: bool) -> (f32, f32) {
    let n = frames.len();
    let steps = if looped { n } else { n - 1 };
    let mut peak = (0_f32, 0_f32);
    for (j, _) in frames[0]
        .joints
        .iter()
        .enumerate()
        .filter(|(_, (name, _))| names.contains(name))
    {
        let velocity = |i: usize| {
            let delta = frames[(i + 1) % n].joints[j].1 * frames[i % n].joints[j].1.inverse();
            let delta = if delta.w < 0. { -delta } else { delta };
            delta.to_scaled_axis() / dt
        };
        for i in 0..steps {
            peak.0 = peak.0.max(velocity(i).length());
            if looped || i + 1 < steps {
                peak.1 = peak.1.max((velocity(i + 1) - velocity(i)).length());
            }
        }
    }
    peak
}

fn within(what: &str, peak: (f32, f32), limit: (f32, f32)) {
    println!("{what}: {:.1} rad/s, jump {:.1}", peak.0, peak.1);
    assert!(
        peak.0 <= limit.0 && peak.1 <= limit.1,
        "{what} {peak:?} exceeds {limit:?}"
    );
}

#[test]
fn stride_loops_have_no_support_change_kink_or_seam() {
    for (name, speed, legs, body) in [
        ("walk", WALK_MPS, (10., 6.), (3., 1.)),
        ("run", RUN_MPS, (17., 13.), (9., 3.)),
    ] {
        let (frames, dt) = Rig::new(0.).cycle(speed);
        for joint in LEGS {
            within(
                &format!("{name} {joint}"),
                peaks(&frames, &[joint], dt, true),
                legs,
            );
        }
        within(
            &format!("{name} upper body"),
            peaks(
                &frames,
                &["hips", "spine", "head", "arm", "elbow"],
                dt,
                true,
            ),
            body,
        );
        // The seam is an ordinary frame of the cycle.
        let shin = |i: usize| frames[i % frames.len()].joints[4].1;
        let last = frames.len() - 1;
        let seam = shin(last).angle_between(shin(0));
        let near = shin(last - 1)
            .angle_between(shin(last))
            .max(shin(0).angle_between(shin(1)));
        assert!(seam <= near + 0.05, "{name} seam {seam} beside {near}");
        // The stride still bends the knee through swing and nearly straightens it.
        let bend = frames.iter().map(|f| f.joints[4].1.to_scaled_axis().x);
        let (low, high) = bend.fold((9_f32, 0_f32), |(l, h), x| (l.min(x), h.max(x)));
        println!("{name} knee range {low:.2}..{high:.2}");
        assert!(low < 0.4 && high > 1.);
    }
}

#[test]
fn every_speed_and_slope_keeps_the_stride_smooth_and_planted() {
    for grade in [-0.25, 0., 0.25] {
        for i in 2..=9 {
            let speed = i as f32 * 0.5;
            let mut rig = Rig::new(grade);
            let (frames, dt) = rig.cycle(speed);
            let peak = peaks(&frames, &LEGS, dt, true);
            within(&format!("{speed} m/s, grade {grade}"), peak, (21., 13.));
            for frame in &frames {
                let low = frame.low();
                assert!(low > -0.002, "{speed} m/s, grade {grade} sole at {low}");
            }
        }
    }
}

#[test]
fn jumps_leave_and_meet_flat_and_sloped_ground_without_a_snap() {
    for (name, speed) in [("idle", 0.), ("walk", WALK_MPS), ("run", RUN_MPS)] {
        for grade in [0., 0.25, -0.25] {
            let name = format!("{name}, grade {grade}");
            let mut worst = [(0_f32, 0_f32); 4];
            let (mut low, mut contact, mut recovery) = (f32::MAX, 0_f32, 0_f32);
            // A standing jump has no stride phase to vary. The takeoff limits
            // are the tightest, so flat ground covers every tick of the stride.
            let phases = if speed == 0. { 1 } else { 48 };
            for delay in (0..phases).step_by(if grade == 0. { 1 } else { 3 }) {
                let (frames, landed) = Rig::new(grade).jump(speed, delay);
                // A jump sample spans three frames. The two shared frames keep
                // every sample at the split in one slice or the other.
                let split = landed - REACH_FRAMES;
                let (leap, landing) = (&frames[..split], &frames[split - 2..]);
                for (worst, (names, landing_peak)) in worst.iter_mut().zip([
                    (&ARMS[..], true),
                    (&LEGS[..], true),
                    (&ARMS[..], false),
                    (&LEGS[..], false),
                ]) {
                    let peak = if landing_peak {
                        peaks(landing, names, STEP_S, false)
                    } else {
                        // From the first airborne step. The stride before it
                        // has its own test and is faster than the takeoff.
                        (
                            peaks(&leap[2..], names, STEP_S, false).0,
                            peaks(&leap[1..], names, STEP_S, false).1,
                        )
                    };
                    *worst = (worst.0.max(peak.0), worst.1.max(peak.1));
                }
                contact = contact.max(frames[landed].low());
                for (i, frame) in frames[landed..].iter().enumerate() {
                    low = low.min(frame.low());
                    if i < 20 {
                        recovery = recovery.max(frame.low());
                    }
                }
            }
            // A run leaves the ground between steps. A landing may float no
            // higher than that.
            let float = if speed == 0. {
                0.
            } else {
                let (stride, _) = Rig::new(grade).cycle(speed);
                stride.iter().map(Frame::low).fold(0., f32::max)
            };
            println!(
                "{name} soles: lowest {low:.4} m, contact {contact:.4} m, \
                 recovery {recovery:.4} m, stride {float:.4} m"
            );
            let (takeoff, landing) = if grade == 0. {
                ((14., 8.), (17., 13.))
            } else {
                ((17., 11.), (21., 11.))
            };
            within(&format!("{name} landing arm"), worst[0], (13., 7.));
            within(&format!("{name} landing leg"), worst[1], landing);
            within(&format!("{name} takeoff arm"), worst[2], (9., 6.));
            within(&format!("{name} takeoff leg"), worst[3], takeoff);
            assert!(low > -0.002, "{name} sole sinks to {low}");
            assert!(contact < 0.017, "{name} lands {contact} over the ground");
            assert!(
                recovery < float.max(0.013) + 0.004,
                "{name} floats at {recovery}"
            );
        }
    }
}

#[test]
fn drops_and_repeated_jumps_stay_smooth_and_planted() {
    for (name, hops) in [
        ("small hop", &[(0, 120, 60)][..]),
        ("0.12 m drop", &[(480, -FALL_QMM, 60)][..]),
        ("1 m drop", &[(4000, -FALL_QMM, 60)][..]),
        (
            "instant re-jump",
            &[(0, JUMP_QMM, 0), (0, JUMP_QMM, 60)][..],
        ),
        ("quick re-jump", &[(0, JUMP_QMM, 5), (0, JUMP_QMM, 60)][..]),
    ] {
        for speed in [0., WALK_MPS, RUN_MPS] {
            for grade in [0., -0.25] {
                let (mut worst, mut low) = ((0_f32, 0_f32), f32::MAX);
                for delay in (0..if speed == 0. { 1 } else { 48 }).step_by(6) {
                    let (frames, landed) = Rig::new(grade).hops(speed, delay, hops);
                    let peak = peaks(&frames[1..], &LEGS, STEP_S, false);
                    worst = (worst.0.max(peak.0), worst.1.max(peak.1));
                    low = frames[landed..].iter().map(Frame::low).fold(low, f32::min);
                }
                let what = format!("{name}, {speed} m/s, grade {grade}");
                println!("{what} lowest sole {low:.4} m");
                within(&what, worst, (21., 13.));
                assert!(low > -0.003, "{what} sole sinks to {low}");
            }
        }
    }
}

// The worst leg speed and jump, and the lowest sole, over the stride phases.
// A jump on a slope covers every third phase, everything else all of them.
fn ride_all(
    grade: f32,
    hops: &[(i32, i32, usize)],
    pace: impl Fn(i32) -> f32,
) -> ((f32, f32), f32) {
    let (mut worst, mut low) = ((0_f32, 0_f32), f32::MAX);
    let step = if grade != 0. && hops[0].1 != 0 { 3 } else { 1 };
    for i in (0..PHASES).step_by(step) {
        let mut rig = Rig::new(grade);
        // Standing keeps the phase of its last step.
        rig.gait().phase = TAU * i as f32 / PHASES as f32;
        let (frames, landed) = rig.ride(0, hops, &pace);
        let peak = peaks(&frames, &LEGS, STEP_S, false);
        worst = (worst.0.max(peak.0), worst.1.max(peak.1));
        low = frames[landed..].iter().map(Frame::low).fold(low, f32::min);
    }
    (worst, low)
}

// `moving` tells whether the input is held on a tick.
fn paces_stay_smooth(name: &str, hop: (i32, i32, usize), moving: impl Fn(i32) -> bool) {
    for speed in [WALK_MPS, RUN_MPS] {
        for grade in GRADES {
            let (worst, low) = ride_all(grade, &[hop], |t| if moving(t) { speed } else { 0. });
            let what = format!("{name}, {speed} m/s, grade {grade}");
            println!("{what} lowest sole {low:.4} m");
            let limit = if grade == 0. { (22., 16.) } else { (27., 20.) };
            within(&what, worst, limit);
            assert!(low > -0.002, "{what} sole sinks to {low}");
        }
    }
}

// Ground only: a hop with no rise, then a second of standing or moving.
const LEVEL: (i32, i32, usize) = (0, 0, 60);

#[test]
fn starting_from_a_stand_never_snaps_a_leg() {
    paces_stay_smooth("start", LEVEL, |t| t >= 0);
}

// Input can return before the last stop has settled, at any stride phase.
#[test]
fn starting_from_any_stride_phase_never_snaps_a_leg() {
    for speed in [WALK_MPS, RUN_MPS] {
        for grade in GRADES {
            let mut worst = (0_f32, 0_f32);
            for i in 0..PHASES {
                let mut rig = Rig::new(grade);
                rig.gait().phase = TAU * i as f32 / PHASES as f32;
                let mut frames = vec![rig.frame(0.), rig.frame(0.)];
                let mut before = Vec3::ZERO;
                for _ in 0..60 {
                    let v = Vec3::Z * speed;
                    rig.gait().advance(v, v - before, 0., 0.004, None);
                    before = v;
                    frames.push(rig.frame(0.));
                }
                let peak = peaks(&frames, &LEGS, STEP_S, false);
                worst = (worst.0.max(peak.0), worst.1.max(peak.1));
            }
            let limit = if grade == 0. { (22., 16.) } else { (27., 20.) };
            within(
                &format!("any phase start, {speed} m/s, grade {grade}"),
                worst,
                limit,
            );
        }
    }
}

#[test]
fn stopping_never_snaps_a_leg() {
    paces_stay_smooth("stop", LEVEL, |t| t < 0);
}

#[test]
fn taps_never_snap_a_leg() {
    paces_stay_smooth("1 tick tap", LEVEL, |t| t == 0);
    paces_stay_smooth("6 tick tap", LEVEL, |t| (0..6).contains(&t));
}

#[test]
fn a_brief_release_never_snaps_a_leg() {
    for ticks in [1, 2, 3, 5, 8, 12, 16, 24] {
        paces_stay_smooth(&format!("{ticks} tick release"), LEVEL, |t| {
            !(0..ticks).contains(&t)
        });
    }
}

#[test]
fn releasing_movement_around_a_jump_stays_smooth_and_planted() {
    for at in [-4, 0, 6, 50] {
        paces_stay_smooth(&format!("jump, release at {at}"), (0, JUMP_QMM, 60), |t| {
            t < at
        });
    }
}

#[test]
fn pressing_movement_around_a_jump_stays_smooth_and_planted() {
    for at in [-4, 0, 6, 50] {
        paces_stay_smooth(&format!("jump, press at {at}"), (0, JUMP_QMM, 60), |t| {
            t >= at
        });
    }
}

// The same burst drops the test rig's arms from its T-pose, with or without the
// dash, so a stand has its own limits.
#[test]
fn a_dodge_leans_and_returns_without_a_snap() {
    const BURST: i32 = elnath_sim::DODGE_TICKS as i32;
    const TRUNK: [&str; 3] = ["hips", "spine", "head"];
    let dodge_mps = elnath_sim::DODGE_DISTANCE_MM as f32 / 1000. / (BURST as f32 * STEP_S);
    let worse = |a: (f32, f32), b: (f32, f32)| (a.0.max(b.0), a.1.max(b.1));
    for (name, speed) in [("stand", 0.), ("walk", WALK_MPS), ("run", RUN_MPS)] {
        for grade in GRADES {
            // Legs, arms and trunk, each without and with the dash.
            let mut worst = [[(0_f32, 0_f32); 2]; 3];
            let mut low = f32::MAX;
            for i in 0..PHASES {
                let rides = [0, BURST].map(|dash_ticks| {
                    let mut rig = Rig::new(grade);
                    rig.dash_ticks = dash_ticks;
                    rig.gait().phase = TAU * i as f32 / PHASES as f32;
                    let pace = |t| {
                        if (0..BURST).contains(&t) {
                            dodge_mps
                        } else {
                            speed
                        }
                    };
                    rig.ride(0, &[LEVEL], pace).0
                });
                let [plain, dash] = &rides;
                let apart = |frame: usize, joint: usize| {
                    let [a, b] = [plain, dash].map(|ride| ride[frame].joints[joint].1);
                    a.angle_between(b)
                };
                // Joint 1 is the spine, 6 and 11 the arms. One arm may already
                // swing back. The pose is gone within a second.
                let peak = LEAD + BURST as usize - 1;
                assert!(apart(peak, 1) > 0.15, "{name} spine {}", apart(peak, 1));
                let arms = apart(peak, 6).max(apart(peak, 11));
                assert!(arms > 0.4, "{name} arms {arms}");
                assert!(plain[LEAD - 1].joints == dash[LEAD - 1].joints);
                assert!((0..13).all(|joint| apart(dash.len() - 1, joint) < 0.002));
                for (worst, names) in worst.iter_mut().zip([&LEGS[..], &ARMS, &TRUNK]) {
                    for (worst, ride) in worst.iter_mut().zip(&rides) {
                        *worst = worse(*worst, peaks(ride, names, STEP_S, false));
                    }
                }
                low = dash.iter().map(Frame::low).fold(low, f32::min);
            }
            let what = format!("dodge from {name}, grade {grade}");
            println!("{what} lowest sole {low:.4} m");
            let (leg, arm) = if speed == 0. {
                ((27.5, 21.), (29., 18.))
            } else {
                ((27., 21.), (13., 7.))
            };
            for ((part, limit), [plain, dash]) in
                [("leg", leg), ("arm", arm), ("trunk", (12., 12.))]
                    .into_iter()
                    .zip(worst)
            {
                println!("{what} {part} without the dash {plain:.1?}");
                within(&format!("{what} {part}"), dash, limit);
            }
            assert!(low > -0.003, "{what} sole sinks to {low}");
        }
    }
}

// A foot stands on the ground while its sole is this close to it, in metres.
const CONTACT_M: f32 = 0.005;
// Ticks of running measured in every case, so each covers the same distance.
const SLIDE_TICKS: usize = 60;

// Horizontal movement over the ground, in millimetres, of every foot that
// stands on it both before and after a tick. The second value counts those
// foot ticks, so a foot held off the ground cannot pass for a planted one.
fn slide(rig: &mut Rig, last: f32, paces: impl Iterator<Item = f32>) -> (f32, usize) {
    let (mut total_mm, mut ticks) = (0., 0);
    let (mut old, mut before) = (rig.frame(0.), Vec3::Z * last);
    for pace in paces {
        let v = Vec3::Z * pace;
        rig.gait().advance(v, v - before, 0., 0.004, None);
        let new = rig.frame(0.);
        for side in 0..2 {
            if old.soles[side].max(new.soles[side]) < CONTACT_M {
                let moved = new.feet[side] + v * STEP_S - old.feet[side];
                total_mm += moved.xz().length() * 1000.;
                ticks += 1;
            }
        }
        (old, before) = (new, v);
    }
    (total_mm, ticks)
}

// Total and worst slide in millimetres and foot ticks over the stride phases.
fn slides(grade: f32, first: f32, idle: usize, paces: &[f32]) -> (f32, f32, usize) {
    let mut out = (0., 0_f32, 0);
    for i in 0..PHASES {
        let mut rig = Rig::new(grade);
        let settle = |rig: &mut Rig, ticks: usize| {
            for _ in 0..ticks {
                rig.gait()
                    .advance(Vec3::Z * first, Vec3::ZERO, 0., 0.004, None);
            }
        };
        settle(&mut rig, 120);
        rig.gait().phase = TAU * i as f32 / PHASES as f32;
        settle(&mut rig, idle);
        let (mm, ticks) = slide(&mut rig, first, paces.iter().copied());
        out = (out.0 + mm, out.1.max(mm), out.2 + ticks);
    }
    out
}

// Speeds that change in the middle of a brake must not turn the stride backwards
// or push it past the actor.
#[test]
fn the_stride_pace_stays_between_rest_and_the_actor() {
    let run = [RUN_MPS; 60];
    for slow in [0.1, 1., WALK_MPS, RUN_MPS] {
        for on in 1..=12 {
            for off in 1..=12 {
                let keys = [vec![0.; off], vec![slow; on]].concat();
                let mut gait = Gait::default();
                for speed in run.into_iter().chain(keys.repeat(4)) {
                    gait.advance(Vec3::Z * speed, Vec3::ZERO, 0., 0.004, None);
                    assert!(
                        (0. ..=RUN_MPS + 1e-3).contains(&gait.pace),
                        "{slow} m/s, {on} on, {off} off: pace {}",
                        gait.pace
                    );
                }
            }
        }
    }
    let mut gait = Gait::default();
    for _ in run {
        gait.advance(Vec3::Z * RUN_MPS, Vec3::ZERO, 0., 0.004, None);
    }
    for tick in 0..60 {
        let old = gait.pace;
        gait.advance(Vec3::Z * WALK_MPS, Vec3::ZERO, 0., 0.004, None);
        assert!(
            gait.pace < old + 1e-3 && gait.pace > WALK_MPS - 1e-3,
            "run to walk, tick {tick}: pace {old} to {}",
            gait.pace
        );
    }
}

// Each limit is a mean over the phases, in millimetres of slide per metre run,
// and sits under what a stride that followed the actor at 16 rad/s did: 219.4 for
// both starts, 207.4 for the stop, and 89.3, 130.3, 172.6 and 224.2 for a key
// released for 1, 3, 5 and 8 ticks of a run. The steady run is the floor: hips
// twist and sway over a planted foot. The last number is the fewest foot ticks.
#[test]
fn starting_and_stopping_a_run_slides_the_feet_less() {
    let run = [RUN_MPS; SLIDE_TICKS];
    let stop = [run, [0.; SLIDE_TICKS]].concat();
    let release = |ticks| [vec![0.; ticks], run.to_vec()].concat();
    let travel_m = SLIDE_TICKS as f32 * STEP_S * RUN_MPS;
    for (name, first, idle, paces, limit, contacts) in [
        ("steady", RUN_MPS, 0, &run[..], 76., 1900),
        // A synthetic start: zero speed at any phase. Play reaches the phases
        // away from rest only while a stop settles, and with speed left over.
        ("zero speed start at any phase", 0., 0, &run, 215., 2100),
        ("rested start", 0., 60, &run, 152., 2000),
        ("stop", RUN_MPS, 0, &stop, 160., 6900),
        ("1 tick release", RUN_MPS, 0, &release(1), 88., 1900),
        ("3 tick release", RUN_MPS, 0, &release(3), 120., 2000),
        ("5 tick release", RUN_MPS, 0, &release(5), 155., 2150),
        ("8 tick release", RUN_MPS, 0, &release(8), 195., 2350),
    ] {
        for grade in GRADES {
            let (total, worst, ticks) = slides(grade, first, idle, paces);
            let mean = total / PHASES as f32 / travel_m;
            let what = format!("{name}, grade {grade}");
            println!(
                "{what}: total {total:.0} mm, mean {mean:.1} mm/m, worst {:.1} mm/m, \
                 {ticks} foot ticks",
                worst / travel_m
            );
            assert!(mean < limit, "{what} slides {mean} mm/m, limit {limit}");
            assert!(ticks > contacts, "{what} stands for {ticks} foot ticks");
        }
    }
}
