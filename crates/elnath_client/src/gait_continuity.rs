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

struct Frame {
    joints: Vec<(&'static str, Quat)>,
    // Clearance of each sole square to the ground under it, in metres.
    soles: [f32; 2],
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
        let soles = rig.sides.map(|side| {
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
            let ankle = thigh + bone(rig.hips).translation - rig.hips.rest.translation
                + hip * (shin - thigh)
                + knee * (foot - shin);
            let sole = ankle + knee * bone(side.foot).rotation * Vec3::NEG_Y * foot.y;
            (height + sole.y - self.grade * sole.z) / self.grade.hypot(1.)
        });
        assert!(
            joints
                .iter()
                .all(|(_, q)| q.is_finite() && q.is_normalized())
        );
        assert!(bone(rig.hips).is_finite() && soles.iter().all(|y| y.is_finite()));
        Frame { joints, soles }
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
        let mut before = Vec3::ZERO;
        let mut advance = |rig: &mut Self, v: Vec3, height: f32| {
            rig.gait().advance(v, v - before, 0., height + 0.004, None);
            before = v;
        };
        let run = Vec3::Z * speed;
        for _ in 0..120 + delay {
            advance(self, run, 0.);
        }
        let mut tick = |rig: &mut Self, v: Vec3, height: f32| {
            advance(rig, v, height);
            rig.frame(height)
        };
        let mut frames: Vec<_> = (0..3).map(|_| tick(self, run, 0.)).collect();
        let mut landed = 0;
        for &(mut y, mut rise, rest) in hops {
            loop {
                let next = (y + rise).max(0);
                let v = run + Vec3::Y * (next - y) as f32 * 0.00025 / STEP_S;
                (y, rise) = (next, rise - FALL_QMM);
                frames.push(tick(self, v, y as f32 * 0.00025));
                if y == 0 {
                    break;
                }
            }
            landed = frames.len() - 1;
            frames.extend((0..rest).map(|_| tick(self, run, 0.)));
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
