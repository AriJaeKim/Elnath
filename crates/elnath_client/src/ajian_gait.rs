//! Coordinated walk, run and sprint curves for the procedural stride.
//!
//! Ported from Ajian Motion 6.3.0 (MIT, Copyright (c) 2026 Ajian Motion
//! contributors, see NOTICE), commit 3b2d144fe2d45f6fd3d1853253fb008e9810aca2:
//! `movement/locomotion.py` (walk trunk, arms and foot pitch), `coordinated_run.py`
//! (run trunk, arms and support spring), `sprint.py` (sprint trunk and arms) and
//! `motor.py` (soft limits). The tests weigh the pose with the segment masses of
//! `support.py`. Both sides take the same step here, so the second harmonics of
//! yaw, roll and sway (up to 0.9 degrees) are gone. The slow random drift, the
//! breathing, the fingers and the whole-clip solvers are left out. No character
//! file was read or copied.
//!
//! Everything here is a pure function of the stride phase and speed. It returns
//! plain values, never allocates and never sees the simulation.
//!
//! Model axes: +Y up, +Z forward, +X the character's left. Side 0 is +X. Positive
//! pitch leans the trunk forward and takes a hanging arm or leg back.
use super::{TAU, Vec3, lerp, smooth};
use std::f32::consts::PI;
use std::sync::LazyLock;

// Sample one canonical foot at each endpoint of the walk/run blend. In
// stride::feet the right ankle is channel 32 + 2, relative to root height 2.
// Both legs share this curve half a cycle apart. Decode once, outside IK.
const SAMPLES: usize = 64;
const MAX_EXTRA_LIFT_SHARE: f32 = 0.0075;
pub(super) static LIFT: LazyLock<[[f32; SAMPLES]; 2]> = LazyLock::new(|| {
    [false, true].map(|run| {
        let speed = if run { super::RUN_MPS } else { super::WALK_MPS };
        let heights = std::array::from_fn::<_, SAMPLES, _>(|i| {
            let phase = i as f64 / SAMPLES as f64;
            let y = ajian_motion::stride::phase::mean(speed.into(), phase, run);
            (y[34] + y[2]) as f32
        });
        let low = heights.into_iter().fold(f32::INFINITY, f32::min);
        let high = heights.into_iter().fold(f32::NEG_INFINITY, f32::max);
        heights.map(|h| (h - low) / (high - low).max(f32::EPSILON))
    })
});

pub(super) fn swing_lift(phase: f32, run: f32, lift: f32) -> f32 {
    if lift <= 0.5 {
        return lift;
    }
    let x = phase * SAMPLES as f32;
    let i = x as usize % SAMPLES;
    let sample = |curve: &[f32; SAMPLES]| lerp(curve[i], curve[(i + 1) % SAMPLES], x.fract());
    let height = lerp(sample(&LIFT[0]), sample(&LIFT[1]), run);
    // Keep the lower half of the arc for support and slope fitting. Join
    // with zero derivative at half height and at the original apex.
    let u = 2. * lift - 1.;
    let envelope = (4. * u * (1. - u)).powi(2);
    lift + MAX_EXTRA_LIFT_SHARE * height * envelope
}

/// Speed at which the run starts to turn into a sprint, in m/s.
const SPRINT_FROM_MPS: f32 = 3.42;
// The run's effort goes from 0 to 1 over these speeds, in m/s.
const EFFORT_MPS: [f32; 2] = [2.75, 4.05];
// The reference sprint swings its arms 49.56 degrees. A stylised cadence of four
// steps a second would take them past the 9 rad/s upper body limit.
const SPRINT_ARM_DEG: f32 = 35.;
const RUN_DRIVE_DEG: f32 = 13.;
// Leg curves from the start of a stance, 0 to 1 over a whole stride. Foot pitch
// in degrees, heel up positive.
const WALK_PITCH: [(f32, f32); 17] = [
    (0., -14.4),
    (0.036, -7.),
    (0.102, 0.),
    (0.337, 0.),
    (0.396, 2.),
    (0.45, 8.82),
    (0.486, 19.47),
    (0.51, 29.63),
    (0.54, 45.),
    (0.569, 54.),
    (0.625, 59.),
    (0.68, 50.),
    (0.731, 32.),
    (0.796, 10.),
    (0.856, -1.3),
    (0.937, -13.),
    (1., -14.4),
];
const RUN_PITCH: [(f32, f32); 16] = [
    (0., -7.6),
    (0.055, -0.5),
    (0.142, 0.),
    (0.191, 2.7),
    (0.25, 11.),
    (0.301, 24.),
    (0.335, 42.),
    (0.382, 58.),
    (0.48, 71.),
    (0.535, 74.),
    (0.64, 63.),
    (0.72, 38.),
    (0.815, 2.),
    (0.911, -14.),
    (0.967, -12.),
    (1., -7.6),
];
// Shares of the reference foot pitch in a walk and a run. This rig has a shorter
// stride. It also has no toe joint, so a walk's heel lift takes the whole shoe
// off the ground.
const PITCH_SHARE: [f32; 2] = [0.48, 0.8];
/// Heel and toe ends of a shoe from its ankle along the foot, in model metres.
/// A pitched foot pivots on them. The reference bends its toes and pivots on the
/// ball at 0.097. A shoe here is one stiff piece. These are Aster's, for a rig
/// whose shoes cannot be measured.
pub(super) const SHOE_ENDS_M: [f32; 2] = [-0.093, 0.181];
const GRAVITY: f32 = 9.81;

/// Model-axis turns of one trunk segment, in radians.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Turn {
    pub pitch: f32,
    pub yaw: f32,
    pub roll: f32,
}

impl Turn {
    fn degrees(pitch: f32, yaw: f32, roll: f32) -> Self {
        Self {
            pitch: pitch.to_radians(),
            yaw: yaw.to_radians(),
            roll: roll.to_radians(),
        }
    }

    fn lerp(self, to: Self, t: f32) -> Self {
        Self {
            pitch: lerp(self.pitch, to.pitch, t),
            yaw: lerp(self.yaw, to.yaw, t),
            roll: lerp(self.roll, to.roll, t),
        }
    }

    /// The turn that takes `parent` to this one. Exact for small angles.
    pub fn within(self, parent: Self) -> Self {
        Self {
            pitch: self.pitch - parent.pitch,
            yaw: self.yaw - parent.yaw,
            roll: self.roll - parent.roll,
        }
    }
}

/// Trunk segments against the direction of travel, and the pelvis shift over the
/// standing foot in model metres.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Trunk {
    pub hips: Turn,
    pub chest: Turn,
    pub head: Turn,
    pub sway: f32,
}

impl Trunk {
    pub fn scaled(self, by: f32) -> Self {
        Self::default().lerp(self, by)
    }

    fn lerp(self, to: Self, t: f32) -> Self {
        Self {
            hips: self.hips.lerp(to.hips, t),
            chest: self.chest.lerp(to.chest, t),
            head: self.head.lerp(to.head, t),
            sway: lerp(self.sway, to.sway, t),
        }
    }
}

/// One arm in radians. `swing` and `out` move with the stride around the hanging
/// arm, `elbow` is its flexion and `inward` turns the forearm across the body.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Arm {
    pub swing: f32,
    pub elbow: f32,
    pub out: f32,
    pub inward: f32,
}

impl Arm {
    fn degrees(swing: f32, elbow: f32, out: f32, inward: f32) -> Self {
        Self {
            swing: swing.to_radians(),
            elbow: elbow.to_radians(),
            out: out.to_radians(),
            inward: inward.to_radians(),
        }
    }

    fn lerp(self, to: Self, t: f32) -> Self {
        Self {
            swing: lerp(self.swing, to.swing, t),
            elbow: lerp(self.elbow, to.elbow, t),
            out: lerp(self.out, to.out, t),
            inward: lerp(self.inward, to.inward, t),
        }
    }
}

/// Where the body is in its stride.
#[derive(Clone, Copy, Debug)]
pub(super) struct Cadence {
    // Mid-stance of side 0 is at a quarter turn.
    phase: f32,
    // The same phase counted from the touchdown of side 0, as the run curves are.
    strike: f32,
    contact: f32,
    run: f32,
    sprint: f32,
    effort: f32,
}

impl Cadence {
    /// `run` is the walk to run blend, `contact` the share of a stride one foot
    /// spends on the ground.
    pub fn new(phase: f32, speed_mps: f32, run: f32, contact: f32, top_mps: f32) -> Self {
        let phase = finite(phase, 0.).rem_euclid(TAU);
        let speed = finite(speed_mps, 0.);
        let contact = finite(contact, 0.5).clamp(0.05, 0.5);
        Self {
            phase,
            strike: phase - (0.5 - contact) * PI,
            contact,
            run: finite(run, 0.).clamp(0., 1.),
            sprint: smooth((speed - SPRINT_FROM_MPS) / (top_mps - SPRINT_FROM_MPS)),
            effort: ((speed - EFFORT_MPS[0]) / (EFFORT_MPS[1] - EFFORT_MPS[0])).clamp(0., 1.),
        }
    }

    // Lead of the run's chest and arms over its legs, in radians.
    fn lead(&self) -> f32 {
        0.559 + 0.086 * self.effort
    }

    /// Pelvis and chest turn against each other. Only a little reaches the head.
    pub fn trunk(&self) -> Trunk {
        let p = self.phase;
        let walk = Trunk {
            hips: Turn::degrees(2.47, -7.47 * (p - 0.047).cos(), 3.05 * (p + 0.31).sin()),
            chest: Turn::degrees(2.41, 4.85 * (p - 0.317).cos(), -1.825 * (p + 0.102).sin()),
            head: Turn::degrees(1.2, 1.24 * (p - 0.86).cos(), -0.89 * (p - 0.49).sin()),
            sway: 0.024 * (p - 0.136).sin(),
        };
        let (p, twice, lead) = (self.strike, 2. * self.strike, self.lead());
        let run = Trunk {
            hips: Turn::degrees(
                7.4 + 0.96 * (twice - 0.69).sin(),
                -6.96 * (p - 0.052).cos(),
                3.54 * (p + 0.48).sin(),
            ),
            chest: Turn::degrees(
                7.8 + 0.91 * (twice - 0.69).sin(),
                (11.9 + 3.4 * self.effort) * (p + lead - 0.145).cos(),
                -2.91 * (p + 0.31).sin(),
            ),
            head: Turn::degrees(
                2.34 + 0.72 * (twice - 0.76).sin(),
                1.41 * (p + lead - 0.54).cos(),
                -1.19 * (p - 0.24).sin(),
            ),
            sway: 0.0147 * (p + 0.406).sin(),
        };
        let sprint = Trunk {
            hips: Turn::degrees(
                7.2 + 0.83 * (twice + 0.14).sin(),
                -8.25 * (p + 0.38).cos(),
                2.81 * (p + 0.25).sin(),
            ),
            chest: Turn::degrees(
                12.41 + 1.07 * (twice - 0.39).sin(),
                11.35 * (p + 0.824).cos(),
                -3.5 * (p + 0.79).sin(),
            ),
            head: Turn::degrees(
                2.51 + 0.64 * (twice - 1.14).sin(),
                1.89 * (p + 0.34).cos(),
                -1.18 * (p + 0.16).sin(),
            ),
            sway: 0.0131 * (p + 0.76).sin(),
        };
        walk.lerp(run, self.run).lerp(sprint, self.sprint)
    }

    /// Each arm swings with the opposite leg. `amount` scales what moves with the
    /// stride and leaves the carried elbow bend.
    pub fn arm(&self, side: usize, amount: f32) -> Arm {
        let half = side as f32 * PI;
        let a = self.phase + half;
        let walk = Arm::degrees(
            3.97 + 14.64 * (a - 0.304).cos() + 0.75 * (2. * a - 0.2).sin(),
            -6.23 * (a - 0.02).cos() + 0.79 * (2. * a + 0.28).cos(),
            1.61 * (a - 0.12).cos(),
            0.,
        );
        let a = self.strike + half + self.lead();
        let reach = -(a - 0.174).cos();
        let run = Arm::degrees(
            16.1 + 4.6 * self.effort
                + (20.1 + RUN_DRIVE_DEG * self.effort) * a.cos()
                + 1.7 * (2. * a + 0.57).sin(),
            -(9.85 + 3.77 * self.effort) * (a + 0.108).cos()
                + 7.86 * (2. * a - 0.45).cos()
                + 2.35 * (3. * a + 0.55).sin(),
            3. * reach - 1.94 * (a + 0.1).sin(),
            5. * reach,
        );
        let a = self.strike + half + 1.075;
        let sprint = Arm::degrees(
            6.43 + SPRINT_ARM_DEG * a.cos(),
            -25.6 * (a - 0.043).cos() + 4.36 * (2. * a + 0.132).sin(),
            3.23 * (a - 0.03).cos() + 1.55 * (a + 0.5).sin(),
            -11.6 * (a - 0.22).cos(),
        );
        let mut arm =
            Arm::default().lerp(walk.lerp(run, self.run).lerp(sprint, self.sprint), amount);
        let carried = Arm::degrees(0., 15., 0., 0.)
            .lerp(Arm::degrees(0., 80. + 5.8 * self.effort, 0., 9.), self.run)
            .lerp(Arm::degrees(0., 84., 0., 7.76), self.sprint);
        arm.elbow += carried.elbow;
        arm.inward += carried.inward;
        arm
    }

    /// Foot pitch in radians, heel up positive. `t` runs from touchdown to
    /// touchdown. A walk lands on the heel and leaves from the toe during its
    /// stance. A run holds the sole flat through its short stance, then rolls off.
    pub fn foot_pitch(&self, t: f32) -> f32 {
        let (stance, swing) = self.split(t);
        let walk = PITCH_SHARE[0] * keyed(&WALK_PITCH, 0.5 * (stance + swing));
        let gate = smooth((swing - 0.08) / 0.55) * smooth((0.92 - swing) / 0.3);
        let run = PITCH_SHARE[1] * keyed(&RUN_PITCH, 0.3 * stance + 0.7 * swing) * gate;
        lerp(walk, run, self.run).to_radians()
    }

    /// How much the ankle still turns about the toe or heel on the ground, from
    /// 1 in stance to 0 in the middle of the swing.
    pub fn pivot(&self, t: f32) -> f32 {
        let (_, swing) = self.split(t);
        1. - smooth(swing / 0.55) * smooth((1. - swing) / 0.3)
    }

    // Progress through the stance and the swing, 0 to 1 each.
    fn split(&self, t: f32) -> (f32, f32) {
        let t = finite(t, 0.);
        (
            (t / self.contact).clamp(0., 1.),
            ((t - self.contact) / (1. - self.contact)).clamp(0., 1.),
        )
    }

    /// Pelvis height over its height at touchdown, in metres. The body sinks onto
    /// the standing leg and follows a parabola in flight. Speed and position match
    /// at both ends. A walk has no flight, so this vanishes.
    pub fn spring(&self, stride_s: f32) -> f32 {
        let step_s = 0.5 * finite(stride_s, 0.).clamp(0., 2.);
        let stance = 2. * self.contact;
        // Side 0 and side 1 touch down half a stride apart.
        let u = (self.strike / PI).rem_euclid(1.);
        let half_air = 0.5 * (1. - stance) * step_s;
        if u <= stance {
            -GRAVITY * half_air * stance * step_s / PI * (PI * u / stance).sin()
        } else {
            let x = 2. * (u - stance) / (1. - stance) - 1.;
            0.5 * GRAVITY * half_air * half_air * (1. - x * x)
        }
    }
}

/// Measured shoe ends, held to a plausible foot. A cuff or a loose weight can
/// stretch the measured box.
pub(super) fn shoe_ends(heel: f32, toe: f32) -> [f32; 2] {
    if heel.is_finite() && toe.is_finite() {
        [heel.clamp(-0.12, -0.02), toe.clamp(0.08, 0.22)]
    } else {
        SHOE_ENDS_M
    }
}

/// Ankle offset of a foot pitched about its toe, or about its heel with the toes
/// up. `lever` is the ankle height over the sole, both in model metres.
pub(super) fn rocker(pitch: f32, lever: f32, [heel, toe]: [f32; 2]) -> Vec3 {
    let (sin, cos) = pitch.sin_cos();
    let along = if pitch > 0. { toe } else { heel };
    Vec3::new(
        0.,
        along * sin - lever * (1. - cos),
        along * (1. - cos) + lever * sin,
    )
}

/// The part of `x` above zero, rounded within `width` of it.
pub(super) fn soft_over(x: f32, width: f32) -> f32 {
    if x >= width {
        x
    } else if x <= -width {
        0.
    } else {
        (x + width).powi(2) / (4. * width)
    }
}

fn finite(x: f32, or: f32) -> f32 {
    if x.is_finite() { x } else { or }
}

// Monotone cubic through periodic keys, as SciPy's PCHIP. It never overshoots a
// key, so a flat sole stays flat. The keys start at 0 and end at 1.
fn keyed(keys: &[(f32, f32)], u: f32) -> f32 {
    let last = keys.len() - 1;
    let u = u.clamp(0., 1.);
    let i = keys.partition_point(|k| k.0 <= u).clamp(1, last) - 1;
    let width = |i: usize| keys[i + 1].0 - keys[i].0;
    let slope = |i: usize| (keys[i + 1].1 - keys[i].1) / width(i);
    let tangent = |i: usize| {
        let (before, after) = (if i == 0 { last - 1 } else { i - 1 }, i % last);
        let (a, b) = (slope(before), slope(after));
        if a * b <= 0. {
            return 0.;
        }
        let (wide, thin) = (width(after), width(before));
        let (wa, wb) = (2. * wide + thin, wide + 2. * thin);
        (wa + wb) / (wa / a + wb / b)
    };
    let h = width(i);
    let x = (u - keys[i].0) / h;
    let (a, b) = (keys[i].1, keys[i + 1].1);
    let (ta, tb) = (tangent(i) * h, tangent(i + 1) * h);
    let bend = 2. * (a - b) + ta + tb;
    a + x * (ta + x * (-3. * (a - b) - 2. * ta - tb + x * bend))
}

#[cfg(test)]
mod tests {
    use super::*;

    const TOP_MPS: f32 = 4.5;
    const WALK_MPS: f32 = 1.55;

    fn cadence(phase: f32, speed: f32) -> Cadence {
        let run = smooth((speed - WALK_MPS) / (TOP_MPS - WALK_MPS));
        Cadence::new(phase, speed, run, 0.5 - 0.2 * run, TOP_MPS)
    }

    fn phases(count: usize) -> impl Iterator<Item = f32> {
        (0..count).map(move |i| TAU * i as f32 / count as f32)
    }

    fn values(at: &Cadence, t: f32) -> Vec<f32> {
        let trunk = at.trunk();
        let mut out = vec![trunk.sway, at.foot_pitch(t), at.pivot(t), at.spring(0.6)];
        for turn in [trunk.hips, trunk.chest, trunk.head] {
            out.extend([turn.pitch, turn.yaw, turn.roll]);
        }
        for side in 0..2 {
            let arm = at.arm(side, 1.);
            out.extend([arm.swing, arm.elbow, arm.out, arm.inward]);
        }
        out
    }

    #[test]
    fn half_a_stride_mirrors_the_body() {
        for speed in [0.5, WALK_MPS, 3., 3.9, TOP_MPS] {
            for phase in phases(48) {
                let (now, then) = (cadence(phase, speed), cadence(phase + PI, speed));
                let (a, b) = (now.trunk(), then.trunk());
                let near = |a: f32, b: f32| assert!((a - b).abs() < 1e-4, "{a} {b}");
                for (a, b) in [(a.hips, b.hips), (a.chest, b.chest), (a.head, b.head)] {
                    near(a.pitch, b.pitch);
                    near(a.yaw, -b.yaw);
                    near(a.roll, -b.roll);
                }
                near(a.sway, -b.sway);
                let (a, b) = (now.arm(0, 1.), then.arm(1, 1.));
                near(a.swing, b.swing);
                near(a.elbow, b.elbow);
                near(a.out, b.out);
                near(a.inward, b.inward);
                near(now.spring(0.5), then.spring(0.5));
            }
        }
    }

    // The pelvis moves over the standing foot and rises on that side, so the
    // other hip drops. The chest turns and tilts against it.
    #[test]
    fn the_pelvis_rides_over_the_standing_leg() {
        for speed in [WALK_MPS, 3., TOP_MPS] {
            let stance = cadence(0.25 * TAU, speed).trunk();
            assert!((0.008..0.03).contains(&stance.sway), "{speed} {stance:?}");
            assert!(stance.hips.roll > 0.03 && stance.chest.roll < -0.01);
            let (mut hips, mut chest) = (0_f32, 0_f32);
            let mut product = 0.;
            for phase in phases(48) {
                let trunk = cadence(phase, speed).trunk();
                hips = hips.max(trunk.hips.yaw.abs());
                chest = chest.max(trunk.chest.yaw.abs());
                product += trunk.hips.yaw * trunk.chest.yaw;
            }
            assert!(product < 0. && hips > 0.1 && chest > 0.08, "{speed}");
        }
    }

    #[test]
    fn elbows_close_from_walk_to_run_to_sprint() {
        let bend = |speed| {
            let sum: f32 = phases(48).map(|p| cadence(p, speed).arm(0, 1.).elbow).sum();
            (sum / 48.).to_degrees()
        };
        let mut old = bend(0.);
        assert!((14. ..16.).contains(&old));
        for i in 1..=90 {
            let now = bend(i as f32 * 0.05);
            // The run carries its elbows at up to 85.8 degrees, the sprint at 84.
            assert!(now > old - 0.5 && now < old + 4., "{i}: {old} to {now}");
            old = now;
        }
        assert!((83. ..86.).contains(&old));
    }

    #[test]
    fn speed_and_phase_change_every_curve_smoothly() {
        const SPEED_STEP: f32 = 0.01;
        for i in 0..450 {
            let speed = i as f32 * SPEED_STEP;
            for phase in phases(24) {
                let t = phase / TAU;
                let now = values(&cadence(phase, speed), t);
                let faster = values(&cadence(phase, speed + SPEED_STEP), t);
                let later = values(&cadence(phase + 0.01, speed), t + 0.01 / TAU);
                for (k, a) in now.iter().enumerate() {
                    // Radians, metres or a share, for 0.01 m/s and 0.01 rad.
                    let (by_speed, by_phase) = ((faster[k] - a).abs(), (later[k] - a).abs());
                    assert!(by_speed < 0.03, "{speed} m/s, value {k}: {by_speed}");
                    assert!(by_phase < 0.05, "{speed} m/s, value {k}: {by_phase}");
                }
            }
        }
    }

    #[test]
    fn a_running_sole_is_flat_in_stance_and_a_walking_one_rolls_over_it() {
        let run = cadence(0., TOP_MPS);
        assert!((0..=30).all(|i| run.foot_pitch(i as f32 * 0.01) == 0.));
        let heel_up = (30..=100).map(|i| run.foot_pitch(i as f32 * 0.01));
        assert!((0.6..1.).contains(&heel_up.fold(0., f32::max)));
        let walk = cadence(0., WALK_MPS);
        assert!(walk.foot_pitch(0.) < -0.05);
        assert!((12..=33).all(|i| walk.foot_pitch(i as f32 * 0.01).abs() < 1e-3));
        assert!(walk.foot_pitch(0.5) > 0.2);
        for at in [run, walk] {
            assert!((at.foot_pitch(0.) - at.foot_pitch(1.)).abs() < 1e-5);
            assert!((at.pivot(0.), at.pivot(1.)) == (1., 1.));
        }
    }

    #[test]
    fn the_spring_leaves_and_meets_the_ground_at_one_speed() {
        const STRIDE_S: f32 = 0.489;
        const DP: f32 = 0.001;
        let height = |strike: f32| cadence(strike + 0.2 * PI, TOP_MPS).spring(STRIDE_S);
        // Touchdown, toe-off, and the lowest and highest points between them.
        for at in [0., 0.6 * PI] {
            assert!(height(at + 1e-4).abs() < 1e-3);
            let before = height(at - DP) - height(at - 2. * DP);
            let after = height(at + 2. * DP) - height(at + DP);
            assert!(
                (before - after).abs() < 0.1 * before.abs(),
                "{before} {after}"
            );
        }
        assert!((-0.025..-0.015).contains(&height(0.3 * PI)));
        assert!((0.008..0.015).contains(&height(0.8 * PI)));
        assert!(phases(48).all(|p| cadence(p, WALK_MPS).spring(0.8).abs() < 1e-6));
    }

    #[test]
    fn bad_inputs_stay_finite_and_bounded() {
        let bad = [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 1e30, -1e30, 0.];
        for phase in bad {
            for speed in bad {
                for other in bad {
                    let at = Cadence::new(phase, speed, other, other, TOP_MPS);
                    for value in values(&at, other).into_iter().chain([at.spring(other)]) {
                        assert!(value.is_finite() && value.abs() < 3., "{at:?} {value}");
                    }
                }
            }
        }
    }

    #[test]
    fn a_rocker_keeps_its_pivot_on_the_ground() {
        const LEVER: f32 = 0.09;
        let ends = shoe_ends(-0.044, 0.184);
        for pitch in [-0.3, -0.1, 0., 0.2, 0.7_f32] {
            let along = ends[usize::from(pitch > 0.)];
            let from_ankle = Vec3::new(0., -LEVER, along);
            let turned = bevy::math::Quat::from_rotation_x(pitch) * from_ankle;
            assert!((rocker(pitch, LEVER, ends) + turned - from_ankle).length() < 1e-6);
        }
        assert_eq!(ends, [-0.044, 0.184]);
        assert_eq!(shoe_ends(-0.3, 0.9), [-0.12, 0.22]);
        assert_eq!(shoe_ends(f32::INFINITY, 0.), SHOE_ENDS_M);
        assert_eq!((soft_over(-1., 0.1), soft_over(1., 0.1)), (0., 1.));
        assert!((soft_over(0.1, 0.1) - 0.1).abs() < 1e-6);
    }
}
