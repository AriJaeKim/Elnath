//! Frame-to-frame joint speed of the posed skeleton, at the 60 Hz pose tick.
//! Speed is the shortest arc between two frames. A jump is the change of that
//! angular velocity from one frame to the next, so a one-frame snap shows even
//! when neither frame is fast.
use super::*;

#[path = "ajian_skills_tests.rs"]
mod skills;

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
    // The lower end of each stiff shoe over flat ground, in metres.
    shoes: [f32; 2],
    // Each wrist from its shoulder, in metres.
    hands: [Vec3; 2],
    // Hips and centre of mass from the actor's origin, in metres.
    pelvis: Vec3,
    mass: Vec3,
}

impl Frame {
    fn low(&self) -> f32 {
        self.soles[0].min(self.soles[1])
    }
}

// Joint positions of a bundled avatar in metres, from its file. Its soles are at
// zero.
struct Body {
    hips: [f32; 3],
    spine: [f32; 3],
    head: [f32; 3],
    thigh: [f32; 3],
    shin: [f32; 3],
    foot: [f32; 3],
    arm: [f32; 3],
    elbow: [f32; 3],
    ends: [f32; 2],
}

// Aster. Breeze has the same joints.
const ASTER: Body = Body {
    hips: [0., 0.85, 0.],
    spine: [0., 0.99, 0.],
    head: [0., 1.41, 0.],
    thigh: [0.083, 0.826, 0.],
    shin: [0.083, 0.47, 0.],
    foot: [0.083, 0.096, 0.],
    arm: [0.165, 1.26, 0.],
    elbow: [0.426, 1.26, 0.],
    ends: SHOE_ENDS_M,
};

// Yura, the default player. Her knees and ankles sit behind her hips.
const YURA: Body = Body {
    hips: [0., 0.9276, 0.0084],
    spine: [0., 1.0815, 0.0332],
    head: [0., 1.4184, -0.0059],
    thigh: [0.0897, 0.9195, -0.0012],
    shin: [0.0844, 0.5004, -0.0105],
    foot: [0.0888, 0.0872, -0.0376],
    arm: [0.1154, 1.3009, -0.0292],
    elbow: [0.3353, 1.3009, -0.0292],
    ends: [-0.044, 0.184],
};

const BODIES: [(&str, &Body); 2] = [("Aster", &ASTER), ("Yura", &YURA)];

struct Rig {
    app: App,
    grade: f32,
    actor: Entity,
    root: Entity,
    // Dash pose from tick 0 of a ride until this one.
    dash_ticks: i32,
    // The tick of a ride that asks for a gesture.
    take: Option<(i32, Take)>,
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
            take: None,
        }
    }

    // A rig with the proportions of a bundled avatar.
    fn built(grade: f32, body: &Body) -> Self {
        let mut rig = Self::new(grade);
        let world = rig.app.world_mut();
        let mut skeleton = world.get_mut::<Skeleton>(rig.root).unwrap();
        let mut placed = vec![];
        let mut place = |joint: &mut Joint, sign: f32, [x, y, z]: [f32; 3]| {
            joint.model.translation = Vec3::new(sign * x, y, z);
            joint.rest = joint.model;
            placed.push((joint.entity, joint.rest));
        };
        let skeleton = skeleton.as_mut();
        place(&mut skeleton.hips, 0., body.hips);
        place(&mut skeleton.spine, 0., body.spine);
        place(&mut skeleton.head, 0., body.head);
        for (side, sign) in skeleton.sides.iter_mut().zip([1., -1.]) {
            place(&mut side.thigh, sign, body.thigh);
            place(&mut side.shin, sign, body.shin);
            place(&mut side.foot, sign, body.foot);
            place(&mut side.arm, sign, body.arm);
            place(&mut side.elbow, sign, body.elbow);
            side.ends = body.ends;
        }
        for (entity, rest) in placed {
            *world.get_mut::<Transform>(entity).unwrap() = rest;
        }
        rig
    }

    // Rests the arms where an idle clip holds them. The bind pose spreads them.
    fn hang_arms(&mut self) {
        let world = self.app.world_mut();
        let sides = world.get::<Skeleton>(self.root).unwrap().sides;
        for (side, sign) in sides.iter().zip([1., -1.]) {
            let hang = side.arm.rotated(turn(Vec3::Z, -sign * 1.3));
            world
                .get_mut::<Transform>(side.arm.entity)
                .unwrap()
                .rotation = hang;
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
        let hips = bone(rig.hips).rotation;
        let at = |joint: Joint| joint.model.translation;
        let trunk = hips * bone(rig.spine).rotation;
        let waist = pivot + hips * (at(rig.spine) - at(rig.hips));
        let head = waist + trunk * (at(rig.head) - at(rig.spine));
        // The segment weights of Ajian Motion's `mass_estimate`, without its feet,
        // which this rig has no toes for. The hand is a forearm's third.
        let mut mass = 0.075 * head + 0.47 * 0.55 * pivot;
        let mut hands = [Vec3::ZERO; 2];
        for (side, hand) in rig.sides.iter().zip(&mut hands) {
            let shoulder = waist + trunk * (at(side.arm) - at(rig.spine));
            let upper = trunk * bone(side.arm).rotation;
            let elbow = shoulder + upper * (at(side.elbow) - at(side.arm));
            let reach = Vec3::X * 0.232 * at(side.elbow).x.signum();
            let wrist = elbow + upper * bone(side.elbow).rotation * reach;
            *hand = wrist - shoulder;
            mass += 0.47 * 0.225 * shoulder
                + 0.026 * shoulder.lerp(elbow, 0.43)
                + 0.022 * elbow.lerp(wrist, 0.6);
        }
        let mut shoes = [0.; 2];
        let feet = [0, 1].map(|i| {
            let side = rig.sides[i];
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
            let placed = |local: Vec3| pivot + hips * (local - pivot);
            let turn = knee * bone(side.foot).rotation;
            let sole = ankle + turn * Vec3::NEG_Y * foot.y;
            let ends = side.ends.map(|z| placed(sole + turn * Vec3::Z * z).y);
            shoes[i] = height + ends[0].min(ends[1]);
            let [thigh_at, knee_at, ankle_at] = [
                thigh + pivot - rig.hips.rest.translation,
                ankle - knee * (foot - shin),
                ankle,
            ]
            .map(placed);
            mass += 0.1795
                * (0.66 * thigh_at.lerp(knee_at, 0.42)
                    + 0.27 * knee_at.lerp(ankle_at, 0.43)
                    + 0.07 * ankle_at);
            placed(sole)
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
            shoes,
            hands,
            pelvis: pivot,
            mass,
        }
    }

    // Both posed ankles in the world, for an unturned actor at `pos`.
    fn ankles(&self, pos: Vec3) -> [Vec3; 2] {
        let world = self.app.world();
        let skel = world.get::<Skeleton>(self.root).unwrap();
        let bone = |j: Joint| *world.get::<Transform>(j.entity).unwrap();
        let pivot = bone(skel.hips).translation;
        let hips = bone(skel.hips).rotation;
        skel.sides.map(|side| {
            let [thigh, shin, foot] =
                [side.thigh, side.shin, side.foot].map(|j| j.model.translation);
            let hip = bone(side.thigh).rotation;
            let knee = hip * bone(side.shin).rotation;
            let ankle = thigh + pivot - skel.hips.rest.translation
                + hip * (shin - thigh)
                + knee * (foot - shin);
            pos + pivot + hips * (ankle - pivot)
        })
    }

    // One exact period without repeating its first frame.
    fn cycle(&mut self, speed: f32) -> (Vec<Frame>, f32) {
        self.gait().set_speed(speed);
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
            if let Some((_, take)) = rig.take.filter(|(tick, _)| *tick == now) {
                rig.gait().gestures.ask(take);
            }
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

impl Gait {
    // A steady ride at `speed`.
    fn set_speed(&mut self, speed: f32) {
        (self.speed, self.poise) = (speed, speed);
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

// The generic rig and the default player.
fn rigs(grade: f32) -> [(&'static str, Rig); 2] {
    [
        ("generic", Rig::new(grade)),
        ("Yura", Rig::built(grade, &YURA)),
    ]
}

#[test]
fn stride_loops_have_no_support_change_kink_or_seam() {
    for ((name, speed, legs, body), (avatar, mut rig)) in [
        ("walk", WALK_MPS, (10., 6.), (3., 1.)),
        ("run", RUN_MPS, (17., 13.), (9., 3.)),
    ]
    .into_iter()
    .flat_map(|stride| rigs(0.).map(|rig| (stride, rig)))
    {
        let name = format!("{avatar} {name}");
        let (frames, dt) = rig.cycle(speed);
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
            for (avatar, mut rig) in rigs(grade) {
                let what = format!("{avatar} {speed} m/s, grade {grade}");
                let (frames, dt) = rig.cycle(speed);
                within(&what, peaks(&frames, &LEGS, dt, true), (21., 13.));
                for frame in &frames {
                    let low = frame.low();
                    assert!(low > -0.002, "{what} sole at {low}");
                }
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

// The feet may stop dead. The arms and trunk must not follow them. The arms keep
// the 12 rad/s jump limit of the motion QA session.
#[test]
fn starts_stops_and_releases_never_snap_the_arms_or_trunk() {
    let paces = |speed: f32, held: &dyn Fn(i32) -> bool| {
        let mut worst = [(0_f32, 0_f32); 3];
        for i in 0..PHASES {
            for (_, mut rig) in rigs(0.) {
                rig.gait().phase = TAU * i as f32 / PHASES as f32;
                rig.hang_arms();
                let (frames, _) = rig.ride(0, &[LEVEL], |t| if held(t) { speed } else { 0. });
                let groups: [&[&str]; 3] = [&["arm"], &["elbow"], &["hips", "spine", "head"]];
                for (worst, names) in worst.iter_mut().zip(groups) {
                    let peak = peaks(&frames, names, STEP_S, false);
                    *worst = (worst.0.max(peak.0), worst.1.max(peak.1));
                }
            }
        }
        worst
    };
    let gate = |name: &str, jolt: f32, held: &dyn Fn(i32) -> bool| {
        for speed in [WALK_MPS, RUN_MPS] {
            let [arm, elbow, trunk] = paces(speed, held);
            within(&format!("{name} arm, {speed} m/s"), arm, (11., 12.));
            within(&format!("{name} elbow, {speed} m/s"), elbow, (17., 12.));
            within(&format!("{name} trunk, {speed} m/s"), trunk, (12., jolt));
        }
    };
    // The trunk leans with the acceleration, which a tap or a release turns
    // around within a few ticks. The last limits are for that lean alone.
    gate("start", 3., &|t| t >= 0);
    gate("stop", 7., &|t| t < 0);
    gate("tap", 13., &|t| (0..6).contains(&t));
    for (ticks, jolt) in [(1, 17.), (3, 13.), (5, 13.), (8, 11.), (16, 7.)] {
        gate(&format!("{ticks} tick release"), jolt, &|t| {
            !(0..ticks).contains(&t)
        });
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
fn slides(build: &dyn Fn() -> Rig, first: f32, idle: usize, paces: &[f32]) -> (f32, f32, usize) {
    let mut out = (0., 0_f32, 0);
    for i in 0..PHASES {
        let mut rig = build();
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
// released for 1, 3, 5 and 8 ticks of a run. The last number is the fewest foot
// ticks: a stride that hardly touches the ground would not slide either.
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
            let (total, worst, ticks) = slides(&|| Rig::new(grade), first, idle, paces);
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

// Yura's knees and ankles sit behind her hips. The gait before the coordinated
// stride slid her feet 78.0 mm per metre of a steady run.
#[test]
fn the_default_player_holds_her_feet_in_a_run() {
    let run = [RUN_MPS; SLIDE_TICKS];
    let travel_m = PHASES as f32 * SLIDE_TICKS as f32 * STEP_S * RUN_MPS;
    for grade in GRADES {
        let build = || Rig::built(grade, &YURA);
        let (total, _, ticks) = slides(&build, RUN_MPS, 0, &run);
        let mean = total / travel_m;
        println!("Yura steady, grade {grade}: mean {mean:.1} mm/m, {ticks} foot ticks");
        assert!(
            mean < 40. && ticks > 1900,
            "{mean} mm/m, {ticks} foot ticks"
        );
    }
}

// Pearson correlation.
fn correlation(a: &[f32], b: &[f32]) -> f32 {
    let mean = |x: &[f32]| x.iter().sum::<f32>() / x.len() as f32;
    let (ma, mb) = (mean(a), mean(b));
    let sum = |f: &dyn Fn(f32, f32) -> f32| -> f32 {
        a.iter().zip(b).map(|(a, b)| f(a - ma, b - mb)).sum()
    };
    sum(&|a, b| a * b) / (sum(&|a, _| a * a) * sum(&|_, b| b * b)).sqrt()
}

const STRIDES: [(&str, f32); 4] = [
    ("walk", WALK_MPS),
    ("jog", 3.),
    ("run", 3.8),
    ("sprint", RUN_MPS),
];

// Every stride on every bundled avatar.
fn strides() -> impl Iterator<Item = ((&'static str, f32), (&'static str, &'static Body))> {
    STRIDES
        .into_iter()
        .flat_map(|stride| BODIES.map(|body| (stride, body)))
}

impl Rig {
    // The minimal rig normally samples the arms by hand. Give Bevy the real
    // parent chains so its propagated rotations are an independent observation.
    fn articulate(&mut self) -> [[Entity; 16]; 2] {
        self.app.add_plugins(TransformPlugin);
        let world = self.app.world_mut();
        let ids = hand_pose::spawn_hands(world, self.root);
        let skeleton = world.get::<Skeleton>(self.root).unwrap();
        let (hips, spine, sides) = (skeleton.hips, skeleton.spine, skeleton.sides);
        world.entity_mut(hips.entity).insert(ChildOf(self.root));
        world.entity_mut(spine.entity).insert(ChildOf(hips.entity));
        let joint = |entity| Joint {
            entity,
            model: default(),
            rest: default(),
        };
        for (side, hand) in sides.into_iter().zip(ids) {
            world
                .entity_mut(side.arm.entity)
                .insert(ChildOf(spine.entity));
            world
                .entity_mut(side.elbow.entity)
                .insert(ChildOf(side.arm.entity));
            world.entity_mut(hand[0]).insert(ChildOf(side.elbow.entity));
            for finger in hand[1..].as_chunks::<3>().0 {
                let mut parent = hand[0];
                for &id in finger {
                    world.entity_mut(id).insert(ChildOf(parent));
                    parent = id;
                }
            }
        }
        let hands = hand_pose::Hands::bind(&world.entity(self.root), |id| Some(joint(id)));
        let mut skeleton = world.get_mut::<Skeleton>(self.root).unwrap();
        skeleton.hands = hands;
        for (side, hand) in skeleton.sides.iter_mut().zip(ids) {
            side.wrist = Some(joint(hand[0]));
        }
        ids
    }

    fn hand_tick(&mut self, speed: f32, hands: [[Entity; 16]; 2]) -> [HandFrame; 2] {
        self.gait()
            .advance(Vec3::Z * speed, Vec3::ZERO, 0., 0.004, None);
        self.app.update();
        hands.map(|ids| HandFrame::read(self.app.world(), ids))
    }
}

const PALM_TRAVEL_DEG: f32 = 5.;
const FOLLOW_ERROR_DEG: f32 = 0.1;

struct HandFrame {
    local: [Quat; 16],
    world: [Quat; 16],
}

impl HandFrame {
    fn read(scene: &World, ids: [Entity; 16]) -> Self {
        let local = ids.map(|id| scene.get::<Transform>(id).unwrap().rotation);
        let world = ids.map(|id| scene.get::<GlobalTransform>(id).unwrap().rotation());
        for q in local.iter().chain(&world) {
            assert!(q.is_finite() && q.is_normalized());
        }
        Self { local, world }
    }

    // A single pointing finger can deliberately hold a direction. Only warn
    // when all five bases stay fixed in space while their palm turns.
    fn follow_warning(&self, start: &Self) -> bool {
        angle_deg(self.world[0], start.world[0]) > PALM_TRAVEL_DEG
            && (1..16)
                .step_by(3)
                .all(|base| angle_deg(self.world[base], start.world[base]) <= FOLLOW_ERROR_DEG)
    }
}

// The vector part of the relative rotation resolves small errors even when
// an f32 dot product would round to one.
fn angle_deg(a: Quat, b: Quat) -> f32 {
    let delta = a.inverse() * b;
    (delta * delta.w.signum())
        .to_scaled_axis()
        .length()
        .to_degrees()
}

#[test]
fn articulated_fingers_follow_both_palms_across_24_gaits() {
    let mut cases = 0;
    for ((pace, speed), (name, body)) in strides() {
        for grade in GRADES {
            let mut rig = Rig::built(grade, body);
            let hands = rig.articulate();
            rig.app
                .world_mut()
                .get_mut::<Transform>(rig.actor)
                .unwrap()
                .translation
                .y = AT.z * grade;
            for _ in 0..120 {
                rig.hand_tick(speed, hands);
            }
            let start = rig.hand_tick(speed, hands);
            let mut moved = [false; 2];
            for hand in &start {
                // Every relaxed and fist link bends. A missing binding or a
                // layer frozen at its default must not pass by being constant.
                assert!(
                    hand.local[1..]
                        .iter()
                        .all(|&q| angle_deg(q, Quat::IDENTITY) > 1.)
                );
                let curl = angle_deg(hand.local[2], Quat::IDENTITY);
                assert_eq!(
                    curl > 90.,
                    matches!(pace, "run" | "sprint"),
                    "{pace} {curl}"
                );
            }
            for tick in 1..=120 {
                let now = rig.hand_tick(speed, hands);
                for (side, (hand, first)) in now.iter().zip(&start).enumerate() {
                    let delta = hand.world[0] * first.world[0].inverse();
                    moved[side] |= angle_deg(hand.world[0], first.world[0]) > PALM_TRAVEL_DEG;
                    assert!(
                        !hand.follow_warning(first),
                        "follow: {name} {pace} {grade} {side}"
                    );
                    for link in 1..16 {
                        let dot = hand.local[link].dot(first.local[link]).abs();
                        let error = angle_deg(hand.world[link], delta * first.world[link]);
                        assert!(
                            dot > 0.9999 && error <= FOLLOW_ERROR_DEG,
                            "{name} {pace} {grade} tick {tick} side {side} link {link}: dot {dot}, error {error} deg"
                        );
                    }
                }
            }
            assert_eq!(moved, [true; 2], "{name} {pace} {grade}");
            cases += 1;
        }
    }
    assert_eq!(cases, 24);
}

#[test]
fn follow_warns_on_five_world_fixed_bases_but_allows_a_pointing_index() {
    let mut rig = Rig::built(0., &YURA);
    let hands = rig.articulate();
    for _ in 0..120 {
        rig.hand_tick(WALK_MPS, hands);
    }
    let point = |scene: &mut World, ids: [Entity; 16]| {
        for &id in &ids[2..=3] {
            scene.get_mut::<Transform>(id).unwrap().rotation = Quat::IDENTITY;
        }
    };
    rig.hand_tick(WALK_MPS, hands);
    let scene = rig.app.world_mut();
    for ids in hands {
        point(scene, ids);
    }
    scene.run_schedule(PostUpdate);
    let start = hands.map(|ids| HandFrame::read(scene, ids));
    let mut tested = [false; 2];
    for _ in 0..120 {
        let now = rig.hand_tick(WALK_MPS, hands);
        let scene = rig.app.world_mut();
        for (side, (hand, first)) in now.iter().zip(&start).enumerate() {
            if angle_deg(hand.world[0], first.world[0]) <= PALM_TRAVEL_DEG {
                continue;
            }
            // Counter-rotate one base, then all five, in the actual hierarchy.
            let ids = hands[side];
            point(scene, ids);
            for base in (1..16).step_by(3) {
                scene.get_mut::<Transform>(ids[base]).unwrap().rotation =
                    hand.world[0].inverse() * first.world[base];
                if base == 1 || base == 13 {
                    scene.run_schedule(PostUpdate);
                    let injected = HandFrame::read(scene, ids);
                    for link in 1..=3 {
                        assert!(
                            angle_deg(injected.world[link], first.world[link]) <= FOLLOW_ERROR_DEG
                        );
                    }
                    assert_eq!(
                        injected.follow_warning(first),
                        base == 13,
                        "follow: {side} {base}"
                    );
                }
            }
            tested[side] = true;
        }
    }
    assert_eq!(tested, [true; 2]);
}

#[test]
fn each_arm_swings_against_its_own_leg_and_with_the_other() {
    for ((name, speed), (avatar, body)) in strides() {
        let name = format!("{avatar} {name}");
        let (frames, _) = Rig::built(0., body).cycle(speed);
        let hand = |side: usize| frames.iter().map(|f| f.hands[side].z).collect::<Vec<_>>();
        let foot = |side: usize| frames.iter().map(|f| f.feet[side].z).collect::<Vec<_>>();
        for side in 0..2 {
            let same = correlation(&hand(side), &foot(side));
            let other = correlation(&hand(side), &foot(1 - side));
            println!("{name} arm {side}: own leg {same:.2}, other leg {other:.2}");
            assert!(same < -0.75 && other > 0.75, "{name} {same} {other}");
        }
        let (left, right) = (hand(0), hand(1));
        let half = frames.len() / 2;
        if frames.len() % 2 == 0 {
            for i in 0..half {
                assert!((left[i] - right[i + half]).abs() < 1e-3);
            }
        }
    }
}

// The weight moves over the standing foot by the same distance on both sides.
#[test]
fn the_weight_shifts_evenly_over_each_standing_foot() {
    for ((name, speed), (avatar, body)) in strides() {
        let name = format!("{avatar} {name}");
        let mut rig = Rig::built(0., body);
        rig.gait().set_speed(speed);
        let mut at = |phase: f32| {
            rig.gait().phase = phase;
            rig.frame(0.)
        };
        for i in 0..24 {
            let phase = TAU * i as f32 / 48.;
            let (a, b) = (at(phase), at(phase + PI));
            assert!((a.mass.x + b.mass.x).abs() < 5e-4, "{name} {phase}");
            assert!((a.pelvis.x + b.pelvis.x).abs() < 1e-5);
            assert!((a.pelvis.y - b.pelvis.y).abs() < 1e-4, "{name} {phase}");
            let [a, b] = [&a, &b].map(|f| f.joints[0].1.to_scaled_axis());
            assert!(a.abs_diff_eq(Vec3::new(b.x, -b.y, -b.z), 1e-4), "{a} {b}");
        }
        let [left, right] = [0.25, 0.75].map(|t| at(TAU * t).mass.x);
        println!("{name} weight over each foot: {left:.4} m, {right:.4} m");
        assert!(left > 0.004 && right < -0.004 && left < 0.05);
    }
}

// A walk is highest over its standing leg, and a 3 m/s jog still is. From 3.8 m/s
// a run is lowest there and highest between its steps.
#[test]
fn a_walk_vaults_and_a_run_bounces() {
    for ((name, speed), (avatar, body)) in strides() {
        let name = format!("{avatar} {name}");
        let mut rig = Rig::built(0., body);
        rig.gait().set_speed(speed);
        let mut at = |t: f32| {
            rig.gait().phase = TAU * t;
            rig.frame(0.)
        };
        // Side 0 stands at a quarter of the cycle. Halfway between the steps a
        // walk has both feet down and a run has neither.
        let (stance, between) = (at(0.25), at(0.));
        let rise = between.pelvis.y - stance.pelvis.y;
        println!("{name}: pelvis {rise:.4} m higher between steps");
        if speed == WALK_MPS {
            assert!(rise < -0.01);
        } else if speed > 3.5 {
            assert!((0.005..0.05).contains(&rise));
            assert!(between.low() > 0.005 && stance.low().abs() < 1e-3);
        }
    }
}

// The pelvis turns, tilts and shifts, but a sole on the ground travels straight
// back at the actor's speed, and neither end of the shoe digs into flat ground at
// any point of the stride. Slopes are not measured for that.
#[test]
fn a_turning_pelvis_leaves_the_planted_shoe_alone() {
    const FLAT: std::ops::Range<f32> = 0.25..0.65;
    for grade in GRADES {
        for ((name, speed), (avatar, body)) in strides() {
            let name = format!("{avatar} {name}");
            let mut rig = Rig::built(grade, body);
            let (frames, dt) = rig.cycle(speed);
            let contact = rig.gait().contact();
            let apart = body.foot[0];
            let phase = |i: usize, side: usize| {
                let t = i as f32 / frames.len() as f32 - 0.25 + contact * 0.5;
                (t + side as f32 * 0.5).rem_euclid(1.) / contact
            };
            let (mut slip, mut across, mut buried) = (0_f32, 0_f32, 0_f32);
            for (i, frame) in frames.iter().enumerate() {
                for (side, sign) in [1., -1.].into_iter().enumerate() {
                    across = across.max((frame.feet[side].x - sign * apart).abs());
                    if grade == 0. {
                        buried = buried.max(-frame.shoes[side]);
                    }
                    let next = &frames[(i + 1) % frames.len()];
                    // The part of a stance with the sole flat on the ground.
                    if [i, (i + 1) % frames.len()]
                        .iter()
                        .all(|&i| FLAT.contains(&phase(i, side)))
                    {
                        let moved = next.feet[side].z - frame.feet[side].z + speed * dt;
                        slip = slip.max(moved.abs());
                    }
                }
            }
            println!(
                "{name}, grade {grade}: slip {:.2} mm, across {:.2} mm",
                slip * 1000.,
                across * 1000.
            );
            if grade == 0. {
                println!("{name}: buried {:.2} mm", buried * 1000.);
            }
            assert!(slip < 1.5e-3 && across < 1e-3, "{name} {slip} {across}");
            assert!(buried < 0.001, "{name} {buried}");
        }
    }
}

const TAKES: [Take; 3] = [Take::Wave, Take::Bow, Take::Offer];
const UPPER: [&str; 4] = ["hips", "spine", "head", "arm"];

#[test]
fn a_standing_gesture_moves_the_body_over_planted_soles() {
    let still = Vec3::ZERO;
    for grade in GRADES {
        for (avatar, _) in BODIES {
            for case in 0..5 {
                let body = BODIES.iter().find(|(name, _)| *name == avatar).unwrap().1;
                let mut rig = Rig::built(grade, body);
                rig.hang_arms();
                let tick = |rig: &mut Rig, tea: bool, work: Option<Task>| {
                    rig.gait().tea = tea;
                    rig.gait().advance(still, still, 0., 0.004, work);
                    rig.frame(0.)
                };
                for _ in 0..60 {
                    tick(&mut rig, false, None);
                }
                let rest = tick(&mut rig, false, None);
                if let Some(take) = TAKES.get(case) {
                    rig.gait().gestures.ask(*take);
                }
                // A take ends by itself. A stance is held, then let go.
                let mut frames: Vec<_> = (0..240)
                    .map(|i| {
                        let held = i < 150;
                        let work = (case == 3 && held).then_some(Task::Gather);
                        tick(&mut rig, case == 4 && held, work)
                    })
                    .collect();
                let what = format!("{avatar}, grade {grade}, gesture {case}");
                let mut shifted = 0_f32;
                for frame in &frames {
                    shifted = shifted.max(frame.pelvis.xz().distance(rest.pelvis.xz()));
                    for i in 0..2 {
                        assert!(frame.soles[i] > -0.002, "{what} sinks {:?}", frame.soles);
                        let slid = frame.feet[i].distance(rest.feet[i]);
                        assert!(slid < 0.004, "{what} foot {i} slides {slid}");
                    }
                }
                assert!(shifted > 0.008, "{what} pelvis moves {shifted}");
                let last = frames.last().unwrap();
                for (now, before) in last.joints.iter().zip(&rest.joints) {
                    let left = now.1.angle_between(before.1);
                    assert!(left < 0.002, "{what} leaves {left} in {}", now.0);
                }
                frames.insert(0, rest);
                within(
                    &format!("{what} legs"),
                    peaks(&frames, &LEGS, STEP_S, false),
                    (4., 1.),
                );
                // Work swings its own arm at its own rate.
                let upper = if case == 3 { &UPPER[..3] } else { &UPPER[..] };
                within(
                    &format!("{what} upper body"),
                    peaks(&frames, upper, STEP_S, false),
                    (12., 3.),
                );
            }
        }
    }
}

#[test]
fn moving_jumping_or_dodging_out_of_a_gesture_never_snaps() {
    let hold = &[(0, 0, 60)][..];
    let jump = &[(0, JUMP_QMM, 60)][..];
    for (exit, hops, speed, dash) in [
        ("walk", hold, WALK_MPS, 0),
        ("run", hold, RUN_MPS, 0),
        ("jump", jump, 0., 0),
        ("dodge", hold, RUN_MPS, 12),
    ] {
        for grade in GRADES {
            // The same exit without a gesture shows what the gesture adds.
            let ride = |take: Option<(i32, Take)>| {
                let mut rig = Rig::built(grade, &YURA);
                rig.hang_arms();
                (rig.take, rig.dash_ticks) = (take, dash);
                let (frames, _) = rig.ride(0, hops, |now| if now < 0 { 0. } else { speed });
                assert!(take.is_none() || rig.gait().gestures.playing().is_none());
                frames
            };
            let plain = ride(None);
            let plain_low = plain.iter().map(Frame::low).fold(f32::MAX, f32::min);
            let bare = [&LEGS[..], &UPPER[..]].map(|names| peaks(&plain, names, STEP_S, false));
            let (mut worst, mut low) = ([(0_f32, 0_f32); 2], f32::MAX);
            for take in TAKES {
                for age in (10..=110).step_by(20) {
                    let frames = ride(Some((-age, take)));
                    for (worst, names) in worst.iter_mut().zip([&LEGS[..], &UPPER[..]]) {
                        let peak = peaks(&frames, names, STEP_S, false);
                        *worst = (worst.0.max(peak.0), worst.1.max(peak.1));
                    }
                    low = frames.iter().map(Frame::low).fold(low, f32::min);
                }
            }
            let what = format!("{exit}, grade {grade}");
            println!("{what} bare {bare:?}, sole {low:.4} m beside {plain_low:.4} m");
            // The leg limits of every other ride in this file.
            let legs = if grade == 0. { (22., 16.) } else { (27., 20.) };
            within(&format!("{what} legs"), worst[0], legs);
            within(&format!("{what} upper body"), worst[1], (14., 9.));
            assert!(low > plain_low.min(0.) - 0.002, "{what} sole at {low}");
        }
    }
}

#[test]
fn a_spoken_line_moves_the_speakers_hand_and_releases_it() {
    check_reply_hand(false);
}

#[test]
fn player_acknowledges_a_reply_with_the_free_hand_then_releases_it() {
    check_reply_hand(true);
}

fn check_reply_hand(player: bool) {
    use bevy::ecs::system::RunSystemOnce;
    // Follow the free arm, wrist and index finger one pose tick at a time. An
    // unhappy reply also waves with the right hand, so the left one speaks.
    let posed = |line: &str| {
        let mut rig = Rig::built(0., &YURA);
        let left = rig.articulate()[0];
        rig.hang_arms();
        let world = rig.app.world_mut();
        if player {
            world.entity_mut(rig.actor).insert(Player);
        } else {
            world.entity_mut(rig.actor).insert(Resident { slot: 3 });
        }
        world.init_resource::<Messages<Reply>>();
        world.init_resource::<Messages<crate::sound::Cue>>();
        world.write_message(Reply {
            slot: 3,
            line: line.into(),
            happy: false,
        });
        world.run_system_once(react).unwrap();
        let side = world.get::<Skeleton>(rig.root).unwrap().sides[0];
        (0..420)
            .map(|_| {
                rig.gait().advance(Vec3::ZERO, Vec3::ZERO, 0., STEP_S, None);
                rig.app.update();
                [side.arm.entity, side.elbow.entity, left[0], left[2]].map(|joint| {
                    let bone = rig.app.world().get::<Transform>(joint);
                    bone.unwrap().rotation
                })
            })
            .collect::<Vec<_>>()
    };
    let silent = posed("");
    let spoken = posed("What lies beyond the ridge, past the old mill?");
    let apart = |tick: usize| {
        [0, 1]
            .map(|joint| silent[tick][joint].angle_between(spoken[tick][joint]))
            .into_iter()
            .fold(0., f32::max)
    };
    for joint in [2, 3] {
        let delta = |tick: usize| silent[tick][joint].angle_between(spoken[tick][joint]);
        let peak = (0..420).map(delta).fold(0., f32::max);
        eprintln!("reply player={player} joint={joint} peak {peak:.6} rad");
        assert!(peak > 0.05 && delta(0) < 1e-3 && delta(419) < 1e-3);
    }
    let peak = (0..420).map(apart).fold(0., f32::max);
    eprintln!(
        "reply player={player} peak {peak:.6} rad, final {:.6} rad",
        apart(419)
    );
    if player {
        assert!(apart(60) < 1e-3);
    }
    assert!(peak > 0.4, "{peak}");
    assert!(apart(0) < 0.05 && apart(419) < 1e-3, "{}", apart(419));
    for tick in 1..420 {
        let step = (apart(tick) - apart(tick - 1)).abs();
        assert!(step < 0.15, "tick {tick} {step}");
    }
}

#[test]
fn a_gesture_adds_no_allocations_to_the_pose_tick() {
    let mut rig = Rig::built(0., &YURA);
    let still = Vec3::ZERO;
    let used = |rig: &mut Rig, count: usize| {
        crate::heap::allocs(|| {
            for _ in 0..count {
                rig.gait().advance(still, still, 0., 0.004, None);
                rig.app.update();
            }
        })
    };
    // The first gesture grows the list of saved bones once.
    rig.gait().gestures.ask(Take::Offer);
    used(&mut rig, 240);
    let idle = used(&mut rig, 100);
    rig.gait().gestures.ask(Take::Offer);
    let posed = used(&mut rig, 100);
    assert!(rig.gait().gestures.playing().is_some());
    println!("100 updates: idle {idle}, gesture {posed}");
    // Bevy's own count varies by a few. One allocation per update would add 100.
    assert!(posed < idle + 50, "gesture {posed}, idle {idle}");
    rig.gait().gestures.ask(Take::Wave);
    let gait = rig.gait();
    assert_eq!(
        crate::heap::allocs(|| {
            for _ in 0..300 {
                gait.advance(still, still, 0., 0.004, None);
                std::hint::black_box(gait.gestures.sample(Legs::default()));
            }
        }),
        0
    );
}

#[test]
fn steady_walk_world_space_pinning_keeps_foot_slide_under_5mm_per_m() {
    for (label, grade, body) in [
        ("Aster flat", 0., &ASTER),
        ("Yura flat", 0., &YURA),
        ("Yura 15deg uphill", 15_f32.to_radians().tan(), &YURA),
    ] {
        let mut rig = Rig::built(grade, body);
        // Expand terrain so a 3+ m walk stays inside the grid.
        {
            let mut ground = crate::HeightMap::new(16, 16, 1.);
            for (i, h) in ground.data_mut().iter_mut().enumerate() {
                *h = (i / 16) as f32 * grade;
            }
            rig.app.world_mut().resource_mut::<Valley>().ground = ground;
        }
        let mut pos = Vec3::new(4., 0., 2.);
        let v = Vec3::Z * WALK_MPS;
        rig.gait().set_speed(WALK_MPS);

        let step_world = |rig: &mut Rig, pos: &mut Vec3| -> ([Vec3; 2], [f32; 2]) {
            pos.z += WALK_MPS * STEP_S;
            let floor = rig.app.world().resource::<Valley>().point(pos.xz()).y;
            pos.y = floor;
            rig.gait().advance(v, Vec3::ZERO, 0., 0.004, None);
            rig.app
                .world_mut()
                .get_mut::<Transform>(rig.actor)
                .unwrap()
                .translation = *pos;
            rig.app.update();
            let world = rig.app.world();
            let valley = world.resource::<Valley>();
            let skel = world.get::<Skeleton>(rig.root).unwrap();
            let bone = |j: Joint| *world.get::<Transform>(j.entity).unwrap();
            let pivot = bone(skel.hips).translation;
            let hips = bone(skel.hips).rotation;
            let slope_cos = 1. / grade.hypot(1.);
            let mut soles = [Vec3::ZERO; 2];
            let mut shoe_clearances = [0_f32; 2];
            for i in 0..2 {
                let side = skel.sides[i];
                let [thigh, shin, foot] =
                    [side.thigh, side.shin, side.foot].map(|j| j.model.translation);
                let hip = bone(side.thigh).rotation;
                let knee = hip * bone(side.shin).rotation;
                let ankle = thigh + pivot - skel.hips.rest.translation
                    + hip * (shin - thigh)
                    + knee * (foot - shin);
                let turn = knee * bone(side.foot).rotation;
                let sole_base = ankle + turn * Vec3::NEG_Y * foot.y;
                let world_pt = |local: Vec3| *pos + pivot + hips * (local - pivot);
                let sole_w = world_pt(sole_base);
                let heel_w = world_pt(sole_base + turn * Vec3::Z * side.ends[0]);
                let toe_w = world_pt(sole_base + turn * Vec3::Z * side.ends[1]);
                let clear = |p: Vec3| (p.y - valley.point(p.xz()).y) * slope_cos;
                soles[i] = sole_w;
                shoe_clearances[i] = clear(sole_w).min(clear(heel_w)).min(clear(toe_w));
            }
            (soles, shoe_clearances)
        };

        // Settle for one stride before measuring.
        let mut prev_world = [Vec3::ZERO; 2];
        let mut prev_stance = [false; 2];
        for _ in 0..60 {
            (prev_world, _) = step_world(&mut rig, &mut pos);
            let s = rig.gait().stance();
            prev_stance = [s[0] >= 1. - PIN_SWING_EPS, s[1] >= 1. - PIN_SWING_EPS];
        }
        let start_z = pos.z;
        let (mut total_slide_m, mut contact_ticks, mut stance_pair_ticks) =
            (0_f32, 0_usize, 0_usize);
        let slope_cos = 1. / grade.hypot(1.);
        for _ in 0..120 {
            let (cur_world, cur_shoe_clear) = step_world(&mut rig, &mut pos);
            let s = rig.gait().stance();
            let cur_stance = [s[0] >= 1. - PIN_SWING_EPS, s[1] >= 1. - PIN_SWING_EPS];
            let ground_prev = [0, 1].map(|i| {
                rig.app
                    .world()
                    .resource::<Valley>()
                    .point(prev_world[i].xz())
                    .y
            });
            let ground_cur = [0, 1].map(|i| {
                rig.app
                    .world()
                    .resource::<Valley>()
                    .point(cur_world[i].xz())
                    .y
            });
            for i in 0..2 {
                // Derive physical contact independently from sole geometry + gait
                // stance phase (never from FootPinState's internal lock flag).
                let c_prev = (prev_world[i].y - ground_prev[i]) * slope_cos;
                let c_cur = (cur_world[i].y - ground_cur[i]) * slope_cos;
                let in_stance_pair = prev_stance[i] && cur_stance[i];
                if in_stance_pair {
                    stance_pair_ticks += 1;
                    assert!(
                        cur_shoe_clear[i].abs() < CONTACT_M,
                        "{label}: stance foot {i} shoe lost ground contact ({:.4} m)",
                        cur_shoe_clear[i]
                    );
                }
                let flat_contact = c_prev < CONTACT_M && c_cur < CONTACT_M;
                if flat_contact && (prev_stance[i] || cur_stance[i]) {
                    let slip = (cur_world[i] - prev_world[i]).xz().length();
                    assert!(slip.is_finite());
                    total_slide_m += slip;
                    contact_ticks += 1;
                }
            }
            prev_world = cur_world;
            prev_stance = cur_stance;
        }
        let traveled_m = pos.z - start_z;
        let slide_mm_per_m = (total_slide_m / traveled_m) * 1000.;
        println!(
            "{label}: traveled {traveled_m:.2} m, slide {slide_mm_per_m:.2} mm/m over {contact_ticks} contacting foot ticks ({stance_pair_ticks} stance pairs)"
        );
        assert!(
            contact_ticks > 80 && stance_pair_ticks > 80,
            "{label}: too few contacts {contact_ticks} (stance pairs {stance_pair_ticks})"
        );
        assert!(
            slide_mm_per_m <= 5.0,
            "{label}: steady walk slide {slide_mm_per_m:.2} mm/m exceeded 5.0 mm/m"
        );
    }
}

#[test]
fn high_refresh_render_frames_preserve_pins_and_advance_release_with_dt() {
    use std::time::Duration;

    for render_hz in [120.0_f32, 144.0_f32] {
        let mut rig = Rig::built(0., &YURA);
        {
            let mut ground = crate::HeightMap::new(16, 16, 1.);
            ground.data_mut().fill(0.);
            rig.app.world_mut().resource_mut::<Valley>().ground = ground;
        }
        rig.app.insert_resource(Time::<()>::default());

        let mut pos = Vec3::new(4., 0., 2.);
        let v = Vec3::Z * WALK_MPS;
        rig.gait().set_speed(WALK_MPS);
        rig.app
            .world_mut()
            .get_mut::<Transform>(rig.actor)
            .unwrap()
            .translation = pos;

        let render_dt = 1. / render_hz;
        let mut fixed_accum = 0_f32;
        let mut prev_locked = [false; 2];
        let mut dup_preserved_locks = 0_usize;
        let mut max_release_frames = 0_usize;
        let mut cur_release_frames = [0_usize; 2];

        // Run ~2.5 seconds of real time at 120 / 144 Hz against 60 Hz sim.
        let total_frames = (2.5 * render_hz).round() as usize;
        for frame_idx in 0..total_frames {
            rig.app
                .world_mut()
                .resource_mut::<Time>()
                .advance_by(Duration::from_secs_f32(render_dt));
            fixed_accum += render_dt;
            let mut sim_stepped = false;
            while fixed_accum >= STEP_S - 1e-6 {
                fixed_accum -= STEP_S;
                pos.z += WALK_MPS * STEP_S;
                rig.gait().advance(v, Vec3::ZERO, 0., 0.004, None);
                rig.app
                    .world_mut()
                    .get_mut::<Transform>(rig.actor)
                    .unwrap()
                    .translation = pos;
                sim_stepped = true;
            }
            rig.app.update();

            let world = rig.app.world();
            let skel = world.get::<Skeleton>(rig.root).unwrap();
            let locked = [skel.pins.is_locked(0), skel.pins.is_locked(1)];
            let releasing = [skel.pins.is_releasing(0), skel.pins.is_releasing(1)];

            if frame_idx > 20 && !sim_stepped {
                // On duplicate render frames (unchanged actor position & phase),
                // every previously locked foot pin MUST remain locked.
                for i in 0..2 {
                    if prev_locked[i] {
                        assert!(
                            locked[i],
                            "{render_hz} Hz frame {frame_idx}: duplicate render frame cleared pin {i}"
                        );
                        dup_preserved_locks += 1;
                    }
                }
            }
            for i in 0..2 {
                if releasing[i] {
                    cur_release_frames[i] += 1;
                    max_release_frames = max_release_frames.max(cur_release_frames[i]);
                } else {
                    cur_release_frames[i] = 0;
                }
            }
            prev_locked = locked;
        }

        assert!(
            dup_preserved_locks > 60,
            "{render_hz} Hz: expected >60 preserved duplicate-frame pin locks, got {dup_preserved_locks}"
        );
        // 80 ms release at 120 Hz takes ~9-10 frames, at 144 Hz ~11-12 frames
        // (hardcoding STEP_S would finish in <= 5 frames).
        let expected_min_frames = ((0.08 * render_hz) as usize).saturating_sub(2);
        assert!(
            max_release_frames >= expected_min_frames,
            "{render_hz} Hz: release lasted only {max_release_frames} frames (expected >= {expected_min_frames})"
        );
    }
}

#[test]
fn stance_to_swing_liftoff_keeps_posed_ankle_continuous() {
    let mut rig = Rig::built(0., &YURA);
    {
        let mut ground = crate::HeightMap::new(16, 16, 1.);
        ground.data_mut().fill(0.);
        rig.app.world_mut().resource_mut::<Valley>().ground = ground;
    }
    let mut pos = Vec3::new(4., 0., 2.);
    let v = Vec3::Z * WALK_MPS;
    rig.gait().set_speed(WALK_MPS);

    let step_pose = |rig: &mut Rig, pos: &mut Vec3| -> ([Vec3; 2], [bool; 2], [bool; 2]) {
        // Walk slightly slower than nominal stride speed so the world-space pin
        // holds a meaningful non-zero horizontal offset right up to liftoff.
        pos.z += 0.85 * WALK_MPS * STEP_S;
        rig.gait().advance(v, Vec3::ZERO, 0., 0.004, None);
        rig.app
            .world_mut()
            .get_mut::<Transform>(rig.actor)
            .unwrap()
            .translation = *pos;
        rig.app.update();
        let ankles = rig.ankles(*pos);
        let skel = rig.app.world().get::<Skeleton>(rig.root).unwrap();
        let locked = [skel.pins.is_locked(0), skel.pins.is_locked(1)];
        let releasing = [skel.pins.is_releasing(0), skel.pins.is_releasing(1)];
        (ankles, locked, releasing)
    };

    // Settle for one stride.
    for _ in 0..40 {
        let _ = step_pose(&mut rig, &mut pos);
    }

    let mut history_ankles = Vec::new();
    let mut history_locked = Vec::new();
    let mut history_releasing = Vec::new();
    for _ in 0..100 {
        let (a, l, r) = step_pose(&mut rig, &mut pos);
        history_ankles.push(a);
        history_locked.push(l);
        history_releasing.push(r);
    }

    let mut liftoffs_checked = 0_usize;
    for t in 2..history_ankles.len() - 2 {
        for side in 0..2 {
            if history_locked[t - 1][side] && !history_locked[t][side] {
                assert!(
                    history_releasing[t][side],
                    "foot {side} first swing frame t={t} did not enter releasing state"
                );
                let step_before =
                    (history_ankles[t - 1][side] - history_ankles[t - 2][side]).length();
                let step_liftoff = (history_ankles[t][side] - history_ankles[t - 1][side]).length();
                let step_next = (history_ankles[t + 1][side] - history_ankles[t][side]).length();
                let d0 = (history_ankles[t][side] - history_ankles[t - 1][side]).xz();
                let d1 = (history_ankles[t + 1][side] - history_ankles[t][side]).xz();
                let xz_accel = (d1 - d0).length();
                assert!(
                    step_liftoff < 0.035,
                    "foot {side} liftoff t={t} ankle popped {step_liftoff:.4} m (prev {step_before:.4} m, next {step_next:.4} m)"
                );
                assert!(
                    xz_accel < 0.035,
                    "foot {side} liftoff t={t} ankle reversed/popped: d0={d0:?} d1={d1:?} accel={xz_accel:.4} m"
                );
                liftoffs_checked += 1;
            }
        }
    }
    assert!(
        liftoffs_checked >= 2,
        "expected >=2 stance->swing liftoffs, checked {liftoffs_checked}"
    );
}

#[test]
fn release_expiry_fades_foot_ik_and_the_posed_ankle_to_nothing() {
    use std::time::Duration;

    const RENDER_S: f32 = 1. / 144.;
    let grade = 15_f32.to_radians().tan();
    for (label, grade) in [("flat", 0.), ("uphill", grade), ("downhill", -grade)] {
        for side in 0..2 {
            let mut rig = Rig::built(grade, &YURA);
            {
                let mut ground = crate::HeightMap::new(16, 16, 1.);
                for (i, h) in ground.data_mut().iter_mut().enumerate() {
                    *h = (i / 16) as f32 * grade;
                }
                rig.app.world_mut().resource_mut::<Valley>().ground = ground;
            }
            rig.app.insert_resource(Time::<()>::default());
            rig.gait().set_speed(WALK_MPS);
            let mut pos = Vec3::new(4., 0., 2.);
            let render = |rig: &mut Rig, pos: Vec3, dt: f32| {
                let world = rig.app.world_mut();
                world
                    .resource_mut::<Time>()
                    .advance_by(Duration::from_secs_f32(dt));
                world.get_mut::<Transform>(rig.actor).unwrap().translation = pos;
                rig.app.update();
                let pins = rig.app.world().get::<Skeleton>(rig.root).unwrap().pins;
                (
                    rig.ankles(pos)[side],
                    pins.ik_weights[side],
                    pins.is_locked(side),
                    pins.is_releasing(side),
                )
            };
            // Walk slower than the stride, so the pin holds an offset at liftoff.
            let mut was_locked = false;
            let mut lifted = None;
            for tick in 0..200 {
                pos.z += 0.85 * WALK_MPS * STEP_S;
                pos.y = rig.app.world().resource::<Valley>().point(pos.xz()).y;
                rig.gait()
                    .advance(Vec3::Z * WALK_MPS, Vec3::ZERO, 0., 0.004, None);
                let (ankle, weight, locked, releasing) = render(&mut rig, pos, STEP_S);
                if tick > 40 && was_locked && !locked {
                    assert!(releasing);
                    lifted = Some((ankle, weight));
                    break;
                }
                was_locked = locked;
            }
            // Hold the simulation on the first swing frame. The swing no longer
            // fades the solver, so only the release can.
            let (mut ankle, mut weight) = lifted.expect("the foot never lifted");
            assert!(weight > 0.3, "{label} foot {side}: liftoff weight {weight}");
            let mut elapsed = STEP_S;
            let start = ankle;
            let (mut last_active, mut max_step, mut expiry_step) = (weight, 0_f32, None);
            for _ in 0..20 {
                let (next_ankle, next_weight, locked, releasing) = render(&mut rig, pos, RENDER_S);
                elapsed += RENDER_S;
                let step = (next_ankle - ankle).length();
                assert!(!locked);
                assert!(
                    next_weight <= weight && weight - next_weight < 0.18,
                    "{label} foot {side} at {elapsed:.4} s: weight {weight} to {next_weight}"
                );
                max_step = max_step.max(step);
                if releasing {
                    last_active = next_weight;
                } else {
                    assert!(elapsed >= PIN_UNPIN_S - 1e-4);
                    assert_eq!(next_weight, 0.);
                    expiry_step.get_or_insert(step);
                }
                (ankle, weight) = (next_ankle, next_weight);
            }
            let expiry_step = expiry_step.expect("the release never expired");
            let travel = (ankle - start).length();
            println!(
                "{label} foot {side}: last active weight {last_active:.5}, ankle travel {:.2} mm, step {:.2} mm at most, {:.4} mm at expiry",
                travel * 1000.,
                max_step * 1000.,
                expiry_step * 1000.
            );
            assert!(last_active < 0.02, "{label} foot {side}: {last_active}");
            // A share of the whole travel, which a snap would cover in one frame.
            assert!(
                travel > 0.01 && max_step < 0.25 * travel,
                "{label} foot {side}: step {max_step} m of {travel} m"
            );
            assert!(expiry_step < 0.0005, "{label} foot {side}: {expiry_step} m");
        }
    }
}

#[test]
fn a_live_use_skill_drives_the_player_arm_through_solo_sampling() {
    use elnath_sim::{Atlas, MM_PER_TICK, PRIMITIVE_LIGHT_STRIKE, RegionIntent};
    let mut atlas = Atlas::new(crate::REGION.seed, 1, elnath_worldgen::generate).unwrap();
    let idle = RegionIntent::Move([0; 3]);
    atlas.step(&[idle]).unwrap();
    atlas.enable_living();
    let sim = atlas.region([0, 0]).unwrap();
    let clearing = sim.training_clearing().unwrap();
    for _ in 0..2000 {
        let at = atlas.region([0, 0]).unwrap().actor(0).unwrap();
        let delta = Vec2::new(
            (clearing.0[0] - at.0[0]) as f32,
            (clearing.0[2] - at.0[2]) as f32,
        );
        if delta.length() <= 100. {
            break;
        }
        let step = delta.clamp_length_max(MM_PER_TICK as f32);
        atlas
            .step(&[RegionIntent::Move([step.x as i16, 0, step.y as i16])])
            .unwrap();
    }
    atlas
        .step(&[RegionIntent::UseSkill {
            skill: PRIMITIVE_LIGHT_STRIKE,
            target: None,
            aim: [0, 1000],
        }])
        .unwrap();
    for _ in 0..12 {
        atlas.step(&[idle]).unwrap();
    }
    let journal = crate::RegionJournal::new(atlas);
    assert_eq!(
        journal.sim().fighter(0).unwrap().action,
        CombatActionState::Active
    );
    let mut rig = Rig::built(0., &YURA);
    rig.hang_arms();
    let rest = rig.frame(0.);
    let motion = || crate::live::Motion {
        current: AT,
        previous: AT,
        facing: None,
    };
    let world = rig.app.world_mut();
    world.entity_mut(rig.actor).insert((Player, motion()));
    let other = world
        .spawn((Transform::from_translation(AT), motion()))
        .id();
    let [resident, ..] = test_rig(world, other);
    rig.app
        .insert_resource(journal)
        .add_systems(Update, crate::secondary::solo.before(pose));
    let first = rig.frame(0.);
    let second = rig.frame(0.);
    let hit = rig.frame(0.);
    let distance = |frame: &Frame| frame.hands[1].distance(rest.hands[1]);
    assert!(distance(&first) > 0. && distance(&first) < distance(&second));
    assert!(distance(&second) < distance(&hit) && hit.hands[1].z > 0.25);
    assert_eq!(
        rig.app
            .world()
            .get::<Response>(resident)
            .unwrap()
            .gait
            .combat
            .weight(),
        0.
    );
}

fn guarding_snapshot() -> crate::online::Snapshot {
    use crate::online::Snapshot;
    use elnath_net::{OwnerState, Who};
    let mut atlas =
        elnath_sim::Atlas::new(crate::REGION.seed, 1, elnath_worldgen::generate).unwrap();
    atlas
        .step(&[elnath_sim::RegionIntent::Move([0; 3])])
        .unwrap();
    let body = atlas.region([0, 0]).unwrap().actor_body(0).unwrap();
    let mut owner = OwnerState {
        slot: 0,
        body,
        seq: 0,
        remaining: 0,
        region: Some(crate::REGION),
        inventory: default(),
        expedition: None,
        skills: default(),
        disciplines: default(),
        boosts: default(),
        commissions: vec![],
        material: elnath_core::ItemKind::Clay,
        work_ticks: [60, 120],
        met: vec![],
        task: None,
        rejected: None,
        mastery: default(),
        board: default(),
        world_id: default(),
        world_generation: 0,
        plot_sites: vec![],
        help: None,
    };
    owner.mastery.fighter.action = CombatActionState::Guard {
        facing: [0, 1000],
        guard_ticks: 3,
    };
    let remote = Who::Actor(1);
    Snapshot {
        region: crate::REGION,
        tick: atlas.tick(),
        world_generation: 0,
        bridge: atlas.bridge(),
        me: body.position,
        action: default(),
        actions: default(),
        owner,
        poses: [(remote, body.position)].into(),
    }
}

#[test]
fn replicated_guard_only_advances_on_new_owner_ticks() {
    use crate::online::Snapshot;
    let snapshot = guarding_snapshot();
    let remote = elnath_net::Who::Actor(1);
    let mut rig = Rig::built(0., &YURA);
    rig.hang_arms();
    let world = rig.app.world_mut();
    world.entity_mut(rig.actor).insert(Player);
    let other = world.spawn((Transform::from_translation(AT), remote)).id();
    let [other_root, ..] = test_rig(world, other);
    rig.app
        .insert_resource(snapshot)
        .add_systems(Update, crate::secondary::replicated.before(pose));
    let initial = rig.frame(0.);
    rig.app.world_mut().resource_mut::<Snapshot>().tick += 3;
    let guard = rig.frame(0.);
    assert!(guard.hands[0].distance(initial.hands[0]) > 0.1);
    assert_eq!(guard.hands, rig.frame(0.).hands);
    assert_eq!(
        rig.app
            .world()
            .get::<Response>(other_root)
            .unwrap()
            .gait
            .combat
            .weight(),
        0.
    );
}

#[test]
fn replicated_guard_changes_phase_only_on_arrival_after_six_or_twelve_ticks() {
    use crate::online::Snapshot;
    let mut snapshot = guarding_snapshot();
    let guard = snapshot.owner.mastery.fighter.action;
    snapshot.owner.mastery.fighter.action = CombatActionState::Neutral;
    for gap in [6, 12] {
        let mut rig = Rig::built(0., &YURA);
        rig.hang_arms();
        rig.app
            .insert_resource(snapshot.clone())
            .add_systems(Update, crate::secondary::replicated.before(pose));
        let rest = rig.frame(0.);
        let mut expected = CombatPose::default();
        for (old, new) in [
            (CombatActionState::Neutral, guard),
            (guard, CombatActionState::Neutral),
        ] {
            {
                let mut packet = rig.app.world_mut().resource_mut::<Snapshot>();
                packet.tick += gap;
                packet.owner.mastery.fighter.action = new;
            }
            for _ in 1..gap {
                expected.advance(old);
            }
            expected.advance(new);
            let arrival = rig.frame(0.);
            let weight = rig.gait().combat.weights[2];
            assert_eq!(weight, expected.weights[2]);
            if new == guard {
                assert!((0.1..0.2).contains(&weight), "gap {gap}: {weight}");
                assert_ne!(arrival.hands, rest.hands);
            }
            assert_eq!(arrival.hands, rig.frame(0.).hands);
        }
    }
}

/// Our own rig and another player's, posed from one snapshot.
fn replicated_pair() -> (Rig, Entity) {
    let mut snapshot = guarding_snapshot();
    snapshot.owner.mastery.fighter.action = CombatActionState::Neutral;
    let mut rig = Rig::built(0., &YURA);
    rig.hang_arms();
    let world = rig.app.world_mut();
    world.entity_mut(rig.actor).insert(Player);
    let who = elnath_net::Who::Actor(1);
    let other = world.spawn((Transform::from_translation(AT), who)).id();
    let [other_root, ..] = test_rig(world, other);
    rig.app
        .insert_resource(snapshot)
        .add_systems(Update, crate::secondary::replicated.before(pose));
    rig.app.update();
    (rig, other_root)
}

/// One packet, a tick on, that shows `kind` for both players.
fn show(world: &mut World, kind: elnath_sim::ActionKind, seq: u8) {
    use elnath_net::Who;
    let mut packet = world.resource_mut::<crate::online::Snapshot>();
    let action = elnath_sim::ActorAction {
        kind,
        seq,
        ..default()
    };
    packet.tick += 1;
    packet.action = action;
    for slot in [0, 1] {
        packet.actions.insert(Who::Actor(slot), action);
    }
}

fn rotations(world: &World, root: Entity) -> [Quat; 7] {
    let rig = world.get::<Skeleton>(root).unwrap();
    let [left, right] = &rig.sides;
    [
        rig.hips,
        rig.spine,
        rig.head,
        left.arm,
        left.elbow,
        right.arm,
        right.elbow,
    ]
    .map(|joint| world.get::<Transform>(joint.entity).unwrap().rotation)
}

#[test]
fn replicated_actions_pose_both_players_and_return_to_neutral() {
    use elnath_sim::{ActionKind::*, StrikeWeight::*};
    let (mut rig, other) = replicated_pair();
    let roots = [rig.root, other];
    // The same two players, who never fight.
    let (mut calm, calm_other) = replicated_pair();
    let calm_roots = [calm.root, calm_other];
    let mut seq = 0;
    let mut poses = vec![];
    for kind in [
        Startup(Light),
        Active(Heavy),
        Recovery,
        Guard,
        Dodge,
        Flinch,
        GuardBroken,
        Staggered,
    ] {
        seq += 1;
        let mut moved = [0.; 2];
        let mut held = [Quat::IDENTITY; 7];
        let apart = |rig: &Rig, calm: &Rig| {
            [0, 1].map(|i| {
                let posed = rotations(rig.app.world(), roots[i]);
                let still = rotations(calm.app.world(), calm_roots[i]);
                (posed.iter().zip(still))
                    .map(|(a, b)| a.angle_between(b))
                    .fold(0., f32::max)
            })
        };
        for (shown, ticks) in [(kind, 12), (Neutral, 90)] {
            for _ in 0..ticks {
                show(rig.app.world_mut(), shown, seq);
                rig.app.update();
                show(calm.app.world_mut(), Neutral, 0);
                calm.app.update();
                let world = rig.app.world();
                for root in roots {
                    let pose = rotations(world, root);
                    assert!(pose.iter().all(|q| q.is_finite() && q.is_normalized()));
                }
            }
            if shown == kind {
                moved = apart(&rig, &calm);
                held = rotations(rig.app.world(), other);
            }
        }
        let back = apart(&rig, &calm);
        for (i, root) in roots.into_iter().enumerate() {
            let gait = &rig.app.world().get::<Response>(root).unwrap().gait;
            assert!(!gait.dodging && !gait.dashing);
            // Our own strikes come from the private fighter view, which this
            // snapshot leaves neutral. A dodge and a flinch have no such view.
            let public = i == 1 || matches!(kind, Dodge | Flinch);
            // Recovery held this long has nearly faded out.
            if public && kind != Recovery {
                assert!(moved[i] > 0.1, "{kind:?} {i}: {}", moved[i]);
            }
            assert!(back[i] < 0.01, "{kind:?} {i}: {}", back[i]);
        }
        poses.push(held);
    }
    // A flinch is the stagger's recoil.
    for (flinch, stagger) in poses[5].iter().zip(&poses[7]) {
        assert!(flinch.angle_between(*stagger) < 0.01);
    }
}

#[test]
fn a_replicated_dodge_bursts_once_for_each_new_dodge() {
    use elnath_sim::{ActionKind::*, DODGE_RECOVERY_TICKS, DODGE_TICKS};
    let (mut rig, other) = replicated_pair();
    let state = |rig: &Rig| {
        [rig.root, other].map(|root| {
            let gait = &rig.app.world().get::<Response>(root).unwrap().gait;
            (gait.dodging, gait.dashing)
        })
    };
    // The second starts on the tick after the first ends.
    for seq in [1, 2] {
        for tick in 0..DODGE_TICKS + DODGE_RECOVERY_TICKS {
            show(rig.app.world_mut(), Dodge, seq);
            rig.app.update();
            assert_eq!(state(&rig), [(true, tick < DODGE_TICKS); 2], "{seq} {tick}");
        }
    }
    show(rig.app.world_mut(), Neutral, 3);
    rig.app.update();
    assert_eq!(state(&rig), [(false, false); 2]);

    // First seen part way through: no packet says how far, so no burst.
    for root in [rig.root, other] {
        *rig.app.world_mut().get_mut::<Response>(root).unwrap() = default();
    }
    for _ in 0..2 {
        show(rig.app.world_mut(), Dodge, 4);
        rig.app.update();
    }
    assert_eq!(state(&rig), [(true, false); 2]);
}

#[test]
fn posing_replicated_actions_never_allocates() {
    use bevy::ecs::system::IntoSystem;
    use elnath_sim::{ActionKind::*, StrikeWeight::*};
    let (mut rig, _) = replicated_pair();
    let world = rig.app.world_mut();
    let mut restore = IntoSystem::into_system(restore_clip);
    let mut drive = IntoSystem::into_system(crate::secondary::replicated);
    let mut draw = IntoSystem::into_system(pose);
    restore.initialize(world);
    drive.initialize(world);
    draw.initialize(world);
    let kinds = [
        Startup(Light),
        Active(Light),
        Recovery,
        Guard,
        Dodge,
        Flinch,
        Staggered,
        Neutral,
    ];
    let mut run = |world: &mut World| {
        for (seq, kind) in (0..).zip(kinds) {
            for _ in 0..8 {
                show(world, kind, seq);
                restore.run((), world).unwrap();
                drive.run((), world).unwrap();
                draw.run((), world).unwrap();
            }
        }
    };
    run(world);
    assert_eq!(crate::heap::allocs(|| run(world)), 0);
}

#[test]
fn walking_backward_keeps_the_guard_facing_forward_in_world_space() {
    let mut rig = Rig::built(0., &YURA);
    rig.hang_arms();
    let backward = Quat::from_rotation_y(PI);
    rig.app
        .world_mut()
        .get_mut::<Transform>(rig.actor)
        .unwrap()
        .rotation = backward;
    let guard = CombatActionState::Guard {
        facing: [0, 1000],
        guard_ticks: 1,
    };
    let mut visible = Vec3::NEG_Z;
    for tick in 0..24 {
        rig.gait()
            .advance(Vec3::NEG_Z * WALK_MPS, Vec3::ZERO, 0., 0., None);
        rig.gait().combat_tick(guard);
        let frame = rig.frame(0.);
        let next = backward * frame.joints[0].1 * Vec3::Z;
        assert!(next.angle_between(visible) < 0.9);
        visible = next;
        if tick >= 12 {
            assert!(visible.z > 0.95);
            assert!(frame.hands.iter().all(|hand| (backward * *hand).z > 0.2));
        }
    }
    for _ in 0..20 {
        rig.gait().combat_tick(CombatActionState::Neutral);
    }
    assert!((backward * rig.frame(0.).joints[0].1 * Vec3::Z).z < -0.95);
}

#[test]
fn a_partly_raised_guard_keeps_its_way_round_as_the_actor_turns_behind_it() {
    let guard = CombatActionState::Guard {
        facing: [0, 1000],
        guard_ticks: 1,
    };
    for (raised, sign) in [(true, 1.), (true, -1.), (false, 1.), (false, -1.)] {
        let mut rig = Rig::built(0., &YURA);
        rig.hang_arms();
        if !raised {
            for _ in 0..30 {
                rig.gait().combat_tick(guard);
            }
        }
        // The heading passes the point opposite the guard on the third frame.
        let mut last = None::<Quat>;
        let mut partial = 0;
        for tick in 0..6 {
            let yaw = PI + sign * 0.05 * (tick as f32 - 2.5);
            let actor = Quat::from_rotation_y(yaw);
            rig.app
                .world_mut()
                .get_mut::<Transform>(rig.actor)
                .unwrap()
                .rotation = actor;
            let action = if raised {
                guard
            } else {
                CombatActionState::Neutral
            };
            // Two frames a tick, so the weight alone moves the body little.
            if tick % 2 == 0 {
                rig.gait().combat_tick(action);
            }
            let weight = rig.gait().combat.weights[2];
            partial += usize::from((0.1..0.9).contains(&weight));
            let facing = actor * rig.frame(0.).joints[0].1;
            if let Some(last) = last.replace(facing) {
                let turned = last.angle_between(facing);
                assert!(turned < 1.2, "{raised} {sign} tick {tick}: {turned} rad");
            }
        }
        assert!(partial >= 3, "{partial}");
    }
}

#[test]
fn fighter_phases_blend_over_stride_and_recover_to_the_original_pose() {
    use CombatActionState::*;
    let mut rig = Rig::built(0., &ASTER);
    for _ in 0..45 {
        rig.app
            .world_mut()
            .get_mut::<Response>(rig.root)
            .unwrap()
            .gait
            .advance(Vec3::Z * RUN_MPS, Vec3::ZERO, 0., 0., None);
    }
    let rest = rig.frame(0.);
    let mut sample = |action, ticks| {
        for _ in 0..ticks {
            rig.app
                .world_mut()
                .get_mut::<Response>(rig.root)
                .unwrap()
                .gait
                .combat_tick(action);
        }
        rig.frame(0.)
    };
    let wind = sample(Startup, 6);
    let hit = sample(Active, 3);
    assert!(wind.hands[1].distance(hit.hands[1]) > 0.1);
    let early = sample(Recovery { punishable: true }, 2);
    let late = sample(Recovery { punishable: true }, 10);
    assert!(early.hands[1].distance(rest.hands[1]) > late.hands[1].distance(rest.hands[1]));
    let guard = sample(
        Guard {
            facing: [0, 1000],
            guard_ticks: 4,
        },
        10,
    );
    assert!(guard.hands.iter().all(|hand| hand.z > 0.2));
    for action in [
        Staggered { remaining_ticks: 9 },
        GuardBroken { remaining_ticks: 9 },
    ] {
        let recoil = sample(action, 10);
        assert!(recoil.hands[0].distance(guard.hands[0]) > 0.2);
        assert!(recoil.joints[1].1.angle_between(guard.joints[1].1) > 0.25);
    }
    let recovered = sample(Neutral, 20);
    assert_eq!(rest.hands, recovered.hands);
    for (before, after) in rest.feet.into_iter().zip(hit.feet) {
        assert!(before.distance(after) < 1e-6);
    }
}

#[test]
fn steep_grades_and_a_crease_keep_the_walk_and_run_on_the_fitted_slope() {
    for (name, body) in BODIES {
        for speed in [WALK_MPS, RUN_MPS] {
            for grade in [-0.50_f32, -0.45, 0.45, 0.50, 0.30] {
                let crease = grade == 0.30;
                let height = |z: f32| grade * if crease { (z - 8.).max(0.) } else { z };
                let mut rig = Rig::built(0., body);
                let mut ground = crate::HeightMap::new(16, 16, 1.);
                for (i, h) in ground.data_mut().iter_mut().enumerate() {
                    *h = height((i / 16) as f32);
                }
                rig.app.world_mut().resource_mut::<Valley>().ground = ground;
                rig.gait().set_speed(speed);
                let mut previous = None::<[Vec3; 2]>;
                let mut max_step = 0_f32;
                let mut max_pitch_error = 0_f32;
                let mut min_clearance = f32::INFINITY;
                let mut contacts = [0; 2];
                for tick in -60..=60 {
                    let z = 8. + tick as f32 * speed * STEP_S;
                    let pos = Vec3::new(4., height(z), z);
                    rig.gait()
                        .advance(Vec3::Z * speed, Vec3::ZERO, 0., 0., None);
                    rig.app
                        .world_mut()
                        .get_mut::<Transform>(rig.actor)
                        .unwrap()
                        .translation = pos;
                    rig.app.update();
                    let ankles = rig.ankles(pos);
                    let world = rig.app.world();
                    let skel = world.get::<Skeleton>(rig.root).unwrap();
                    let gait = &world.get::<Response>(rig.root).unwrap().gait;
                    let rotation =
                        |joint: Joint| world.get::<Transform>(joint.entity).unwrap().rotation;
                    for (i, side) in skel.sides.iter().enumerate() {
                        let ankle = ankles[i];
                        let turn = rotation(skel.hips)
                            * rotation(side.thigh)
                            * rotation(side.shin)
                            * rotation(side.foot);
                        let forward = turn * Vec3::Z;
                        let sole = ankle - turn * Vec3::Y * body.foot[1];
                        let [heel, toe] = body.ends;
                        let clear = [heel, 0., toe * 0.7, toe]
                            .map(|d| {
                                let p = sole + forward * d;
                                p.y - height(p.z)
                            })
                            .into_iter()
                            .fold(f32::INFINITY, f32::min);
                        min_clearance = min_clearance.min(clear);
                        if skel.pins.is_locked(i) && clear.abs() < 0.005 {
                            contacts[i] += 1;
                        }
                        let pitch =
                            (-forward.y).atan2(forward.z) - gait.roll_off(i, gait.phase, 1.).0;
                        let fitted =
                            (height(ankle.z + toe) - height(ankle.z + heel)) / (toe - heel);
                        max_pitch_error = max_pitch_error.max((pitch + fitted.atan()).abs());
                        if let Some(prev) = previous {
                            let rise = |p: Vec3| p.y - height(p.z);
                            max_step = max_step.max((rise(ankle) - rise(prev[i])).abs());
                        }
                    }
                    previous = Some(ankles);
                }
                let case = format!(
                    "{name} {speed} m/s grade {grade}: pitch error {max_pitch_error}, clearance {min_clearance}, ankle rise {max_step}, contacts {contacts:?}"
                );
                println!("{case}");
                assert!(max_pitch_error < 3_f32.to_radians(), "{case}");
                assert!(
                    min_clearance > -0.005 && contacts.iter().all(|n| *n > 5),
                    "{case}"
                );
                assert!(max_step < 0.05, "{case}");
            }
        }
    }
}

#[test]
fn walking_over_a_160mm_riser_lifts_each_ankle_continuously() {
    const RISER_M: f32 = 0.160;
    for (name, body) in BODIES {
        let mut rig = Rig::built(0., body);
        let mut paving = crate::scenery::Paving::default();
        paving.slab(Vec3::new(AT.x, RISER_M, AT.z + 1.5), Vec2::new(2., 3.));
        rig.app.insert_resource(paving);
        rig.gait().set_speed(WALK_MPS);
        let mut previous = None::<[Vec3; 2]>;
        let mut max_step = 0_f32;
        let mut planted_above = [false; 2];
        for tick in -50..=50 {
            let z = AT.z + tick as f32 * WALK_MPS * STEP_S;
            let pos = Vec3::new(AT.x, if z >= AT.z { RISER_M } else { 0. }, z);
            rig.gait()
                .advance(Vec3::Z * WALK_MPS, Vec3::ZERO, 0., 0., None);
            rig.app
                .world_mut()
                .get_mut::<Transform>(rig.actor)
                .unwrap()
                .translation = pos;
            rig.app.update();
            let ankles = rig.ankles(pos);
            for (i, ankle) in ankles.iter().enumerate() {
                if let Some(prev) = previous {
                    max_step = max_step.max((ankle.y - prev[i].y).abs());
                }
                if ankle.z + body.ends[0] > AT.z && (ankle.y - body.foot[1] - RISER_M).abs() < 0.003
                {
                    planted_above[i] = true;
                }
            }
            previous = Some(ankles);
        }
        assert_eq!(planted_above, [true; 2]);
        assert!(max_step < 0.09, "{name} ankle step {max_step}");
    }
}

#[test]
fn a_planted_foot_stays_down_before_a_160mm_riser_while_the_swinging_foot_rises() {
    const RISER_M: f32 = 0.160;
    let ground = |start: f32| move |p: Vec3| if p.z >= start { RISER_M } else { 0. };
    for (name, body) in BODIES {
        let ankle = Vec3::Z * body.foot[2];
        for gap in [0.02, 0.10, 0.20] {
            let height = ground(ankle.z + body.ends[1] + gap);
            let floor = |swing| sole_patch(ankle, Quat::IDENTITY, body.ends, height, swing).0;
            assert_eq!(floor(0.), 0., "{name} at {gap}");
            let mut last = 0.;
            for i in 0..=100 {
                let rise = floor(i as f32 / 100.);
                assert!(
                    rise >= last && rise - last < 0.012,
                    "{name} at {gap}: {rise}"
                );
                last = rise;
            }
            assert!(
                last > (RISER_M - gap - 0.01).max(-1.),
                "{name} at {gap}: {last}"
            );
        }
    }

    // On a walk up to the riser, every planted sole before it is on the road.
    for (name, body) in BODIES {
        let mut rig = Rig::built(0., body);
        let mut paving = crate::scenery::Paving::default();
        paving.slab(Vec3::new(AT.x, RISER_M, AT.z + 1.5), Vec2::new(2., 3.));
        rig.app.insert_resource(paving);
        rig.gait().set_speed(WALK_MPS);
        let mut near = 0;
        for tick in -50..0 {
            let pos = AT.with_y(0.) + Vec3::Z * (tick as f32 * WALK_MPS * STEP_S);
            rig.gait()
                .advance(Vec3::Z * WALK_MPS, Vec3::ZERO, 0., 0., None);
            rig.app
                .world_mut()
                .get_mut::<Transform>(rig.actor)
                .unwrap()
                .translation = pos;
            rig.app.update();
            let phase = rig.gait().phase;
            let swings = [0, 1].map(|i| rig.gait().foot_path(i, phase, 1.).1);
            for (ankle, swing) in rig.ankles(pos).into_iter().zip(swings) {
                let toe = ankle.z + body.ends[1];
                // The lookahead reaches 240 mm past the toe.
                if swing == 0. && toe < AT.z && toe > AT.z - 0.24 {
                    near += 1;
                    let lift = ankle.y - body.foot[1];
                    // Heel-off raises the ankle by the roll of the foot alone.
                    assert!(lift < 0.09, "{name} tick {tick}: {lift}");
                }
            }
        }
        assert!(near > 0, "{name}");
    }
}

#[test]
fn fitted_toes_and_balls_clear_a_160mm_riser_on_both_rigs() {
    const RISER_M: f32 = 0.160;
    for (name, body) in BODIES {
        // Distances from the ankle. The last two miss a fixed 160 mm probe.
        for edge in [0.115, 0.170, body.ends[1] - 0.002] {
            let mut rig = Rig::built(0., body);
            let mut paving = crate::scenery::Paving::default();
            let start = AT.z + body.foot[2] + edge;
            paving.slab(Vec3::new(AT.x, RISER_M, start + 0.5), Vec2::new(2., 1.));
            rig.app.insert_resource(paving);
            let frame = rig.frame(0.);
            for (i, sole) in frame.feet.iter().enumerate() {
                assert!(AT.z + sole.z + body.ends[1] >= start);
                // The lower of both endpoints bounds the whole rigid sole.
                assert!(
                    (frame.shoes[i] - RISER_M).abs() < 0.002,
                    "{name} foot {i} at {edge}: {:?}",
                    frame.shoes
                );
            }
        }
    }
}

#[test]
fn curb_45mm_and_15deg_slope_foot_ik_plants_cleanly_without_knee_lock() {
    const CURB_M: f32 = 0.045;
    // Standing with left foot (+X) on a 0.045 m paving curb and right foot (-X) on road.
    let mut rig = Rig::built(0., &YURA);
    let mut paving = crate::scenery::Paving::default();
    paving.slab(Vec3::new(AT.x + 0.5, CURB_M, AT.z), Vec2::new(1.0, 4.0));
    rig.app.insert_resource(paving);
    for _ in 0..4 {
        rig.app.update();
    }
    let world = rig.app.world();
    let skel = world.get::<Skeleton>(rig.root).unwrap();
    let bone = |j: Joint| *world.get::<Transform>(j.entity).unwrap();
    let pivot = bone(skel.hips).translation;
    let hips = bone(skel.hips).rotation;
    for (i, expected_y) in [CURB_M, 0.].into_iter().enumerate() {
        let side = skel.sides[i];
        let [thigh, shin, foot] = [side.thigh, side.shin, side.foot].map(|j| j.model.translation);
        let hip = bone(side.thigh).rotation;
        let knee = hip * bone(side.shin).rotation;
        let thigh_at = thigh + pivot - skel.hips.rest.translation;
        let knee_at = thigh_at + hip * (shin - thigh);
        let ankle_at = knee_at + knee * (foot - shin);
        let turn = knee * bone(side.foot).rotation;
        let sole = pivot + hips * (ankle_at + turn * Vec3::NEG_Y * foot.y - pivot);
        assert!(
            (sole.y - expected_y).abs() <= 0.002,
            "curb foot {i}: sole.y={} expected {expected_y}",
            sole.y
        );
        let flex = (knee_at - thigh_at).angle_between(ankle_at - knee_at);
        assert!(
            (0.015..=2.65).contains(&flex),
            "curb foot {i}: knee flex {flex} out of safe range"
        );
    }

    // +/-15 deg slopes through full pose system: assert tight absolute clearance
    // (both no sinking and no floating) while standing and walking.
    for deg in [-15_f32, 15_f32] {
        let grade = deg.to_radians().tan();
        let mut stand_rig = Rig::built(grade, &YURA);
        let stand = stand_rig.frame(0.);
        for (i, sole) in stand.soles.into_iter().enumerate() {
            assert!(
                sole.abs() <= 0.003,
                "standing slope {deg} deg foot {i} clearance {sole:.4} m exceeded 3 mm"
            );
        }

        let mut rig = Rig::built(grade, &YURA);
        rig.gait().set_speed(WALK_MPS);
        let slope_cos = 1. / grade.hypot(1.);
        let (mut planted_checks, mut double_support) = ([0_usize; 2], 0_usize);
        let mut worst = [0_f32; 2];
        for k in 0..24 {
            rig.gait().phase = TAU * k as f32 / 24.;
            let frame = rig.frame(0.);
            let planted = rig.gait().stance().map(|s| s >= 1. - PIN_SWING_EPS);
            double_support += usize::from(planted == [true; 2]);
            // A trailing foot rolls onto its toe, so only the lower mid-sole is flat.
            assert!(
                frame.low() > -0.002 && frame.low() <= 0.016,
                "walking slope {deg} deg k={k}: mid-sole clearance {:.4} m out of [-2, 16] mm",
                frame.low()
            );
            let world = rig.app.world();
            let skel = world.get::<Skeleton>(rig.root).unwrap();
            let bone = |j: Joint| *world.get::<Transform>(j.entity).unwrap();
            let pivot = bone(skel.hips).translation;
            let hips = bone(skel.hips).rotation;
            for (i, side) in skel.sides.into_iter().enumerate() {
                let mut shoe_clear = f32::INFINITY;
                let [thigh, shin, foot] =
                    [side.thigh, side.shin, side.foot].map(|j| j.model.translation);
                let hip = bone(side.thigh).rotation;
                let knee = hip * bone(side.shin).rotation;
                let flex = (hip * (shin - thigh)).angle_between(knee * (foot - shin));
                assert!(flex.is_finite() && (0.015..=2.65).contains(&flex));
                let ankle = thigh + pivot - skel.hips.rest.translation
                    + hip * (shin - thigh)
                    + knee * (foot - shin);
                let turn = knee * bone(side.foot).rotation;
                let sole = ankle + turn * Vec3::NEG_Y * foot.y;
                let placed = |local: Vec3| pivot + hips * (local - pivot);
                for pt in [
                    placed(sole),
                    placed(sole + turn * Vec3::Z * side.ends[0]),
                    placed(sole + turn * Vec3::Z * side.ends[1]),
                ] {
                    let clear = (pt.y - grade * pt.z) * slope_cos;
                    shoe_clear = shoe_clear.min(clear);
                }
                // Each foot answers for itself. A minimum over both would let a
                // grounded shoe hide a planted one that floats.
                assert!(
                    shoe_clear >= -0.003,
                    "walking slope {deg} deg k={k}: foot {i} sinks {shoe_clear:.4} m"
                );
                if planted[i] {
                    planted_checks[i] += 1;
                    worst[i] = worst[i].max(shoe_clear.abs());
                    assert!(
                        shoe_clear.abs() <= 0.003,
                        "walking slope {deg} deg k={k}: planted foot {i} shoe clearance {shoe_clear:.4} m exceeded +/-3 mm"
                    );
                }
            }
        }
        println!(
            "walking slope {deg} deg: planted checks {planted_checks:?}, double support {double_support}, worst shoe clearance {worst:?} m"
        );
        assert!(
            planted_checks.iter().all(|&n| n >= 12) && double_support >= 2,
            "walking slope {deg} deg: planted checks {planted_checks:?}, double support {double_support}"
        );
    }
}

#[test]
fn steady_gait_ik_pinning_and_pivot_never_allocate() {
    use std::time::Duration;

    // Exercise the live warmed `pose` + `restore_clip` path directly on a sloped
    // world with paving curbs, foot pinning, swing releases, and a 180-deg pivot.
    let grade = 10_f32.to_radians().tan();
    let mut rig = Rig::built(grade, &YURA);
    rig.articulate();
    {
        let mut ground = crate::HeightMap::new(32, 32, 1.);
        for (i, h) in ground.data_mut().iter_mut().enumerate() {
            *h = (i / 32) as f32 * grade;
        }
        rig.app.world_mut().resource_mut::<Valley>().ground = ground;
    }
    let mut paving = crate::scenery::Paving::default();
    paving.slab(Vec3::new(4.5, 0.045, 4.0), Vec2::new(1.0, 20.0));
    rig.app.insert_resource(paving);
    rig.app.insert_resource(Time::<()>::default());

    let world = rig.app.world_mut();
    let mut restore_sys = bevy::ecs::system::IntoSystem::into_system(restore_clip);
    let mut pose_sys = bevy::ecs::system::IntoSystem::into_system(pose);
    restore_sys.initialize(world);
    pose_sys.initialize(world);

    let mut pos = Vec3::new(4., 0., 2.);
    let mut step_live = |world: &mut World, step: usize| {
        let dir = if step < 120 { 1. } else { -1. };
        let yaw = if step == 120 { PI } else { 0. };
        let v = Vec3::Z * (dir * WALK_MPS);
        pos.z += dir * WALK_MPS * STEP_S;
        pos.y = world.resource::<Valley>().point(pos.xz()).y;
        world
            .resource_mut::<Time>()
            .advance_by(Duration::from_secs_f32(STEP_S));
        world.get_mut::<Transform>(rig.actor).unwrap().translation = pos;
        world
            .get_mut::<Response>(rig.root)
            .unwrap()
            .gait
            .advance(v, Vec3::ZERO, yaw, 0.004, None);
        restore_sys.run((), world).unwrap();
        pose_sys.run((), world).unwrap();
    };

    // Warm up ClipPose Vec capacity and Bevy system query caches.
    for step in 0..32 {
        step_live(world, step);
    }

    let allocs = crate::heap::allocs(|| {
        for step in 32..272 {
            step_live(world, step);
        }
    });
    assert_eq!(allocs, 0, "warmed live pose() allocated {allocs} times");
}

// A walk that turns, posed at its own render rate.
struct Drive {
    pos: Vec3,
    heading: f32,
    velocity: Vec3,
    footfalls: [usize; 2],
    stance: [bool; 2],
}

#[derive(Clone, Copy)]
struct Posed {
    // Segment yaw in the world, off the actor's heading.
    hips_yaw: f32,
    head_yaw: f32,
    // Sideways lean of the trunk, positive to the left.
    lean_left: f32,
    bank: f32,
    heel: [Vec3; 2],
    toe: [Vec3; 2],
}

impl Drive {
    fn start(rig: &mut Rig) -> Self {
        rig.app.insert_resource(Time::<()>::default());
        let mut ground = crate::HeightMap::new(64, 64, 1.);
        ground.data_mut().fill(0.);
        rig.app.world_mut().resource_mut::<Valley>().ground = ground;
        rig.articulate();
        Self {
            pos: Vec3::new(20., 0., 20.),
            heading: 0.,
            velocity: Vec3::ZERO,
            footfalls: [0; 2],
            stance: [false; 2],
        }
    }

    // One 60 Hz simulation tick: turn, then travel along the new heading.
    fn tick(&mut self, rig: &mut Rig, speed: f32, turn: f32, rise: f32, height: f32) {
        self.heading += turn;
        let forward = Quat::from_rotation_y(self.heading) * Vec3::Z;
        let v = forward * speed + Vec3::Y * rise;
        rig.gait()
            .advance(v, v - self.velocity, turn, height + 0.004, None);
        self.velocity = v;
        self.pos += forward * speed * STEP_S;
        self.pos.y = rig.app.world().resource::<Valley>().point(self.pos.xz()).y + height;
        let stance = rig.gait().stance().map(|s| s >= 1. - PIN_SWING_EPS);
        for (i, on) in stance.into_iter().enumerate() {
            self.footfalls[i] += usize::from(on && !self.stance[i]);
        }
        self.stance = stance;
    }

    fn pose(&mut self, rig: &mut Rig, dt: f32) -> Posed {
        let rot = Quat::from_rotation_y(self.heading);
        let world = rig.app.world_mut();
        world
            .resource_mut::<Time>()
            .advance_by(std::time::Duration::from_secs_f32(dt));
        let mut actor = world.get_mut::<Transform>(rig.actor).unwrap();
        (actor.translation, actor.rotation) = (self.pos, rot);
        rig.app.update();
        let bank = rig.gait().bank;
        let world = rig.app.world();
        let skel = world.get::<Skeleton>(rig.root).unwrap();
        let bone = |j: Joint| *world.get::<Transform>(j.entity).unwrap();
        let pivot = bone(skel.hips).translation;
        let hips = bone(skel.hips).rotation;
        let mut trunk = hips * bone(skel.spine).rotation;
        if let Some(chest) = skel.chest {
            trunk *= bone(chest).rotation;
        }
        let yaw = |q: Quat| {
            let f = q * Vec3::Z;
            f.x.atan2(f.z)
        };
        let (mut heel, mut toe) = ([Vec3::ZERO; 2], [Vec3::ZERO; 2]);
        for (i, side) in skel.sides.iter().enumerate() {
            let [thigh, shin, foot] =
                [side.thigh, side.shin, side.foot].map(|j| j.model.translation);
            let hip = bone(side.thigh).rotation;
            let knee = hip * bone(side.shin).rotation;
            let ankle = thigh + pivot - skel.hips.rest.translation
                + hip * (shin - thigh)
                + knee * (foot - shin);
            let turn = knee * bone(side.foot).rotation;
            let sole = ankle + turn * Vec3::NEG_Y * foot.y;
            let [back, front] = side.ends.map(|z| {
                let local = sole + turn * Vec3::Z * z;
                self.pos + rot * (pivot + hips * (local - pivot))
            });
            (heel[i], toe[i]) = (back, front);
        }
        Posed {
            hips_yaw: yaw(hips),
            head_yaw: yaw(trunk * bone(skel.head).rotation),
            lean_left: (trunk * Vec3::Y).x,
            bank,
            heel,
            toe,
        }
    }
}

// Mean of the posed trunk and head over the last two strides of a steady curve.
fn steady_curve(body: &Body, speed: f32, omega: f32) -> (f32, f32, f32, f32) {
    let mut rig = Rig::built(0., body);
    let mut drive = Drive::start(&mut rig);
    rig.gait().set_speed(speed);
    let mut sum = (0., 0., 0., 0.);
    for tick in 0..240 {
        drive.tick(&mut rig, speed, omega * STEP_S, 0., 0.);
        let p = drive.pose(&mut rig, STEP_S);
        if tick >= 120 {
            sum.0 += p.hips_yaw / 120.;
            sum.1 += p.head_yaw / 120.;
            sum.2 += p.lean_left / 120.;
            sum.3 += p.bank / 120.;
        }
    }
    sum
}

#[test]
fn both_rigs_lean_and_look_into_a_turn_and_mirror_it() {
    for (name, body) in [("Aster", &ASTER), ("Yura", &YURA)] {
        let straight = steady_curve(body, WALK_MPS, 0.);
        let left = steady_curve(body, WALK_MPS, 1.);
        let right = steady_curve(body, WALK_MPS, -1.);
        let of = |turn: (f32, f32, f32, f32)| {
            [
                turn.0 - straight.0,
                turn.1 - straight.1,
                turn.2 - straight.2,
                turn.3 - straight.3,
            ]
        };
        let (left, right) = (of(left), of(right));
        println!("{name} hips/head yaw, lean, bank: left {left:?}, right {right:?}");
        // `+X` is the left and a positive yaw turns toward it.
        assert!(left[0] > 0.02 && left[1] > left[0] && left[2] > 0.05 && left[3] < -0.05);
        assert!(right[0] < -0.02 && right[1] < right[0] && right[2] < -0.05 && right[3] > 0.05);
        for (l, r) in left.into_iter().zip(right) {
            assert!((l + r).abs() < 0.02, "{name} {l} {r}");
        }
    }
}

// The farthest a loaded heel or toe strays from where it first touched.
fn stance_drift(body: &Body, speed: f32, omega: impl Fn(usize) -> f32) -> (f32, usize) {
    let mut rig = Rig::built(0., body);
    let mut drive = Drive::start(&mut rig);
    rig.gait().set_speed(speed);
    let mut anchor: [[Option<Vec3>; 2]; 2] = [[None; 2]; 2];
    let (mut worst, mut loaded) = (0_f32, 0);
    for tick in 0..360 {
        drive.tick(&mut rig, speed, omega(tick) * STEP_S, 0., 0.);
        let p = drive.pose(&mut rig, STEP_S);
        for i in 0..2 {
            let ground = |at: Vec3| rig.app.world().resource::<Valley>().point(at.xz()).y;
            // Each end of the shoe is held from when it first touches until it
            // lifts, so the toe counts through toe-off.
            if !drive.stance[i] || tick < 60 {
                anchor[i] = [None; 2];
                continue;
            }
            for (end, at) in [p.heel[i], p.toe[i]].into_iter().enumerate() {
                if (at.y - ground(at)).abs() >= CONTACT_M {
                    anchor[i][end] = None;
                    continue;
                }
                let first = *anchor[i][end].get_or_insert_with(|| {
                    loaded += 1;
                    at
                });
                worst = worst.max((at - first).xz().length());
            }
        }
    }
    (worst, loaded)
}

#[test]
fn a_loaded_shoe_holds_its_ground_and_bearing_through_a_curve() {
    for (name, body) in [("Aster", &ASTER), ("Yura", &YURA)] {
        for (path, omega) in [("left", 1.2), ("right", -1.2), ("S-curve", 0.)] {
            let turn = |tick: usize| {
                if omega != 0. {
                    omega
                } else if (tick / 90).is_multiple_of(2) {
                    1.2
                } else {
                    -1.2
                }
            };
            let (drift, loaded) = stance_drift(body, WALK_MPS, turn);
            println!(
                "{name} {path}: drift {:.2} mm over {loaded} heel and toe contacts",
                drift * 1000.
            );
            assert!(loaded >= 12, "{name} {path} {loaded}");
            assert!(drift <= 0.004, "{name} {path} {drift}");
        }
    }
}

// An S-curve with a jump in it, posed `renders` times per two ticks.
fn parity_run(body: &Body, renders: usize) -> (Vec<(Posed, f32)>, [usize; 2]) {
    let mut rig = Rig::built(0., body);
    let mut drive = Drive::start(&mut rig);
    let mut out = Vec::new();
    for pair in 0..150 {
        let omega = match pair {
            0..40 => 1.5,
            40..80 => -1.5,
            80..100 => 0.,
            _ => 2.5,
        };
        let speed = if (90..105).contains(&pair) {
            0.
        } else {
            WALK_MPS
        };
        let dt = 2. * STEP_S / renders as f32;
        let mut posed = None;
        for tick in 0..2 {
            drive.tick(&mut rig, speed, omega * STEP_S, 0., 0.);
            if renders == 4 {
                drive.pose(&mut rig, dt);
                posed = Some(drive.pose(&mut rig, dt));
            } else if renders == 2 || tick == 1 {
                posed = Some(drive.pose(&mut rig, dt));
            }
        }
        out.push((posed.unwrap(), rig.gait().phase));
    }
    (out, drive.footfalls)
}

#[test]
fn turns_read_the_same_at_30_60_and_120_hz_rendering() {
    for (name, body) in [("Aster", &ASTER), ("Yura", &YURA)] {
        let (base, falls) = parity_run(body, 2);
        assert!(falls[0] > 3 && falls[1] > 3);
        for (hz, renders) in [(30, 1), (120, 4)] {
            let (run, other) = parity_run(body, renders);
            let (mut heading, mut bank, mut shoes) = (0_f32, 0_f32, 0_f32);
            for ((a, phase), (b, other_phase)) in base.iter().zip(&run) {
                heading = heading
                    .max((a.hips_yaw - b.hips_yaw).abs())
                    .max((a.head_yaw - b.head_yaw).abs());
                bank = bank.max((a.bank - b.bank).abs());
                for i in 0..2 {
                    let yaw = |p: &Posed| {
                        let along = p.toe[i] - p.heel[i];
                        along.x.atan2(along.z)
                    };
                    shoes = shoes.max((yaw(a) - yaw(b)).abs());
                }
                assert_eq!(phase, other_phase);
            }
            println!(
                "{name} {hz} Hz: heading {:.4} deg, shoe {:.4} deg, bank {bank:.6} rad, footfalls {other:?}",
                heading.to_degrees(),
                shoes.to_degrees()
            );
            assert!(heading.to_degrees() <= 0.5 && bank <= 0.005);
            assert!(shoes.to_degrees() <= 0.5, "{name} {hz} {shoes}");
            assert_eq!(falls, other);
        }
    }
}

#[test]
fn sharp_turns_jumps_dodges_and_teleports_stay_bounded_and_restart_clean() {
    for (name, body) in [("Aster", &ASTER), ("Yura", &YURA)] {
        for sign in [1., -1.] {
            let mut rig = Rig::built(0., body);
            let mut drive = Drive::start(&mut rig);
            let mut last = 0.;
            let step = |rig: &mut Rig, drive: &mut Drive, speed, turn, rise, height| {
                drive.tick(rig, speed, turn, rise, height);
                let p = drive.pose(rig, STEP_S);
                assert!(p.head_yaw.is_finite() && p.heel[0].is_finite() && p.toe[1].is_finite());
                assert!(p.bank.abs() <= 0.19 + 1e-4, "{name} bank {}", p.bank);
                p
            };
            // Interrupted acceleration, then every sharp turn.
            for tick in 0..60 {
                let speed = if (20..30).contains(&tick) {
                    0.
                } else {
                    RUN_MPS
                };
                step(&mut rig, &mut drive, speed, 0., 0., 0.);
            }
            for degrees in [45_f32, 90., 135., 180.] {
                for tick in 0..60 {
                    let turn = if tick == 0 {
                        sign * degrees.to_radians()
                    } else {
                        0.
                    };
                    let p = step(&mut rig, &mut drive, WALK_MPS, turn, 0., 0.);
                    if tick > 0 {
                        let moved = (p.bank - last).abs();
                        assert!(moved < 0.07, "{name} {degrees} tick {tick}: {moved}");
                    }
                    last = p.bank;
                }
            }
            // A jump and a dodge in the middle of a curve.
            let curve = sign * 1.5 * STEP_S;
            for tick in 0..60 {
                let height = if (10..34).contains(&tick) { 0.4 } else { 0. };
                step(&mut rig, &mut drive, WALK_MPS, curve, 0., height);
            }
            for tick in 0..60 {
                rig.gait().dodging = (10..34).contains(&tick);
                rig.gait().dashing = (10..20).contains(&tick);
                step(&mut rig, &mut drive, WALK_MPS, curve, 0., 0.);
            }
            // A teleport drops the turn and every held bearing.
            drive.pos += Vec3::new(3., 0., 3.);
            step(&mut rig, &mut drive, 0., 0., 0., 0.);
            assert_eq!(rig.gait().bank, 0.);
            assert_eq!(rig.gait().steering.rate(), 0.);
            for _ in 0..60 {
                step(&mut rig, &mut drive, WALK_MPS, 0., 0., 0.);
            }
            assert_eq!(rig.gait().bank, 0.);
        }
    }
}
