//! Model-space humanoid poses. Only the VRM child is written. The actor's
//! interpolated feet and the terrain under them are presentation inputs.
use crate::{
    Player, Resident, Valley,
    expression::Reply,
    secondary::{Response, STEP_S},
};
use bevy::{
    app::AnimationSystems,
    light::NotShadowCaster,
    math::Affine3A,
    mesh::skinning::{SkinnedMesh, SkinnedMeshInverseBindposes},
    prelude::*,
};
use bevy_vrm1::prelude::*;
use elnath_sim::{Task, combat::CombatActionState};
use std::f32::consts::{PI, TAU};

#[path = "ajian_gait.rs"]
mod ajian_gait;
#[path = "ajian_skills.rs"]
mod ajian_skills;
#[path = "ajian_turn.rs"]
mod ajian_turn;
#[path = "carried_props.rs"]
mod carried_props;
#[path = "gesture_track.rs"]
mod gesture_track;
#[path = "hand_pose.rs"]
mod hand_pose;
use crate::ajian_gestures::Legs;
use ajian_gait::{Cadence, SHOE_ENDS_M, Turn, rocker, shoe_ends, soft_over};
use gesture_track::{Hold, Take};
pub(crate) use hand_pose::SAUCER_GRIP_M;

/// The nod and reach of an avatar that is too busy for a full gesture.
const SOCIAL_S: f32 = 0.65;
/// A gesture starts from a stand and ends once the player walks off, in m/s.
const STANDING_MPS: f32 = 0.05;
/// A gesturing palm turns away from its greeting as the arm comes down.
const PALM_PHASE: f32 = 0.85;
/// Rounds the pelvis over the change of the standing leg, in model metres.
const GESTURE_HANDOVER_M: f32 = 0.01;
const RUN_MPS: f32 = elnath_sim::MM_PER_TICK as f32 * 0.001 / STEP_S;
const WALK_MPS: f32 = 1.55;

// Critically damped rates in rad/s. Each step reaches 80% of its target in
// 3 divided by the rate: 188 ms into flight, 100 ms out of it, 125 ms into a
// crouch. The slow takeoff is what keeps a nearly straight knee under its limit.
const TAKEOFF_RATE: f32 = 16.;
// The ride speed. Input steps from rest to a run in one tick, and the legs
// take up that speed without a jump in their own. The cap spreads the gain
// evenly over a start, so the feet catch up sooner for the same peak.
const SPEED_RATE: f32 = 20.;
const SPEED_GAIN_MPS2: f32 = 22.;
// The speed that shapes the trunk and arms. They hold no foot down, so they take
// longer than the legs. At the leg rate a stop drops an elbow by 75 degrees in
// five ticks.
const POISE_RATE: f32 = 10.;
// The stride phase takes up a speed ahead of the stride length and drops it
// almost at once. A leg that keeps cycling after the actor has stopped drags
// its planted foot back.
const PACE_RATE: f32 = 24.;
const BRAKE_RATE: f32 = 100.;
// Share of the gap to the stride speed that the phase makes up at once when the
// actor moves again in the middle of a brake. Without it the feet drag for the
// whole new gain. Closing all of it snaps a leg after a five tick release.
const RESUME_SHARE: f32 = 0.7;
// Stride weight below which the legs stand and the phase cannot be seen. It
// moves a foot by less than 0.1 mm.
const REST_WEIGHT: f32 = 1e-4;
// Where a standing stride waits, in radians after a half cycle. One foot is
// halfway through its stance and pushes off, the other is already in swing.
const REST_PHASE: f32 = 2.;
const LANDING_RATE: f32 = 30.;
const PLANT_RATE: f32 = 33.;
const COAST_RATE: f32 = 16.;
const TUCK_RATE: f32 = 30.;
const CROUCH_RATE: f32 = 24.;
// The actor turns in one tick, so a reversal moves the bank's goal by up to
// 0.38 rad at once. The trunk leans there over 125 ms.
const BANK_RATE: f32 = 24.;
// 75% of the dash pose in 100 ms of the 167 ms burst, and out again through
// the 200 ms recovery.
const DASH_RATE: f32 = 27.;
// The full dash pose: pelvis drop in model metres, then radians.
const DASH_DROP_M: f32 = 0.09;
const DASH_LEAN: f32 = 0.46;
const DASH_ARM_SWEEP: f32 = 0.44;
const DASH_ARM_SPREAD: f32 = 0.18;
// The legs reach for the ground this long before a fall meets it.
const REACH_S: f32 = 0.12;
// Model metres of support difference over which the pelvis changes legs, for a
// walk and the extra for a run.
const HANDOVER_M: [f32; 2] = [0.06, 0.06];
// The extra while the reaching legs take the weight of a landing.
const LANDING_HANDOVER_M: f32 = 0.12;
// Rounds which of two bent legs is the lower one, in model metres.
const SINK_BLEND_M: f32 = 0.02;
// A foot stays flat below the first speed. From the second it rolls off as in a
// run.
const SHUFFLE_MPS: f32 = 0.5;
const JOG_MPS: f32 = 3.;
// The run's stance leg keeps this much reach in hand, in model metres.
const RUN_SLACK_M: f32 = 0.055;
// Share of the run's pelvis height that follows the spring, and the speed from
// which it does. The rest follows the reach of the legs. Below a share of about
// 0.8 a run is highest over its standing leg, as a walk is. The full spring bends
// that leg so far that it has to snap straight to push off.
const RUN_SPRING: f32 = 0.9;
const SPRING_MPS: f32 = 4.;
// How gently the swinging foot is held off the ground, in model metres.
const SCUFF_M: f32 = 0.03;
// Rounds the fold of a swing leg that cannot reach its path, in model metres. Any
// wider than the slack, and it would lift the standing foot too.
const RUN_FOLD_M: f32 = 0.04;
const _: () = assert!(RUN_FOLD_M < RUN_SLACK_M);
// Share of the head's half of a lean that a dash or a crouch gives back.
const HEAD_LEVEL: f32 = 0.48;
// Elbow flexion of an arm that hangs, and the share of any more that a dash opens.
const HANG_ELBOW: f32 = 0.26;
const DASH_ELBOW_SHARE: f32 = 0.5;
// Hip, knee and ankle pitch in flight: legs tucked, then reaching to land. The
// second row is the lead of the left leg, mirrored for the right.
const TUCK: [[f32; 3]; 2] = [[-0.68, 1.18, -0.22], [-0.28, 0.1, 0.]];
const REACH: [[f32; 3]; 2] = [[-0.22, 0.42, -0.16], [-0.06, 0., 0.]];

// Bollo (GDC 2018) quintic inertialization duration bounds, in seconds.
const MIN_INERTIAL_DURATION_S: f32 = 1e-4;
const MAX_INERTIAL_DURATION_S: f32 = 10.;

// 180-degree pivot plant-and-turn presentation constants.
/// Minimum heading reversal delta (135 deg) while moving to trigger a pivot.
pub(crate) const PIVOT_TRIGGER_RAD: f32 = 3. * PI / 4.;
/// Visual pivot completion duration (115 ms, strictly <= 120 ms visual lag).
pub(crate) const PIVOT_DURATION_S: f32 = 0.115;
const PIVOT_MIN_SPEED_MPS: f32 = 0.4;
const PIVOT_STOP_MPS: f32 = 0.05;
const PIVOT_WINDOW_S: f32 = 0.10;
const PIVOT_CROUCH_M: f32 = 0.045;

// World-space stance-foot pinning constants.
const PIN_SWING_EPS: f32 = 1e-4;
const PIN_SWING_RELEASE: f32 = 0.15;
const PIN_TELEPORT_M: f32 = 1.0;
const PIN_MAX_OFFSET_M: f32 = 0.35;
const PIN_BREAK_OFFSET_M: f32 = 0.45;
const PIN_MAX_REACH_RATIO: f32 = 0.78;
const PIN_UNPIN_S: f32 = 0.08;

/// Zero-allocation, pure-`Copy` scalar Bollo (GDC 2018) quintic inertialization
/// polynomial decaying `(x0, v0, a0)` to `(0, 0, 0)` over `duration_s` with
/// C2 boundary conditions.
///
/// Evaluated in normalized time `u = t / T` as `(1 - u)^3 (c0 + c1 u + c2 u^2)`
/// so `t >= T` converges to exact `0.0` without dividing by `T^5`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct QuinticBlend {
    c0: f32,
    c1: f32,
    c2: f32,
    duration_s: f32,
    elapsed_s: f32,
}

impl QuinticBlend {
    /// Exact C2 quintic satisfying `x(0) = x0`, `v(0) = v0`, `a(0) = a0` and
    /// `x(T) = v(T) = a(T) = 0`. Non-finite inputs or `duration_s <= 0` settle
    /// immediately to `0.0`.
    pub(crate) fn new(x0: f32, v0: f32, a0: f32, duration_s: f32) -> Self {
        if !(x0.is_finite() && v0.is_finite() && a0.is_finite() && duration_s.is_finite())
            || duration_s <= 0.
        {
            return Self::default();
        }
        let t1 = duration_s.clamp(MIN_INERTIAL_DURATION_S, MAX_INERTIAL_DURATION_S);
        let v_hat = v0 * t1;
        let a_hat = a0 * t1 * t1;
        let c0 = x0;
        let c1 = 3. * x0 + v_hat;
        let c2 = 6. * x0 + 3. * v_hat + 0.5 * a_hat;
        if !(c0.is_finite() && c1.is_finite() && c2.is_finite()) {
            return Self::default();
        }
        Self {
            c0,
            c1,
            c2,
            duration_s: t1,
            elapsed_s: 0.,
        }
    }

    /// Bollo (GDC 2018) zero-overshoot quintic: clamps duration when velocity
    /// already approaches zero (`t1 <= -5 x0 / v0`), bounds incoming velocity
    /// relative to `|x0|` under minimum-duration saturation, and clamps initial
    /// acceleration `a0` so the quadratic factor never crosses zero on `[0, T]`.
    pub(crate) fn clamped(x0: f32, v0: f32, a0: f32, duration_s: f32) -> Self {
        if !(x0.is_finite() && v0.is_finite() && a0.is_finite() && duration_s.is_finite())
            || duration_s <= 0.
        {
            return Self::default();
        }
        if x0.abs() < 1e-7 && v0.abs() < 1e-7 && a0.abs() < 1e-7 {
            return Self::default();
        }
        let sign = if x0 > 0. {
            1.
        } else if x0 < 0. {
            -1.
        } else if v0 > 0. {
            1.
        } else if v0 < 0. {
            -1.
        } else if a0 >= 0. {
            1.
        } else {
            -1.
        };
        let sx0 = x0 * sign;
        let mut sv0 = v0 * sign;
        let sa0 = a0 * sign;
        let mut t1 = duration_s.clamp(MIN_INERTIAL_DURATION_S, MAX_INERTIAL_DURATION_S);
        // Leave a small margin below 5.0 so f32 rounding in Q(u) near u = 1
        // cannot dip across zero.
        const MAX_APPROACH_FACTOR: f32 = 4.999;
        if sv0 < 0. {
            let max_t = if sx0 > 0. {
                (-MAX_APPROACH_FACTOR * sx0 / sv0)
                    .clamp(MIN_INERTIAL_DURATION_S, MAX_INERTIAL_DURATION_S)
            } else {
                MIN_INERTIAL_DURATION_S
            };
            t1 = t1.min(max_t);
            let min_sv0 = -MAX_APPROACH_FACTOR * sx0 / t1;
            sv0 = sv0.max(min_sv0);
        }
        let sa0_min = (-20. * sx0 - 8. * sv0 * t1) / (t1 * t1);
        if !sa0_min.is_finite() {
            return Self::default();
        }
        let clamped_sa0 = if sv0 <= 0. {
            sa0.clamp(sa0_min, sa0_min.max(0.))
        } else {
            sa0.max(sa0_min)
        };
        let mut blend = Self::new(x0, sv0 * sign, clamped_sa0 * sign, t1);
        if blend.is_active() {
            let q1 = (blend.c0 + blend.c1 + blend.c2) * sign;
            if q1 < 0. {
                blend.c2 -= q1 * sign;
            }
        }
        blend
    }

    pub(crate) fn is_active(&self) -> bool {
        self.duration_s > 0. && self.elapsed_s < self.duration_s
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn duration_s(&self) -> f32 {
        self.duration_s
    }

    pub(crate) fn progress(&self) -> f32 {
        if self.duration_s > 0. {
            (self.elapsed_s / self.duration_s).clamp(0., 1.)
        } else {
            1.
        }
    }

    pub(crate) fn advance(&mut self, dt_s: f32) {
        if !dt_s.is_finite() || dt_s <= 0. || !self.is_active() {
            return;
        }
        let elapsed = self.elapsed_s + dt_s;
        // Eight 10 ms ticks can sum to one f32 step below 80 ms. Close
        // the endpoint instead of holding a release for an extra frame.
        self.elapsed_s = if self.duration_s - elapsed <= self.duration_s * f32::EPSILON {
            self.duration_s
        } else {
            elapsed
        };
    }

    pub(crate) fn value(&self) -> f32 {
        if !self.is_active() {
            return 0.;
        }
        let u = (self.elapsed_s / self.duration_s).clamp(0., 1.);
        let s = 1. - u;
        s * s * s * (self.c0 + u * (self.c1 + u * self.c2))
    }

    pub(crate) fn velocity(&self) -> f32 {
        if !self.is_active() {
            return 0.;
        }
        let u = (self.elapsed_s / self.duration_s).clamp(0., 1.);
        let s = 1. - u;
        let p0 = self.c1 - 3. * self.c0;
        let p1 = 2. * self.c2 - 4. * self.c1;
        let p2 = -5. * self.c2;
        s * s * (p0 + u * (p1 + u * p2)) / self.duration_s
    }

    pub(crate) fn acceleration(&self) -> f32 {
        if !self.is_active() {
            return 0.;
        }
        let u = (self.elapsed_s / self.duration_s).clamp(0., 1.);
        let s = 1. - u;
        let p0 = self.c1 - 3. * self.c0;
        let p1 = 2. * self.c2 - 4. * self.c1;
        let p2 = -5. * self.c2;
        let q0 = p1 - 2. * p0;
        let q1 = 2. * p2 - 3. * p1;
        let q2 = -4. * p2;
        s * (q0 + u * (q1 + u * q2)) / (self.duration_s * self.duration_s)
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn reset(&mut self) {
        *self = Self::default();
    }
}

/// Scalar Bollo quintic inertializer that composes mid-blend discontinuities
/// with any remaining offset, velocity, and acceleration.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) struct Inertializer {
    blend: QuinticBlend,
}

#[cfg_attr(not(test), allow(dead_code))]
impl Inertializer {
    pub(crate) fn trigger(&mut self, delta_x: f32, delta_v: f32, duration_s: f32) {
        if !(delta_x.is_finite() && delta_v.is_finite() && duration_s.is_finite()) {
            self.blend.reset();
            return;
        }
        let x0 = self.blend.value() + delta_x;
        let v0 = self.blend.velocity() + delta_v;
        let a0 = self.blend.acceleration();
        self.blend = QuinticBlend::clamped(x0, v0, a0, duration_s);
    }

    pub(crate) fn advance(&mut self, dt_s: f32) {
        self.blend.advance(dt_s);
    }

    pub(crate) fn offset(&self) -> f32 {
        self.blend.value()
    }

    pub(crate) fn velocity(&self) -> f32 {
        self.blend.velocity()
    }

    pub(crate) fn acceleration(&self) -> f32 {
        self.blend.acceleration()
    }

    pub(crate) fn is_active(&self) -> bool {
        self.blend.is_active()
    }

    pub(crate) fn reset(&mut self) {
        self.blend.reset();
    }
}

/// Zero-allocation, pure-`Copy` 3D vector Bollo quintic inertializer.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) struct Vec3Inertializer {
    axes: [QuinticBlend; 3],
}

#[cfg_attr(not(test), allow(dead_code))]
impl Vec3Inertializer {
    pub(crate) fn new(x0: Vec3, v0: Vec3, a0: Vec3, duration_s: f32) -> Self {
        Self {
            axes: [
                QuinticBlend::new(x0.x, v0.x, a0.x, duration_s),
                QuinticBlend::new(x0.y, v0.y, a0.y, duration_s),
                QuinticBlend::new(x0.z, v0.z, a0.z, duration_s),
            ],
        }
    }

    pub(crate) fn clamped(x0: Vec3, v0: Vec3, a0: Vec3, duration_s: f32) -> Self {
        Self {
            axes: [
                QuinticBlend::clamped(x0.x, v0.x, a0.x, duration_s),
                QuinticBlend::clamped(x0.y, v0.y, a0.y, duration_s),
                QuinticBlend::clamped(x0.z, v0.z, a0.z, duration_s),
            ],
        }
    }

    pub(crate) fn advance(&mut self, dt_s: f32) {
        for axis in &mut self.axes {
            axis.advance(dt_s);
        }
    }

    pub(crate) fn value(&self) -> Vec3 {
        Vec3::new(
            self.axes[0].value(),
            self.axes[1].value(),
            self.axes[2].value(),
        )
    }

    pub(crate) fn velocity(&self) -> Vec3 {
        Vec3::new(
            self.axes[0].velocity(),
            self.axes[1].velocity(),
            self.axes[2].velocity(),
        )
    }

    pub(crate) fn acceleration(&self) -> Vec3 {
        Vec3::new(
            self.axes[0].acceleration(),
            self.axes[1].acceleration(),
            self.axes[2].acceleration(),
        )
    }

    pub(crate) fn is_active(&self) -> bool {
        self.axes.iter().any(QuinticBlend::is_active)
    }
}

/// Zero-allocation, pure-`Copy` quaternion Bollo quintic inertializer decaying a
/// shortest-arc rotation offset to `Quat::IDENTITY` along its axis.
#[derive(Clone, Copy, Debug, PartialEq)]
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) struct QuatInertializer {
    axis: Vec3,
    angle: QuinticBlend,
}

impl Default for QuatInertializer {
    fn default() -> Self {
        Self {
            axis: Vec3::Y,
            angle: QuinticBlend::default(),
        }
    }
}

#[cfg_attr(not(test), allow(dead_code))]
impl QuatInertializer {
    pub(crate) fn new(delta: Quat, angular_vel: Vec3, angular_acc: Vec3, duration_s: f32) -> Self {
        Self::build(delta, angular_vel, angular_acc, duration_s, false)
    }

    pub(crate) fn clamped(
        delta: Quat,
        angular_vel: Vec3,
        angular_acc: Vec3,
        duration_s: f32,
    ) -> Self {
        Self::build(delta, angular_vel, angular_acc, duration_s, true)
    }

    fn build(
        delta: Quat,
        angular_vel: Vec3,
        angular_acc: Vec3,
        duration_s: f32,
        clamp: bool,
    ) -> Self {
        if !(delta.is_finite()
            && angular_vel.is_finite()
            && angular_acc.is_finite()
            && duration_s.is_finite())
            || duration_s <= 0.
        {
            return Self::default();
        }
        let norm = if delta.length_squared() > 1e-12 {
            delta.normalize()
        } else {
            Quat::IDENTITY
        };
        let shortest = if norm.w < 0. { -norm } else { norm };
        let (axis, theta) = shortest.to_axis_angle();
        let unit_axis = axis
            .try_normalize()
            .or_else(|| angular_vel.try_normalize())
            .unwrap_or(Vec3::Y);
        let v0 = angular_vel.dot(unit_axis);
        let a0 = angular_acc.dot(unit_axis);
        let angle = if clamp {
            QuinticBlend::clamped(theta, v0, a0, duration_s)
        } else {
            QuinticBlend::new(theta, v0, a0, duration_s)
        };
        Self {
            axis: unit_axis,
            angle,
        }
    }

    pub(crate) fn advance(&mut self, dt_s: f32) {
        self.angle.advance(dt_s);
    }

    pub(crate) fn value(&self) -> Quat {
        if !self.angle.is_active() {
            return Quat::IDENTITY;
        }
        let theta = self.angle.value();
        if theta.is_finite() && self.axis.is_normalized() {
            Quat::from_axis_angle(self.axis, theta)
        } else {
            Quat::IDENTITY
        }
    }

    pub(crate) fn angle_rad(&self) -> f32 {
        self.angle.value()
    }

    pub(crate) fn angular_speed_rad_s(&self) -> f32 {
        self.angle.velocity()
    }

    pub(crate) fn angular_accel_rad_s2(&self) -> f32 {
        self.angle.acceleration()
    }

    pub(crate) fn is_active(&self) -> bool {
        self.angle.is_active()
    }
}

const PIVOT_HISTORY_CAP: usize = 32;

#[derive(Clone, Copy, Debug, Default)]
struct PivotSample {
    yaw_rad: f32,
    age_s: f32,
}

/// Presentation-only 180-degree pivot plant-and-turn state. Detects rapid
/// heading reversals (`>= 135 deg`) while moving within a bounded,
/// non-refreshing `100 ms` window and decays the visual yaw offset over
/// `<= 120 ms` using Bollo quintic inertialization (`0`-tick simulation delay).
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct PivotTurn {
    yaw_blend: QuinticBlend,
    steering_offset: f32,
    samples: [PivotSample; PIVOT_HISTORY_CAP],
    head: usize,
    turn_sign: f32,
}

fn wrap_pi(angle: f32) -> f32 {
    if !angle.is_finite() {
        return 0.;
    }
    let wrapped = (angle + PI).rem_euclid(TAU) - PI;
    if wrapped.is_finite() { wrapped } else { 0. }
}

impl PivotTurn {
    /// Returns the turn in radians on the tick that plants a reversal.
    pub(crate) fn update(
        &mut self,
        speed_mps: f32,
        yaw_delta_rad: f32,
        dt_s: f32,
        cancel: bool,
    ) -> Option<f32> {
        if !(speed_mps.is_finite() && yaw_delta_rad.is_finite()) {
            self.reset();
            return None;
        }
        let dt = if dt_s.is_finite() && dt_s > 0. {
            dt_s
        } else {
            0.
        };
        if cancel {
            self.reset();
            return None;
        }
        let before = self.yaw_offset_rad();
        let blending = self.yaw_blend.is_active() || self.steering_offset != 0.;
        self.steering_offset = 0.;
        let dy = wrap_pi(yaw_delta_rad);
        self.yaw_blend.advance(dt);
        let stopped = speed_mps < PIVOT_STOP_MPS;
        if stopped {
            // Stop planting immediately, but let the visible heading finish.
            self.samples = [PivotSample::default(); PIVOT_HISTORY_CAP];
            self.head = 0;
            self.turn_sign = 0.;
        }
        if !self.yaw_blend.is_active() {
            self.turn_sign = 0.;
        }
        for sample in &mut self.samples {
            if sample.yaw_rad != 0. {
                sample.age_s += dt;
                if !sample.age_s.is_finite() || sample.age_s > PIVOT_WINDOW_S {
                    *sample = PivotSample::default();
                }
            }
        }
        if !stopped && dy.abs() > 0.05 {
            for sample in &mut self.samples {
                if sample.yaw_rad * dy < 0. {
                    *sample = PivotSample::default();
                }
            }
            self.samples[self.head] = PivotSample {
                yaw_rad: dy,
                age_s: 0.,
            };
            self.head = (self.head + 1) % PIVOT_HISTORY_CAP;
        }
        let accum_yaw: f32 = self.samples.iter().map(|s| s.yaw_rad).sum();
        let reversal = speed_mps >= PIVOT_MIN_SPEED_MPS && accum_yaw.abs() >= PIVOT_TRIGGER_RAD;
        // History detects a plant. Only this tick's actor turn needs cancelling:
        // subtracting earlier deltas again rewinds a two-tick turn by 90 degrees.
        // Ease sharp turns even before they qualify for a full plant.
        if reversal || (!stopped && dy.abs() >= PI / 6.) {
            let remaining = wrap_pi(self.yaw_blend.value() - dy);
            self.yaw_blend = QuinticBlend::clamped(remaining, 0., 0., PIVOT_DURATION_S);
        }
        if blending {
            // Carry excess travel into the next tick without restarting
            // the crouch, bank or quintic clock for small steering changes.
            let step = wrap_pi(dy + self.yaw_blend.value() - before);
            let limit = 1.875 * PI / PIVOT_DURATION_S * dt;
            self.steering_offset = step.clamp(-limit, limit) - step;
        }
        if reversal {
            self.turn_sign = accum_yaw.signum();
            self.samples = [PivotSample::default(); PIVOT_HISTORY_CAP];
            self.head = 0;
        }
        reversal.then_some(accum_yaw)
    }

    pub(crate) fn is_active(&self) -> bool {
        self.turn_sign != 0. && self.yaw_blend.is_active()
    }

    pub(crate) fn yaw_offset_rad(&self) -> f32 {
        wrap_pi(self.yaw_blend.value() + self.steering_offset)
    }

    pub(crate) fn crouch_drop_m(&self) -> f32 {
        if self.is_active() {
            PIVOT_CROUCH_M * (PI * self.yaw_blend.progress()).sin().powi(2)
        } else {
            0.
        }
    }

    pub(crate) fn reset(&mut self) {
        *self = Self::default();
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct FootPin {
    locked: bool,
    world_pos: Vec3,
    // Off the stride, in the frame of the visible heading.
    last_offset_xz: Vec2,
    release: [QuinticBlend; 2],
    release_weight: QuinticBlend,
}

/// World-space stance-foot pinning state per skeleton. Locks each foot's world
/// position during planted stance phases to suppress foot slide, releases
/// smoothly via Bollo quintic inertialization during swing, and clamps/resets
/// across jumps, dashes, or teleports. Zero heap allocations (`Copy`).
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct FootPinState {
    feet: [FootPin; 2],
    last_actor_pos: Vec3,
    last_phase: f32,
    last_speed: f32,
    last_dash: f32,
    initialized: bool,
    has_gait_sample: bool,
    actor_moved: bool,
    stationary_gait_steps: u8,
    heading: Quat,
    turning: bool,
    // The Foot-IK weight each leg was last posed with.
    #[cfg(test)]
    ik_weights: [f32; 2],
}

impl FootPinState {
    pub(crate) fn reset(&mut self) {
        self.feet = [FootPin::default(); 2];
        self.has_gait_sample = false;
        self.actor_moved = false;
        self.stationary_gait_steps = 0;
    }

    /// Sets the visible heading against the actor's. The actor turns in one tick
    /// and the body follows over a pivot. A foot held in the world meanwhile
    /// would wind its leg around the hip, so both step round with the body.
    pub(crate) fn face(&mut self, heading: Quat, turning: bool) {
        self.heading = heading;
        self.turning = turning;
    }

    /// Updates tracked actor translation and detects teleports (`> 1.0 m` in a
    /// single step) or non-finite transforms. Returns `(teleported, delta)`.
    pub(crate) fn step_actor(&mut self, actor_pos: Vec3, actor_rot: Quat) -> (bool, Vec3) {
        if !actor_pos.is_finite() || !actor_rot.is_normalized() {
            self.reset();
            self.initialized = false;
            return (true, Vec3::ZERO);
        }
        if !self.initialized {
            self.last_actor_pos = actor_pos;
            self.initialized = true;
            self.reset();
            return (false, Vec3::ZERO);
        }
        let delta = actor_pos - self.last_actor_pos;
        self.last_actor_pos = actor_pos;
        if !delta.is_finite() || delta.length_squared() > PIN_TELEPORT_M * PIN_TELEPORT_M {
            self.reset();
            return (true, delta);
        }
        (false, delta)
    }

    /// Detects a stationary treadmill (gait state advancing while actor
    /// translation stays fixed) without clearing pins across duplicate
    /// presentation frames (e.g. 120/144 Hz rendering against 60 Hz sim).
    pub(crate) fn detect_treadmill(
        &mut self,
        moving: bool,
        phase: f32,
        speed: f32,
        dash: f32,
        actor_step: Vec3,
    ) -> bool {
        let finite = phase.is_finite() && speed.is_finite() && dash.is_finite();
        let moved_xz = actor_step.xz().length_squared() >= 1e-10;
        if moved_xz {
            self.actor_moved = true;
            self.stationary_gait_steps = 0;
            if finite {
                self.last_phase = phase;
                self.last_speed = speed;
                self.last_dash = dash;
                self.has_gait_sample = true;
            }
            return false;
        }
        if !finite {
            return false;
        }
        let gait_changed = self.has_gait_sample
            && ((phase - self.last_phase).abs() > 1e-6
                || (speed - self.last_speed).abs() > 1e-6
                || (dash - self.last_dash).abs() > 1e-6);
        self.last_phase = phase;
        self.last_speed = speed;
        self.last_dash = dash;
        self.has_gait_sample = true;
        if !moving {
            self.stationary_gait_steps = 0;
            return false;
        }
        if !gait_changed {
            // Duplicate presentation frame at the same simulation tick: preserve pins.
            return false;
        }
        self.stationary_gait_steps = self.stationary_gait_steps.saturating_add(1);
        let threshold = if self.actor_moved { 3 } else { 1 };
        self.stationary_gait_steps >= threshold
    }

    #[cfg(test)]
    pub(crate) fn is_locked(&self, side: usize) -> bool {
        self.feet.get(side).is_some_and(|p| p.locked)
    }

    /// Share of the Foot-IK a lifted foot still keeps: 1 at liftoff, exactly 0
    /// once its release has run out.
    pub(crate) fn release_weight(&self, side: usize) -> f32 {
        self.feet
            .get(side)
            .map_or(0., |p| p.release_weight.value().clamp(0., 1.))
    }

    #[cfg(test)]
    pub(crate) fn is_releasing(&self, side: usize) -> bool {
        self.feet.get(side).is_some_and(|p| {
            p.release[0].is_active() || p.release[1].is_active() || p.release_weight.is_active()
        })
    }

    /// Resolves the model-space XZ target for foot `side`.
    #[expect(
        clippy::too_many_arguments,
        reason = "pure Copy pin step with explicit frame inputs"
    )]
    pub(crate) fn resolve_foot(
        &mut self,
        side: usize,
        planted: bool,
        treadmill: bool,
        force_release: bool,
        nominal_local: Vec3,
        hip_local_xz: Vec2,
        max_horiz_reach_m: f32,
        actor_pos: Vec3,
        actor_rot: Quat,
        scale: f32,
        dt_s: f32,
    ) -> Vec2 {
        let nominal_xz = Vec2::new(nominal_local.x, nominal_local.z);
        let Some(pin) = self.feet.get_mut(side) else {
            return nominal_xz;
        };
        if force_release
            || treadmill
            || !nominal_local.is_finite()
            || !hip_local_xz.is_finite()
            || !actor_pos.is_finite()
            || !actor_rot.is_normalized()
            || !scale.is_finite()
            || scale <= 0.
        {
            *pin = FootPin::default();
            return nominal_xz;
        }
        let dt = if dt_s.is_finite() && dt_s > 0. {
            dt_s
        } else {
            0.
        };
        let reach = max_horiz_reach_m.max(0.05);
        if planted && !self.turning && !pin.release_weight.is_active() {
            if !pin.locked {
                pin.world_pos = actor_pos + actor_rot * (nominal_local * scale);
                pin.locked = true;
                pin.last_offset_xz = Vec2::ZERO;
                pin.release = [QuinticBlend::default(); 2];
                pin.release_weight = QuinticBlend::default();
                return nominal_xz;
            }
            let pinned_local = actor_rot.inverse() * (pin.world_pos - actor_pos) / scale;
            let raw_offset = Vec2::new(
                pinned_local.x - nominal_local.x,
                pinned_local.z - nominal_local.z,
            );
            if raw_offset.length() <= PIN_BREAK_OFFSET_M {
                let candidate = nominal_xz + raw_offset.clamp_length_max(PIN_MAX_OFFSET_M);
                let target = hip_local_xz + (candidate - hip_local_xz).clamp_length_max(reach);
                pin.last_offset_xz = turned_xz(self.heading.inverse(), target - nominal_xz);
                return target;
            }
        }
        // A reach break and a liftoff share one release. Even a zero-offset
        // release owns the foot until its weight has run down.
        if pin.locked {
            pin.locked = false;
            pin.release = pin
                .last_offset_xz
                .to_array()
                .map(|x| QuinticBlend::clamped(x, 0., 0., PIN_UNPIN_S));
            pin.release_weight = QuinticBlend::new(1., 0., 0., PIN_UNPIN_S);
            pin.last_offset_xz = Vec2::ZERO;
        }
        pin.release[0].advance(dt);
        pin.release[1].advance(dt);
        pin.release_weight.advance(dt);
        let offset = Vec2::new(pin.release[0].value(), pin.release[1].value());
        nominal_xz + turned_xz(self.heading, offset)
    }
}

fn turned_xz(by: Quat, v: Vec2) -> Vec2 {
    (by * Vec3::new(v.x, 0., v.y)).xz()
}

pub fn register(app: &mut App) {
    std::sync::LazyLock::force(&ajian_gait::LIFT);
    carried_props::register(app);
    if app.world().contains_resource::<Assets<Mesh>>() {
        app.add_systems(Update, bind).add_systems(
            Update,
            lighten
                .after(bind)
                .run_if(resource_exists::<crate::detail::Effects>),
        );
    }
    app.init_resource::<ClipPose>()
        .add_systems(PostUpdate, restore_clip.before(AnimationSystems))
        .add_systems(
            PostUpdate,
            pose.in_set(Posed)
                .after(AnimationSystems)
                .after(restore_clip)
                .before(TransformSystems::Propagate),
        );
}

/// The gait has posed every body. Turns on top of it run after this.
#[derive(SystemSet, Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct Posed;

pub(crate) fn react(
    mut cues: MessageReader<Reply>,
    mut products: MessageReader<crate::sound::Cue>,
    actors: Query<(Has<Player>, Option<&Resident>)>,
    mut rigs: Query<(&ChildOf, &mut Response)>,
) {
    // A second reader of confirmed results, independent of audio playback.
    use crate::sound::Cue;
    for product in products.read() {
        let held = match product {
            Cue::Gather => hand_pose::Held::Bundle,
            Cue::Forge => hand_pose::Held::Tool,
            _ => continue,
        };
        for (parent, mut response) in &mut rigs {
            if matches!(actors.get(parent.parent()), Ok((true, _))) {
                response.gait.hands.carry(held);
            }
        }
    }
    for cue in cues.read() {
        for (parent, mut response) in &mut rigs {
            let Ok((player, resident)) = actors.get(parent.parent()) else {
                continue;
            };
            // The addressed resident says the line, as `expression` does.
            if resident.is_some_and(|r| r.slot == cue.slot) {
                response.gait.gestures.talk(&cue.line);
            } else if player {
                response.gait.gestures.acknowledge(&cue.line);
            }
            if player || resident.is_some_and(|r| r.slot == cue.slot) {
                response.gait.gestures.ask(match (cue.happy, player) {
                    (false, _) => Take::Wave,
                    (true, true) => Take::Offer,
                    (true, false) => Take::Bow,
                });
            }
        }
    }
}

/// Guard weights at which the two ways round to a heading look different.
const GUARD_SEAM_WEIGHTS: std::ops::Range<f32> = 0.001..0.999;

/// Upper body layer for every player in a fight. Skills and techniques share fighter phases.
/// Keep the practice dummy's separate hitstop clock untouched.
#[derive(Default, Debug)]
struct CombatPose {
    weights: [f32; 4],
    rates: [f32; 4],
    recovery_ticks: u8,
    guard_yaw: Option<f32>,
    // The turn towards `guard_yaw` last drawn, before its weight.
    guard_error: Option<f32>,
}

impl CombatPose {
    fn advance(&mut self, action: CombatActionState) {
        use CombatActionState::*;
        // The defended half-circle is fixed in world space, independent of
        // travel. Keep its direction through the guard's fade-out.
        if let Guard { facing: [x, z], .. } = action {
            self.guard_yaw = (x != 0 || z != 0).then(|| f32::from(x).atan2(f32::from(z)));
            // A guard raised from rest takes the short way round.
            if self.weights[2] < GUARD_SEAM_WEIGHTS.start {
                self.guard_error = None;
            }
        }
        let recovery = matches!(action, Recovery { punishable: true });
        self.recovery_ticks = if recovery {
            self.recovery_ticks.saturating_add(1)
        } else {
            0
        };
        // Keep the extension into early recovery even if a network sample
        // skipped the brief active phase. A held recovery cannot retrigger it.
        let targets = [
            matches!(action, Startup),
            matches!(action, Active) || (1..=2).contains(&self.recovery_ticks),
            matches!(action, Guard { .. }),
            matches!(action, Staggered { .. } | GuardBroken { .. }),
        ];
        const RESPONSE_RAD_S: f32 = 44.;
        for ((weight, rate), target) in self.weights.iter_mut().zip(&mut self.rates).zip(targets) {
            settle(weight, rate, f32::from(target), RESPONSE_RAD_S);
        }
    }

    fn weight(&self) -> f32 {
        self.weights.iter().sum::<f32>().clamp(0., 1.)
    }

    /// The share of the turn from `visible` to the guarded heading.
    fn guard_turn(&mut self, visible: f32) -> f32 {
        let Some(guard_yaw) = self.guard_yaw else {
            return 0.;
        };
        let weight = self.weights[2];
        let error = wrap_pi(guard_yaw - visible);
        // A partly raised guard keeps turning the way it started when the actor
        // passes behind it. The other way round is a jump of up to a full turn.
        let error = match self.guard_error {
            Some(last) if GUARD_SEAM_WEIGHTS.contains(&weight) => last + wrap_pi(error - last),
            _ => error,
        };
        self.guard_error = Some(error);
        error * weight
    }

    fn apply(&self, rig: &Skeleton, mut apply: impl FnMut(Joint, Quat, f32)) {
        let weight = self.weight();
        if weight < 0.001 {
            return;
        }
        // Interpolate angles between windup, extension, guard and recoil.
        // Fade the resulting pose over the underlying clip or moving gait.
        let [wind, hit, guard, recoil] = self.weights.map(|w| w / weight);
        let twist = -0.38 * wind + 0.42 * hit - 0.12 * guard;
        let lean = 0.08 * wind + 0.23 * hit + 0.16 * guard - 0.32 * recoil;
        let share = if rig.chest.is_some() { 0.5 } else { 1. };
        for joint in [Some(rig.spine), rig.chest].into_iter().flatten() {
            apply(
                joint,
                pitch(share * lean) * turn(Vec3::Y, share * twist),
                weight,
            );
        }
        apply(
            rig.head,
            turn(Vec3::Y, -0.65 * twist) * pitch(-0.5 * lean),
            weight,
        );
        for (i, sign) in [1., -1.].into_iter().enumerate() {
            let side = rig.sides[i];
            let lift =
                [0.88, 2.20][i] * wind + [0.45, 1.74][i] * hit + 0.94 * guard - 0.32 * recoil;
            let elbow =
                [1.18, 0.96][i] * wind + [1.28, 0.16][i] * hit + 1.62 * guard + 0.34 * recoil;
            let spread = 1.38 - 0.44 * recoil - 0.22 * wind;
            apply(
                side.arm,
                pitch(-lift) * turn(Vec3::Z, -sign * spread),
                weight,
            );
            apply(side.elbow, turn(Vec3::Y, -sign * elbow), weight);
        }
    }
}

#[derive(Default, Debug)]
pub(crate) struct Gait {
    phase: f32,
    speed: f32,
    speed_rate: f32,
    poise: f32,
    poise_rate: f32,
    // Ground speed of the stride phase. It leads `speed`, which shapes the
    // stride.
    pace: f32,
    pace_rate: f32,
    bank: f32,
    bank_rate: f32,
    bank_goal: f32,
    steering: ajian_turn::Steering,
    lean: f32,
    air: f32,
    air_rate: f32,
    tuck: f32,
    tuck_rate: f32,
    flying: bool,
    // 1 while the legs answer to the ground they are about to meet or just met.
    plant: f32,
    plant_rate: f32,
    // The stride stops at takeoff. Its last speed runs out through this offset,
    // in radians of phase, so the legs do not stop dead.
    stride_rate: f32,
    coast: f32,
    coast_rate: f32,
    impact: f32,
    crouch: f32,
    crouch_rate: f32,
    work_s: f32,
    gather: f32,
    craft: f32,
    social_s: f32,
    offer: bool,
    /// Set through recovery, for the hands. `dashing` covers only the burst.
    pub(crate) dodging: bool,
    pub(crate) dashing: bool,
    dash: f32,
    dash_rate: f32,
    pub(crate) blow: crate::practice::Blow,
    combat: CombatPose,
    /// The player holds a cup. The arms are `tea`'s, the stance is a gesture.
    pub(crate) tea: bool,
    pivot: PivotTurn,
    skills: ajian_skills::Skills,
    gestures: gesture_track::Gestures,
    hands: hand_pose::Layer,
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

fn mix<const N: usize>(a: [f32; N], b: [f32; N], t: f32) -> [f32; N] {
    std::array::from_fn(|i| lerp(a[i], b[i], t))
}

pub(crate) fn smooth(x: f32) -> f32 {
    let t = x.clamp(0., 1.);
    t * t * (3. - 2. * t)
}

// Exact critically damped step. A held target gives no overshoot, and a target
// that jumps changes the acceleration, never the velocity.
fn settle(x: &mut f32, rate: &mut f32, target: f32, omega: f32) {
    let offset = *x - target;
    let slope = (*rate + omega * offset) * STEP_S;
    let decay = (-omega * STEP_S).exp();
    *x = target + (offset + slope) * decay;
    *rate = (*rate - omega * slope) * decay;
}

// Follow a speed with a bounded gain and an unbounded loss.
fn follow(x: &mut f32, rate: &mut f32, target: f32, omega: f32) {
    let old = *x;
    settle(x, rate, target, omega);
    if *rate > SPEED_GAIN_MPS2 {
        *rate = SPEED_GAIN_MPS2;
        *x = x.min(old + SPEED_GAIN_MPS2 * STEP_S);
    }
}

// The smaller value, rounded where the two cross. Exact once they differ by
// `width`, and never above the true minimum.
fn soft_min(a: f32, b: f32, width: f32) -> f32 {
    let overlap = (width - (a - b).abs()).max(0.);
    a.min(b) - overlap * overlap / (4. * width.max(1e-6))
}

// How far a speed has gone from a walk to a run.
fn run_share(speed: f32) -> f32 {
    smooth((speed - WALK_MPS) / (RUN_MPS - WALK_MPS))
}

fn contact_at(run: f32) -> f32 {
    0.5 - 0.2 * run
}

impl Gait {
    /// How far a fighter pose covers the stride, from 0 to 1.
    #[cfg(test)]
    pub(crate) fn combat_weight(&self) -> f32 {
        self.combat.weight()
    }

    /// Grade underfoot, trunk pitch out of a reversal, depth of a landing
    /// and arm raise of a jump.
    #[cfg(test)]
    pub(crate) fn skill_use(&self) -> [f32; 4] {
        let skills = &self.skills;
        [
            skills.grade(),
            skills.brace().pitch,
            self.crouch,
            skills.leap().arms,
        ]
    }

    pub(crate) fn combat_tick(&mut self, action: CombatActionState) {
        self.combat.advance(action);
    }

    /// Weights of the windup, hit, guard and recoil poses.
    #[cfg(test)]
    pub(crate) fn combat_weights(&self) -> [f32; 4] {
        self.combat.weights
    }

    // What the grade underfoot adds to the stride. The sampler keeps its
    // parameter tables, so a render frame between two ticks does not rebuild them.
    fn stairs(&mut self) -> ajian_skills::Stairs {
        let (walking, run) = self.weights();
        let (phase, step_m) = (self.phase + self.coast, self.stride_m() * 0.5);
        let weight = walking * (1. - self.air);
        self.skills.stairs(phase, self.speed, run, step_m, weight)
    }

    // Which shoes stand on the ground this tick, for the bearing they hold.
    fn hold_bearings(&mut self, yaw: f32) {
        let turning = self.pivot.yaw_offset_rad() != 0.;
        let loose = turning || self.flying || self.air > 0.25 || self.dashing || self.dodging;
        for side in 0..2 {
            let swing = self
                .foot_path(side, self.phase + self.coast, 1. - self.air)
                .1;
            let planted = !loose && swing <= PIN_SWING_EPS;
            self.steering
                .hold_foot(side, planted, yaw, self.speed, STEP_S);
        }
    }

    pub(crate) fn advance(
        &mut self,
        velocity: Vec3,
        dv: Vec3,
        yaw: f32,
        clearance_m: f32,
        work: Option<Task>,
    ) {
        let speed = velocity.xz().length().min(RUN_MPS);
        let acceleration = speed - (velocity - dv).xz().length().min(RUN_MPS);
        follow(&mut self.speed, &mut self.speed_rate, speed, SPEED_RATE);
        settle(&mut self.poise, &mut self.poise_rate, speed, POISE_RATE);
        let rate = if speed < self.pace {
            BRAKE_RATE
        } else {
            PACE_RATE
        };
        if speed > self.pace && self.pace_rate < 0. {
            self.pace_rate = 0.;
            self.pace += RESUME_SHARE * (self.speed.min(speed) - self.pace).max(0.);
        }
        follow(&mut self.pace, &mut self.pace_rate, speed, rate);
        // A stride never turns backwards.
        if self.pace < 0. {
            self.pace = 0.;
            self.pace_rate = self.pace_rate.max(0.);
        }
        self.lean = (self.lean * 0.87 + acceleration * 0.04).clamp(-0.09, 0.18);
        // Hysteresis keeps the jump at its apex, ignores capsule skin and 0.045 m curbs,
        // and enters airborne on real drops (>= 0.08 m) or jump takeoffs (> 0.06 m at > 3.0 m/s).
        const AIRBORNE_ENTER_M: f32 = 0.08;
        const AIRBORNE_TAKEOFF_M: f32 = 0.06;
        const AIRBORNE_TAKEOFF_MPS: f32 = 3.0;
        const AIRBORNE_STAY_M: f32 = 0.055;
        let airborne = clearance_m >= AIRBORNE_ENTER_M
            || (self.flying && clearance_m > AIRBORNE_STAY_M)
            || (clearance_m > AIRBORNE_TAKEOFF_M && velocity.y > AIRBORNE_TAKEOFF_MPS);
        if self.flying && !airborne {
            self.impact = ((dv.y - velocity.y) / 4.5).clamp(0.35, 1.);
        }
        // A fall ends in one tick, which is no climb.
        let climb = if airborne || self.flying {
            0.
        } else {
            velocity.y
        };
        if airborne && !self.flying {
            self.coast_rate += self.stride_rate;
            if velocity.y > AIRBORNE_TAKEOFF_MPS {
                self.skills.take_off(speed, velocity.y);
            }
        }
        self.flying = airborne;
        self.steering
            .advance(yaw, STEP_S, self.flying || self.dodging || self.dashing);
        self.bank_goal = self.steering.bank(self.speed);
        settle(
            &mut self.bank,
            &mut self.bank_rate,
            self.bank_goal,
            BANK_RATE,
        );
        let upset = self.flying || self.dodging || self.dashing;
        if let Some(turn) = self.pivot.update(speed, yaw, STEP_S, upset) {
            self.skills.reverse(speed, turn);
        }
        self.skills.advance(speed, climb, upset);
        let leaping = airborne && !(self.dodging || self.dashing);
        self.skills.fly(leaping.then_some(velocity.y));
        let landing = velocity.y < 0. && clearance_m < -velocity.y * REACH_S;
        let tucked = f32::from(airborne && !landing);
        settle(
            &mut self.air,
            &mut self.air_rate,
            f32::from(airborne),
            if airborne { TAKEOFF_RATE } else { LANDING_RATE },
        );
        let planting = landing || (!airborne && self.air > 0.02);
        settle(
            &mut self.plant,
            &mut self.plant_rate,
            f32::from(planting),
            PLANT_RATE,
        );
        settle(&mut self.coast, &mut self.coast_rate, 0., COAST_RATE);
        settle(&mut self.tuck, &mut self.tuck_rate, tucked, TUCK_RATE);
        settle(
            &mut self.crouch,
            &mut self.crouch_rate,
            self.impact,
            CROUCH_RATE,
        );
        self.impact *= 0.86;
        settle(
            &mut self.dash,
            &mut self.dash_rate,
            f32::from(self.dashing),
            DASH_RATE,
        );
        self.stride_rate = if airborne {
            0.
        } else {
            TAU * self.pace * (1. - self.air) / self.stride_m()
        };
        self.phase = (self.phase + STEP_S * self.stride_rate).rem_euclid(TAU);
        // The same half cycle keeps the next step on the same foot.
        if self.weights().0 < REST_WEIGHT {
            self.phase = (self.phase / PI).floor() * PI + REST_PHASE;
        }

        self.social_s = (self.social_s - STEP_S).max(0.);
        self.work_s = if work.is_some() {
            (self.work_s + STEP_S) % 1.
        } else {
            0.
        };
        let striking = self.blow.weight > 0. || self.combat.weight() > 0.01;
        let free =
            speed < STANDING_MPS && !(self.flying || self.dodging || self.dashing || striking);
        if let Some(refused) = self.gestures.advance(free, Hold::of(work, self.tea)) {
            self.social_s = SOCIAL_S;
            self.offer = refused == Take::Offer;
        }
        let (walk, run) = self.weights();
        let action = hand_pose::Action {
            work,
            work_s: self.work_s,
            social: self.social(),
            arms_busy: self.tea || self.gestures.owns_arms(),
            dodging: self.dodging,
            striking,
            guarding: self.combat.weights[2] > 0.01,
            flying: self.flying,
            walk,
            run,
        };
        self.hands.advance(&action, STEP_S);
        let talking = self.hands.free_hands(&action, self.tea);
        self.gestures.converse(talking.map(|hand| hand && free));
        let pulse = 0.78 - 0.22 * (TAU * self.work_s * 2.).cos();
        self.gather += (pulse * f32::from(work == Some(Task::Gather)) - self.gather) * 0.18;
        self.craft += (pulse * f32::from(matches!(work, Some(Task::Craft(_)))) - self.craft) * 0.18;
        self.hold_bearings(yaw);
    }

    // What the hands show, from the full gesture or its short stand-in.
    fn social(&self) -> Option<hand_pose::Social> {
        let (offer, phase) = match self.gestures.playing() {
            Some((take, phase)) if take != Take::Bow && phase < PALM_PHASE => {
                (take == Take::Offer, phase)
            }
            _ if self.social_s > 0. => (self.offer, 1. - self.social_s / SOCIAL_S),
            _ => return None,
        };
        Some(hand_pose::Social { offer, phase })
    }

    fn stride_m(&self) -> f32 {
        1.26 + 0.94 * self.weights().1
    }

    // Share of a stride that each foot stands. Shorter ground contact at speed
    // leaves a brief unsupported running phase.
    fn contact(&self) -> f32 {
        contact_at(self.weights().1)
    }

    fn contact_phase(&self, phase: f32) -> (f32, f32) {
        let contact = self.contact();
        ((phase / TAU - 0.25 + contact * 0.5).rem_euclid(1.), contact)
    }

    pub(crate) fn footfall(&self) -> (bool, bool, bool) {
        (
            self.flying,
            self.contact_phase(self.phase).0 >= 0.5,
            self.speed > 0.35,
        )
    }

    /// How much of a coordinated gesture shows, 0 to 1.
    #[cfg(test)]
    pub(crate) fn gesture_weight(&self) -> f32 {
        let gesture = self.gestures.sample(Legs::default());
        gesture.map_or(0., |g| g.weight)
    }

    pub(crate) fn stance(&self) -> [f32; 2] {
        let grounded = 1. - self.air;
        [0, 1].map(|i| (1. - self.foot_path(i, self.phase + self.coast, grounded).1) * grounded)
    }

    // Forward travel in metres and swing height from 0 to 1. A stance travels back
    // by exactly the distance the actor moves. A cubic return matches that velocity
    // at lift-off and touchdown.
    fn foot_path(&self, side: usize, phase: f32, amplitude: f32) -> (f32, f32) {
        let (walking, run) = self.weights();
        let (phase, contact) = self.contact_phase(phase);
        let t = (phase + side as f32 * 0.5).rem_euclid(1.);
        let swing = ((t - contact) / (1. - contact)).max(0.);
        let distance = self.stride_m() * (contact * 0.5 - t + smooth(swing));
        let amplitude = walking * amplitude;
        let base = (PI * swing).sin().powi(2);
        // The fitted gait assumes constant speed. Yield to the existing
        // start/stop solver as acceleration approaches its gain limit.
        let steady = 1. - smooth(self.speed_rate.abs() / SPEED_GAIN_MPS2);
        let lift = lerp(base, ajian_gait::swing_lift(t, run, base), steady);
        (distance * amplitude, lift * amplitude)
    }

    fn cadence(&self, phase: f32) -> Cadence {
        Cadence::new(phase, self.speed, self.weights().1, self.contact(), RUN_MPS)
    }

    // The stride as the trunk and arms carry it.
    fn carriage(&self, phase: f32) -> Cadence {
        let run = run_share(self.poise);
        Cadence::new(phase, self.poise, run, contact_at(run), RUN_MPS)
    }

    // Pitch of the foot as it rolls off, and how much its ankle still turns about
    // the ground.
    fn roll_off(&self, side: usize, phase: f32, amplitude: f32) -> (f32, f32) {
        let t = (self.contact_phase(phase).0 + side as f32 * 0.5).rem_euclid(1.);
        // A run rolls off as a run from a jog up, so a start keeps its soles down.
        let run = smooth((self.speed - WALK_MPS) / (JOG_MPS - WALK_MPS));
        let cadence = Cadence::new(phase, self.speed, run, self.contact(), RUN_MPS);
        let weight = smooth((self.speed - SHUFFLE_MPS) / (WALK_MPS - SHUFFLE_MPS)) * amplitude;
        (cadence.foot_pitch(t) * weight, cadence.pivot(t))
    }

    fn flight_pose(&self, sign: f32) -> [f32; 3] {
        let at = |pose: [[f32; 3]; 2], i: usize| pose[0][i] + sign * pose[1][i];
        [0, 1, 2].map(|i| at(REACH, i) + (at(TUCK, i) - at(REACH, i)) * self.tuck)
    }

    #[cfg(test)]
    pub(crate) fn pivot(&self) -> PivotTurn {
        self.pivot
    }

    fn weights(&self) -> (f32, f32) {
        (smooth(self.speed / WALK_MPS), run_share(self.speed))
    }

    /// How hard the body works, from 0 at rest to 1 at a run or a dodge.
    pub(crate) fn effort(&self) -> f32 {
        const WALK: f32 = 0.15;
        const FIGHT: f32 = 0.6;
        const WORK: f32 = 0.4;
        let (walk, run) = self.weights();
        let effort = (WALK * walk + (1. - WALK) * run)
            .max(f32::from(self.dodging))
            .max(FIGHT * self.combat.weight())
            .max(WORK * self.gather.max(self.craft));
        if effort.is_finite() {
            effort.clamp(0., 1.)
        } else {
            0.
        }
    }
}

#[derive(Clone, Copy)]
struct Joint {
    entity: Entity,
    rest: Transform,
    model: Transform,
}

impl Joint {
    // Conjugate a model-axis delta into the joint's local rest frame. This
    // also handles authoring tools with rotated parents and bone rolls.
    fn rotated(self, delta: Quat) -> Quat {
        let basis = self.model.rotation;
        (self.rest.rotation * basis.inverse() * delta * basis).normalize()
    }

    /// The delta that `rotated` took to this pose.
    fn turn_of(self, posed: Quat) -> Quat {
        let basis = self.model.rotation;
        basis * self.rest.rotation.inverse() * posed * basis.inverse()
    }

    // The same delta on top of the current pose, which the clip and the gait
    // keep shaping underneath.
    fn over(self, posed: Quat, delta: Quat) -> Quat {
        let target = self.rotated(delta) * self.rest.rotation.inverse() * posed;
        if posed.is_normalized() && target.is_finite() {
            target.normalize()
        } else {
            posed
        }
    }
}

#[derive(Clone, Copy)]
struct Side {
    thigh: Joint,
    shin: Joint,
    foot: Joint,
    sole_y: f32,
    // Where the shoe starts and ends along +Z from the ankle.
    ends: [f32; 2],
    shadow: Option<Entity>,
    shoulder: Option<Joint>,
    arm: Joint,
    elbow: Joint,
    wrist: Option<Joint>,
}

#[derive(Component)]
pub(crate) struct Skeleton {
    hips: Joint,
    // Model offsets into the hips' parent. The bind pose never changes.
    hips_parent_inv: Affine3A,
    spine: Joint,
    chest: Option<Joint>,
    neck: Option<Joint>,
    head: Joint,
    sides: [Side; 2],
    hands: hand_pose::Hands,
    pins: FootPinState,
}

#[derive(Clone, Copy, Debug)]
struct GripFrame {
    position: Vec3,
    rotation: Quat,
}

/// +X follows the fingers, +Y points out of the palm. Orthogonalize after
/// both affine maps so a rolled bind bone or a scaled parent cannot skew a prop.
fn frame_rotation(along: Vec3, palm: Vec3) -> Option<Quat> {
    let x = along.try_normalize()?;
    let palm = palm.try_normalize()?;
    let y = palm - x * palm.dot(x);
    if y.length_squared() <= f32::EPSILON {
        return None;
    }
    let z = x.cross(y).try_normalize()?;
    let rotation = Quat::from_mat3(&Mat3::from_cols(x, z.cross(x), z)).normalize();
    rotation.is_normalized().then_some(rotation)
}

// The inverse bind of a joint's parent, in model space.
fn parent_inverse(joint: Joint) -> Affine3A {
    (joint.model.compute_affine() * joint.rest.compute_affine().inverse()).inverse()
}

impl Skeleton {
    // Measure after transform propagation, independently of the IK target.
    pub(crate) fn sole_positions(&self, globals: &Query<&GlobalTransform>) -> Option<[Vec3; 2]> {
        let position = |side: Side| {
            let foot = side.foot;
            let mut sole = foot.model.translation;
            sole.y = side.sole_y;
            let local = foot.model.compute_affine().inverse().transform_point3(sole);
            Some(globals.get(foot.entity).ok()?.transform_point(local))
        };
        Some([position(self.sides[0])?, position(self.sides[1])?])
    }

    pub(crate) fn head(&self) -> Entity {
        self.head.entity
    }

    /// Where the left and the right hand hold something, in world space. A grip
    /// is metres along the hand from the wrist, then out of the palm. It follows
    /// the wrist as posed, so a bent hand takes its prop along.
    pub(crate) fn grips(
        &self,
        grips_m: [Vec2; 2],
        global: impl Fn(Entity) -> Option<GlobalTransform>,
    ) -> Option<[Vec3; 2]> {
        Some([
            self.grip_frame(0, grips_m[0], &global)?.position,
            self.grip_frame(1, grips_m[1], global)?.position,
        ])
    }

    fn grip_frame(
        &self,
        side: usize,
        offset_m: Vec2,
        global: impl Fn(Entity) -> Option<GlobalTransform>,
    ) -> Option<GripFrame> {
        let side = self.sides.get(side)?;
        let wrist = side.wrist?;
        if !wrist.model.rotation.is_normalized() || !offset_m.is_finite() {
            return None;
        }
        let posed = global(wrist.entity)?;
        let bind = wrist.model.compute_affine();
        for map in [bind, posed.affine()] {
            let volume = map.matrix3.determinant().abs();
            if !map.is_finite() || !volume.is_finite() || volume <= f32::EPSILON {
                return None;
            }
        }
        let along = (wrist.model.translation - side.elbow.model.translation).try_normalize()?;
        let at = wrist.model.translation + along * offset_m.x - Vec3::Y * offset_m.y;
        let inverse = bind.inverse();
        let position = posed.transform_point(inverse.transform_point3(at));
        let axis = |v| {
            posed
                .affine()
                .transform_vector3(inverse.transform_vector3(v))
        };
        let rotation = frame_rotation(axis(along), axis(Vec3::NEG_Y))?;
        position
            .is_finite()
            .then_some(GripFrame { position, rotation })
    }

    /// Both arms and the cup at this moment of a tea break, in model space.
    /// `trunk` is how far the body under the arms has turned from the bind pose.
    pub(crate) fn tea_hold(
        &self,
        tea: &crate::tea::TeaBreak,
        trunk: Quat,
    ) -> Option<crate::tea::Hold> {
        let arm = |side: Side| {
            Some(crate::tea::Arm {
                shoulder: side.arm.model.translation,
                elbow: side.elbow.model.translation,
                wrist: side.wrist?.model.translation,
                head: self.head.model.translation,
            })
        };
        let [left, right] = self.sides;
        crate::tea::Reach {
            arms: [arm(left)?, arm(right)?],
            pinch: self.hands.pinch,
        }
        .hold(tea, trunk)
    }

    // The joints that carry the right arm, from the pelvis out.
    fn trunk(&self) -> impl DoubleEndedIterator<Item = Joint> {
        let [_, right] = &self.sides;
        [
            Some(self.hips),
            Some(self.spine),
            self.chest,
            right.shoulder,
        ]
        .into_iter()
        .flatten()
    }

    /// Where the left hand holds the saucer, the map that takes the right hand
    /// from the bind pose to where it is now, and the turn of the trunk under
    /// it. All are in world space.
    pub(crate) fn tea_hands(
        &self,
        global: impl Fn(Entity) -> Option<GlobalTransform>,
    ) -> Option<(Vec3, Affine3A, Quat)> {
        let saucer = self.grip_frame(0, SAUCER_GRIP_M, &global)?.position;
        let wrist = self.sides[1].wrist?;
        let moved = global(wrist.entity)?.affine() * wrist.model.compute_affine().inverse();
        let under = self.trunk().next_back()?;
        let trunk = global(under.entity)?.rotation() * under.model.rotation.inverse();
        (moved.is_finite() && trunk.is_normalized()).then_some((saucer, moved, trunk))
    }

    // Every joint `pose` writes except the optional fingers.
    fn joints_mut(&mut self) -> Vec<(&'static str, &mut Joint)> {
        let mut out = vec![
            ("hips", &mut self.hips),
            ("spine", &mut self.spine),
            ("head", &mut self.head),
        ];
        out.extend(self.chest.as_mut().map(|chest| ("chest", chest)));
        out.extend(self.neck.as_mut().map(|neck| ("neck", neck)));
        let [left, right] = &mut self.sides;
        for (name, shoulder) in [
            ("left_shoulder", &mut left.shoulder),
            ("right_shoulder", &mut right.shoulder),
        ] {
            out.extend(shoulder.as_mut().map(|shoulder| (name, shoulder)));
        }
        out.extend([
            ("left_thigh", &mut left.thigh),
            ("left_shin", &mut left.shin),
            ("left_foot", &mut left.foot),
            ("left_arm", &mut left.arm),
            ("left_elbow", &mut left.elbow),
            ("right_thigh", &mut right.thigh),
            ("right_shin", &mut right.shin),
            ("right_foot", &mut right.foot),
            ("right_arm", &mut right.arm),
            ("right_elbow", &mut right.elbow),
        ]);
        out
    }

    /// The visible heading against the actor's, as last posed.
    pub(crate) fn heading(&self) -> Quat {
        self.pins.heading
    }

    /// Named entities in a stable order for the motion QA trace.
    pub(crate) fn joints(&self) -> Vec<(&'static str, Entity)> {
        let mut copy = self.without_hands();
        copy.joints_mut()
            .into_iter()
            .map(|(name, joint)| (name, joint.entity))
            .collect()
    }

    /// Where `eye` is from the head as the head is turned now. +X is the actor's
    /// left and +Z straight ahead.
    pub(crate) fn seen_from(
        &self,
        eye: Vec3,
        global: impl Fn(Entity) -> Option<GlobalTransform>,
    ) -> Option<Vec3> {
        let head = global(self.head.entity)?;
        let facing = head.rotation() * self.head.model.rotation.inverse();
        Some(facing.inverse() * (eye - head.translation()))
    }

    fn without_hands(&self) -> Self {
        Self {
            hips: self.hips,
            hips_parent_inv: self.hips_parent_inv,
            spine: self.spine,
            chest: self.chest,
            neck: self.neck,
            head: self.head,
            sides: self.sides.map(|side| Side {
                shadow: None,
                ..side
            }),
            hands: default(),
            pins: FootPinState::default(),
        }
    }

    /// Run the player's pose system over one steady gait cycle on flat ground.
    /// The scratch world leaves the live scene untouched. The hidden input
    /// script never walks long enough to complete a cycle.
    pub(crate) fn gait_cycle(&self, run: bool) -> (Vec<Vec<(&'static str, Quat)>>, f32) {
        let mut world = World::new();
        world.insert_resource(Valley {
            id: crate::REGION,
            ground: crate::HeightMap::new(3, 3, 1.),
            houses: vec![],
        });
        world.init_resource::<ClipPose>();
        let mut rig = self.without_hands();
        for (_, joint) in rig.joints_mut() {
            joint.entity = world.spawn(joint.rest).id();
        }
        let joints = rig.joints();
        let speed = if run { RUN_MPS } else { WALK_MPS };
        let gait = Gait {
            speed,
            poise: speed,
            ..default()
        };
        let period_s = gait.stride_m() / speed;
        // Whole frames close the cycle exactly at just under or over 60 Hz.
        let frames = (period_s / STEP_S).round();
        let actor = world.spawn(Transform::from_xyz(1., 0., 1.)).id();
        let mut response = Response::default();
        response.gait = gait;
        let root = world
            .spawn((ChildOf(actor), Transform::default(), response, rig))
            .id();
        let mut schedule = Schedule::default();
        schedule.add_systems((restore_clip, pose).chain());
        let cycle = (0..frames as u32)
            .map(|i| {
                if let Some(mut response) = world.get_mut::<Response>(root) {
                    response.gait.phase = TAU * i as f32 / frames;
                }
                schedule.run(&mut world);
                joints
                    .iter()
                    .map(|&(name, e)| {
                        let rot = world
                            .get::<Transform>(e)
                            .map_or(Quat::IDENTITY, |t| t.rotation);
                        (name, rot)
                    })
                    .collect()
            })
            .collect();
        (cycle, period_s / frames)
    }
}

type Unbound = (With<Response>, With<Initialized>, Without<Skeleton>);

// One feathered oval shared by all feet. No per-frame material edits or
// additional shadow-map casters. Local units follow the fitted VRM scale.
struct ContactShadow(Handle<Mesh>, Handle<StandardMaterial>);

// Unit-oval vertex tint. The feathered alpha sets the footprint, and a darker
// core under the sole keeps the same peak opacity.
fn contact_tone(p: Vec3) -> [f32; 4] {
    let falloff = (1. - p.length_squared()).max(0.);
    let core = (1. - p.length_squared() / 0.3).max(0.);
    let tone = 1. - 0.55 * core;
    [tone, tone, tone, falloff * falloff]
}

#[derive(Component)]
struct Footprint;

/// The ovals carry less of the weight where the renderer traces contact shadows.
fn footprint(traced: bool) -> Color {
    Color::srgba(0.12, 0.075, 0.17, if traced { 0.2 } else { 0.45 })
}

fn lighten(
    effects: Res<crate::detail::Effects>,
    added: Query<(), Added<Footprint>>,
    ovals: Query<&MeshMaterial3d<StandardMaterial>, With<Footprint>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    if !effects.is_changed() && added.is_empty() {
        return;
    }
    // Every foot wears the same material.
    if let Some(oval) = ovals.iter().next()
        && let Some(mut material) = materials.get_mut(&oval.0)
    {
        material.base_color = footprint(effects.contact);
    }
}

const FOOTPRINT_SEGMENTS: usize = 16;

/// Low-poly 16-triangle radial disk footprint mesh in the XZ plane (radius 1 m, +Y normal).
fn footprint_mesh() -> Mesh {
    let mut positions = Vec::with_capacity(FOOTPRINT_SEGMENTS + 1);
    let mut normals = Vec::with_capacity(FOOTPRINT_SEGMENTS + 1);
    let mut uvs = Vec::with_capacity(FOOTPRINT_SEGMENTS + 1);
    let mut colors = Vec::with_capacity(FOOTPRINT_SEGMENTS + 1);

    positions.push([0., 0., 0.]);
    normals.push([0., 1., 0.]);
    uvs.push([0.5, 0.5]);
    colors.push(contact_tone(Vec3::ZERO));

    for i in 0..FOOTPRINT_SEGMENTS {
        let angle = TAU * i as f32 / FOOTPRINT_SEGMENTS as f32;
        let (s, c) = angle.sin_cos();
        let pos = Vec3::new(c, 0., s);
        positions.push(pos.to_array());
        normals.push([0., 1., 0.]);
        uvs.push([0.5 + 0.5 * c, 0.5 + 0.5 * s]);
        colors.push(contact_tone(pos));
    }

    let mut indices = Vec::with_capacity(FOOTPRINT_SEGMENTS * 3);
    for i in 0..FOOTPRINT_SEGMENTS {
        let curr = (i + 1) as u16;
        let next = ((i + 1) % FOOTPRINT_SEGMENTS + 1) as u16;
        // CCW viewed from +Y so outward normal faces +Y.
        indices.extend_from_slice(&[0, next, curr]);
    }

    let mut mesh = Mesh::new(
        bevy::mesh::PrimitiveTopology::TriangleList,
        bevy::asset::RenderAssetUsages::default(),
    );
    mesh.insert_attribute(Mesh::ATTRIBUTE_POSITION, positions);
    mesh.insert_attribute(Mesh::ATTRIBUTE_NORMAL, normals);
    mesh.insert_attribute(Mesh::ATTRIBUTE_UV_0, uvs);
    mesh.insert_attribute(Mesh::ATTRIBUTE_COLOR, colors);
    mesh.insert_indices(bevy::mesh::Indices::U16(indices));
    mesh
}

impl FromWorld for ContactShadow {
    fn from_world(world: &mut World) -> Self {
        let mesh = footprint_mesh();
        Self(
            world.resource_mut::<Assets<Mesh>>().add(mesh),
            world
                .resource_mut::<Assets<StandardMaterial>>()
                .add(StandardMaterial {
                    base_color: footprint(false),
                    alpha_mode: AlphaMode::Blend,
                    unlit: true,
                    ..default()
                }),
        )
    }
}

#[derive(bevy::ecs::system::SystemParam)]
struct Footwear<'w, 's> {
    meshes: Res<'w, Assets<Mesh>>,
    binds: Option<Res<'w, Assets<SkinnedMeshInverseBindposes>>>,
    parts: Query<'w, 's, (&'static Mesh3d, &'static SkinnedMesh)>,
    children: Query<'w, 's, &'static Children>,
}

impl Footwear<'_, '_> {
    // Bevy already computed per-joint bounds at import. Recover the bottom and
    // the heel and toe ends in rig space once, including shoes and optional
    // separately weighted toes.
    fn sole(&self, root: Entity, foot: Joint, toes: Option<Joint>) -> (f32, [f32; 2]) {
        let mut bottom = f32::INFINITY;
        let [mut heel, mut toe] = [f32::INFINITY, f32::NEG_INFINITY];
        for entity in self.children.iter_descendants(root) {
            let Ok((mesh, skin)) = self.parts.get(entity) else {
                continue;
            };
            let Some(bounds) = self.meshes.get(mesh).and_then(Mesh::skinned_mesh_bounds) else {
                continue;
            };
            let Some(binds) = self
                .binds
                .as_ref()
                .and_then(|b| b.get(&skin.inverse_bindposes))
            else {
                continue;
            };
            for (index, bounds) in bounds.iter() {
                let i = index.0 as usize;
                let (Some(&id), Some(bind)) = (skin.joints.get(i), binds.get(i)) else {
                    continue;
                };
                let Some(joint) = [Some(foot), toes]
                    .into_iter()
                    .flatten()
                    .find(|j| j.entity == id)
                else {
                    continue;
                };
                let model = joint.model.to_matrix() * *bind;
                let centre = model.transform_point3(bounds.center);
                let half = |row| model.row(row).truncate().abs().dot(bounds.half_size);
                let y = centre.y - half(1);
                if y.is_finite() && y <= foot.model.translation.y {
                    bottom = bottom.min(y);
                    let z = centre.z - foot.model.translation.z;
                    heel = heel.min(z - half(2));
                    toe = toe.max(z + half(2));
                }
            }
        }
        if bottom.is_finite() {
            (bottom, shoe_ends(heel, toe))
        } else {
            (0., SHOE_ENDS_M)
        }
    }
}

fn bind(
    mut commands: Commands,
    roots: Query<EntityRef, Unbound>,
    bones: Query<(&RestTransform, &RestGlobalTransform)>,
    footwear: Footwear,
    shadow: Local<ContactShadow>,
) {
    for root in &roots {
        let Some(prefix) = root.get::<RestWorldTransform>() else {
            continue;
        };
        let joint = |e| {
            let (local, global) = bones.get(e).ok()?;
            let model = global.0.reparented_to(&prefix.0);
            (model.translation.is_finite()
                && model.rotation.is_normalized()
                && local.0.rotation.is_normalized())
            .then_some(Joint {
                entity: e,
                rest: local.0,
                model,
            })
        };
        macro_rules! bone {
            ($holder:ty) => {
                joint(root.get::<$holder>()?.0)?
            };
        }
        let skeleton = || {
            let hips = bone!(HipsBoneEntity);
            Some(Skeleton {
                hips,
                hips_parent_inv: parent_inverse(hips),
                spine: bone!(SpineBoneEntity),
                chest: root.get::<ChestBoneEntity>().and_then(|c| joint(c.0)),
                neck: root.get::<NeckBoneEntity>().and_then(|n| joint(n.0)),
                head: bone!(HeadBoneEntity),
                hands: hand_pose::Hands::bind(&root, joint),
                pins: FootPinState::default(),
                sides: [
                    Side {
                        thigh: bone!(LeftUpperLegBoneEntity),
                        shin: bone!(LeftLowerLegBoneEntity),
                        foot: bone!(LeftFootBoneEntity),
                        sole_y: 0.,
                        ends: SHOE_ENDS_M,
                        shadow: None,
                        shoulder: root
                            .get::<LeftShoulderBoneEntity>()
                            .and_then(|s| joint(s.0)),
                        arm: bone!(LeftUpperArmBoneEntity),
                        elbow: bone!(LeftLowerArmBoneEntity),
                        wrist: root.get::<LeftHandBoneEntity>().and_then(|h| joint(h.0)),
                    },
                    Side {
                        thigh: bone!(RightUpperLegBoneEntity),
                        shin: bone!(RightLowerLegBoneEntity),
                        foot: bone!(RightFootBoneEntity),
                        sole_y: 0.,
                        ends: SHOE_ENDS_M,
                        shadow: None,
                        shoulder: root
                            .get::<RightShoulderBoneEntity>()
                            .and_then(|s| joint(s.0)),
                        arm: bone!(RightUpperArmBoneEntity),
                        elbow: bone!(RightLowerArmBoneEntity),
                        wrist: root.get::<RightHandBoneEntity>().and_then(|h| joint(h.0)),
                    },
                ],
            })
        };
        if let Some(mut rig) = skeleton() {
            if root.contains::<crate::silk::Aster>() || root.contains::<crate::silk::CustomAvatar>()
            {
                let toes = [
                    root.get::<LeftToesBoneEntity>().and_then(|t| joint(t.0)),
                    root.get::<RightToesBoneEntity>().and_then(|t| joint(t.0)),
                ];
                for (side, toe) in rig.sides.iter_mut().zip(toes) {
                    (side.sole_y, side.ends) = footwear.sole(root.id(), side.foot, toe);
                    side.shadow = Some(
                        commands
                            .spawn((
                                ChildOf(root.id()),
                                Footprint,
                                Mesh3d(shadow.0.clone()),
                                MeshMaterial3d(shadow.1.clone()),
                                NotShadowCaster,
                            ))
                            .id(),
                    );
                }
            }
            commands.entity(root.id()).insert(rig);
        }
    }
}

// Restore before sampling the next clip, including joints without animation
// tracks. Never feed last frame's procedural contribution back into a blend.
#[derive(Resource, Default)]
pub(crate) struct ClipPose(Vec<(Entity, Quat, Vec3)>);

impl ClipPose {
    pub(crate) fn repose(
        &mut self,
        bones: &mut Query<&mut Transform>,
        id: Entity,
        pose: impl Fn(Quat) -> Quat,
    ) {
        if let Ok(mut bone) = bones.get_mut(id) {
            self.0.push((id, bone.rotation, bone.translation));
            bone.rotation = pose(bone.rotation);
        }
    }
}

pub(crate) fn restore_clip(mut saved: ResMut<ClipPose>, mut bones: Query<&mut Transform>) {
    // Newest first, so a joint posed twice ends on its sampled value.
    for (id, rotation, translation) in saved.0.drain(..).rev() {
        if let Ok(mut bone) = bones.get_mut(id) {
            bone.rotation = rotation;
            bone.translation = translation;
        }
    }
}

fn turn(axis: Vec3, angle: f32) -> Quat {
    if angle.is_finite() {
        Quat::from_axis_angle(axis, angle.clamp(-2.2, 2.2))
    } else {
        Quat::IDENTITY
    }
}

// A zero weight or an invalid rotation keeps the sampled clip bit for bit.
fn blend(sampled: Quat, target: Quat, weight: f32) -> Quat {
    if weight > 0. && sampled.is_normalized() && target.is_normalized() {
        sampled.slerp(target, weight.min(1.)).normalize()
    } else {
        sampled
    }
}

fn pitch(angle: f32) -> Quat {
    turn(Vec3::X, angle)
}

// The pelvis or a trunk joint turned out of its parent.
fn turned(by: Turn) -> Quat {
    turn(Vec3::Y, by.yaw) * turn(Vec3::Z, by.roll) * pitch(by.pitch)
}

// The stance ankle follows the ground. `swing` is the pitch of a foot that rolls
// off its toe or meets the ground heel first. Distances are model metres.
#[derive(Clone, Copy)]
struct Step {
    upper: f32,
    lower: f32,
    forward: f32,
    rise: f32,
    slope: f32,
    swing: f32,
}

impl Step {
    fn support(self) -> f32 {
        let length = self.upper + self.lower;
        self.rise + (length * length - self.forward.powi(2)).max(0.).sqrt() - length
    }

    fn angles(self, pelvis: f32) -> [f32; 3] {
        let down = self.upper + self.lower + pelvis - self.rise;
        let distance = down.hypot(self.forward).max(0.001);
        let cosine = |a: f32, b: f32, c: f32| {
            ((a * a + b * b - c * c) / (2. * a * b).max(1e-6))
                .clamp(-1., 1.)
                .acos()
        };
        let hip = -self.forward.atan2(down) - cosine(self.upper, distance, self.lower);
        let knee = PI - cosine(self.upper, self.lower, distance);
        [hip, knee, self.slope - hip - knee + self.swing]
    }
}

// One leg of the bind pose. A pre-bent knee has different rest pitches and
// less vertical reach than a straight leg.
#[derive(Clone, Copy)]
struct Leg {
    upper: f32,
    lower: f32,
    thigh: Vec3,
    foot: Vec3,
    // Ankle height over the sole.
    lever: f32,
    ends: [f32; 2],
    // Ankle height that leaves the leg straight at the bind pelvis height.
    rest: f32,
    // Bind pitches of the thigh and shin.
    pitch: [f32; 2],
    // Hip, knee and ankle in flight, in leg pitch.
    flight: [f32; 3],
}

impl Leg {
    fn new(side: &Side, flight: [f32; 3]) -> Self {
        let [thigh, knee, foot] =
            [side.thigh, side.shin, side.foot].map(|joint| joint.model.translation);
        let upper = (knee - thigh).yz().length();
        let lower = (foot - knee).yz().length();
        let pitch = [knee - thigh, foot - knee].map(|v| (-v.z).atan2(-v.y));
        let [hip, bend, ankle] = flight;
        Self {
            upper,
            lower,
            thigh,
            foot,
            lever: foot.y - side.sole_y,
            ends: side.ends,
            rest: upper + lower - (thigh.y - foot.y) - side.sole_y,
            pitch,
            flight: [hip + pitch[0], bend - pitch[0] + pitch[1], ankle - pitch[1]],
        }
    }

    // `advance` is measured from the bind foot, `rise` from flat ground.
    fn step(&self, advance: f32, rise: f32, slope: f32, swing: f32) -> Step {
        Step {
            upper: self.upper,
            lower: self.lower,
            forward: self.foot.z - self.thigh.z + advance,
            rise: self.rest + rise,
            slope,
            swing,
        }
    }

    fn advance(&self, travel: f32) -> f32 {
        let reach = (self.upper + self.lower) * 0.6;
        travel.clamp(-reach, reach)
    }

    // Where the flight pose holds the ankle: its advance, how far the bent leg
    // lifts it, and the pitch of the foot.
    fn aloft(&self) -> (f32, f32, f32) {
        let [hip, knee, ankle] = self.flight;
        let shin = hip + knee;
        let forward = -self.upper * hip.sin() - self.lower * shin.sin();
        let bent = self.upper * (1. - hip.cos()) + self.lower * (1. - shin.cos());
        (forward - (self.foot.z - self.thigh.z), bent, shin + ankle)
    }
}

// A leg solved from the hip joint of a pelvis that turns and shifts over a foot
// that does neither.
#[derive(Clone, Copy)]
struct Reach {
    step: Step,
    // Ankle sideways from the hip joint, now and in the bind pose.
    side: f32,
    bind: f32,
    pelvis: Quat,
}

impl Reach {
    // `shift` is the pelvis off its rest, without its height.
    fn new(leg: &Leg, step: Step, hips: Vec3, pelvis: Quat, shift: Vec3) -> Self {
        let arm = leg.thigh - hips;
        let shift = pelvis * arm - arm + shift;
        let bind = leg.foot.x - leg.thigh.x;
        Self {
            step: Step {
                forward: step.forward - shift.z,
                rise: step.rise - shift.y,
                ..step
            },
            side: bind - shift.x,
            bind,
            pelvis,
        }
    }

    fn raised(self, by: f32) -> Self {
        let rise = self.step.rise + by;
        Self {
            step: Step { rise, ..self.step },
            ..self
        }
    }

    // The highest pelvis that still reaches the foot.
    fn support(self) -> f32 {
        let length = self.step.upper + self.step.lower;
        let across = self.side.powi(2) - self.bind.powi(2);
        self.step.rise
            + (length * length - self.step.forward.powi(2) - across)
                .max(0.)
                .sqrt()
            - length
    }

    // Hip, knee and ankle pitch, then the splay of the whole leg.
    fn angles(self, pelvis: f32) -> [f32; 4] {
        let length = self.step.upper + self.step.lower;
        let down = length + pelvis - self.step.rise;
        let to = self.pelvis.inverse() * Vec3::new(self.side, -down, self.step.forward);
        let flat = (to.xy().length_squared() - self.bind.powi(2))
            .max(0.)
            .sqrt();
        let splay = to.x.atan2(-to.y) - self.bind.atan2(flat);
        let [hip, knee, ankle] = Step {
            forward: to.z,
            rise: length + pelvis - flat,
            ..self.step
        }
        .angles(pelvis);
        [hip, knee, ankle, splay.clamp(-0.6, 0.6)]
    }
}

/// Both procedural steps and pinned IK need the fitted footprint. A riser
/// splits it across two treads. Rest on the upper one instead of fitting a
/// ramp through the step, which would bury the ball or toe. `swing` is how far
/// the foot is off the ground. Only a swinging foot rises for a riser ahead.
fn sole_patch(
    ankle: Vec3,
    facing: Quat,
    [heel, toe]: [f32; 2],
    height: impl Fn(Vec3) -> f32,
    swing: f32,
) -> (f32, f32, f32) {
    const MAX_RELIEF_M: f32 = 0.22;
    const MAX_GRADE: f32 = 0.55;
    const HALF_WIDTH_M: f32 = 0.065;
    let forward = facing * Vec3::Z;
    let cross = facing * Vec3::X * HALF_WIDTH_M;
    let centre = height(ankle);
    let rear = height(ankle + forward * heel);
    let tip = height(ankle + forward * toe);
    let ball_z = 0.7 * toe;
    let ball = height(ankle + forward * ball_z);
    let left = height(ankle + cross);
    let right = height(ankle - cross);
    // Compare adjacent *unclipped* samples. A crease can depart from the
    // heel-to-toe plane without exceeding a walkable grade on either side.
    let edge = |rise: f32, span: f32| rise.abs() > MAX_GRADE * span + 0.001;
    // A trailing ankle can be more than 440 mm from the actor in a run.
    // Keep the curb limit while allowing the rise of a full stride on a hill.
    let reach = MAX_RELIEF_M.max(MAX_GRADE * ankle.xz().length());
    let bounded = |floor: f32| floor.clamp(-reach, reach);
    let grade = (tip - rear) / (toe - heel);
    let plane = rear - grade * heel;
    const EDGE_TOLERANCE_M: f32 = 0.012;
    let uneven = (centre - plane).abs() > EDGE_TOLERANCE_M
        || (ball - (plane + grade * ball_z)).abs() > EDGE_TOLERANCE_M
        || (centre - 0.5 * (left + right)).abs() > EDGE_TOLERANCE_M;
    if uneven
        && (edge(centre - rear, -heel)
            || edge(tip - ball, toe - ball_z)
            || edge(left - centre, HALF_WIDTH_M)
            || edge(right - centre, HALF_WIDTH_M)
            || {
                // The longest gap can hide a 45 mm curb. Split it only on
                // uneven ground, keeping the common planar path at six probes.
                let mid = height(ankle + forward * (0.5 * ball_z));
                edge(mid - centre, 0.5 * ball_z) || edge(ball - mid, 0.5 * ball_z)
            })
    {
        return (
            bounded(centre.max(rear).max(tip).max(ball).max(left).max(right)),
            0.,
            0.,
        );
    }
    // Raise the fitted plane just enough to clear every sampled point.
    let mut floor = centre
        .max(plane)
        .max(ball - grade * ball_z)
        .max(0.5 * (left + right));
    if swing > 0. {
        // Start lifting before a moving toe crosses a riser. Locate the lip
        // only when the rise ahead exceeds what a continuous hill can do.
        const LOOKAHEAD_M: f32 = 0.24;
        // The swing height at which the foot has risen for the whole step. A
        // toe planted 75 mm short of the riser reaches it in five ticks. Lower
        // values lift it too fast, and higher ones leave a jump at the lip.
        const FULL_LIFT_SWING: f32 = 0.19;
        let ahead = |d| height(ankle + forward * (toe + d));
        let top = ahead(LOOKAHEAD_M);
        if edge((top - tip).max(0.), LOOKAHEAD_M) {
            let (mut low, mut high) = (0., LOOKAHEAD_M);
            for _ in 0..6 {
                let mid = (low + high) * 0.5;
                if ahead(mid) > (tip + top) * 0.5 {
                    high = mid;
                } else {
                    low = mid;
                }
            }
            floor += (top - high - floor).max(0.) * smooth(swing / FULL_LIFT_SWING);
        }
    }
    let slope = (-grade).atan().clamp(-0.5, 0.5);
    let roll = ((left - right) / (2. * HALF_WIDTH_M))
        .atan()
        .clamp(-0.45, 0.45);
    (bounded(floor), slope, roll)
}

/// Combine planting and swing clearance before limiting each joint's turn
/// from the animation. Both corrections are expressed in model space.
fn leg_turns(root: Vec3, leg: crate::ik::TwoBonePose, lift_m: f32, forward: Vec3) -> [Quat; 2] {
    if lift_m > 1e-4
        && let Some(adjust) = crate::ik::compensate_pelvis_drop(root, leg, lift_m, forward)
    {
        // The second hip turn carries the first knee turn into a new frame.
        let hip = adjust.root_delta * leg.root_delta;
        let knee =
            adjust.mid_delta * adjust.root_delta * leg.mid_delta * adjust.root_delta.inverse();
        return [hip, knee]
            .map(|turn| crate::ik::bounded(turn.normalize(), crate::ik::MAX_JOINT_TURN_RAD));
    }
    [leg.root_delta, leg.mid_delta]
}

fn pose(
    (valley, paving): (Option<Res<Valley>>, Option<Res<crate::scenery::Paving>>),
    (qa, tea): (
        Option<Res<crate::secondary::render::Metrics>>,
        Option<Res<crate::tea::TeaBreak>>,
    ),
    mut props: Option<ResMut<carried_props::BundleSupport>>,
    (journal, time): (Option<Res<crate::RegionJournal>>, Option<Res<Time>>),
    mut rigs: Query<(
        Entity,
        &ChildOf,
        &mut Response,
        &mut Skeleton,
        Has<crate::avatar::PlayerRig>,
    )>,
    mut bones: Query<&mut Transform>,
    mut saved: ResMut<ClipPose>,
) {
    if let Some(support) = props.as_deref_mut() {
        support.0 = None;
    }
    let Some(valley) = valley else { return };
    let pin_dt = time.as_deref().map_or(STEP_S, |t| {
        let dt = t.delta_secs();
        if dt.is_finite() && dt >= 0. { dt } else { 0. }
    });
    for (entity, parent, mut response, mut rig, player) in &mut rigs {
        let clip = if player && qa.is_some() {
            journal.as_ref().map_or(0, |j| j.sim().tick())
        } else {
            0
        };
        let squat = crate::motion_qa::hold(clip, 1020, 1080);
        let high = crate::motion_qa::hold(clip, 1080, 1140);
        let arm_raise = crate::motion_qa::hold(clip, 660, 740);
        let Ok(&actor) = bones.get(parent.parent()) else {
            continue;
        };
        let Ok(root) = bones.get(entity) else {
            continue;
        };
        let (teleported, actor_step) = rig.pins.step_actor(actor.translation, actor.rotation);
        if teleported {
            let gait = &mut response.gait;
            gait.pivot.reset();
            gait.steering.reset();
            gait.skills.reset();
            (gait.bank, gait.bank_rate, gait.bank_goal) = (0., 0., 0.);
        }
        let scale = root.scale.y.max(0.01);
        let height = |local: Vec3| {
            let at = actor.translation + actor.rotation * (local * scale);
            let terrain = valley.point(at.xz()).y;
            paving
                .as_ref()
                .map_or(terrain, |p| p.height(at.xz(), terrain))
        };
        // The ground under the actor, and the relief under each foot against
        // it. A landing must follow the relief before the actor is down.
        let origin = height(Vec3::ZERO);
        let base = ((origin - actor.translation.y) / scale).clamp(-0.22, 0.22);
        let mut pivot_yaw = response.gait.pivot.yaw_offset_rad();
        let forward = actor.rotation * Vec3::Z;
        let visible = forward.x.atan2(forward.z) + pivot_yaw;
        pivot_yaw += response.gait.combat.guard_turn(visible);
        let pivot_quat = Quat::from_rotation_y(pivot_yaw);
        let turning = response.gait.pivot.yaw_offset_rad() != 0.;
        rig.pins.face(pivot_quat, turning);
        // The stride is laid out ahead of the visible body, not of the actor.
        let relief = |local: Vec3| (height(pivot_quat * local) - origin) / scale;
        let stairs = response.gait.stairs();
        let gait = &response.gait;
        // Only paving has risers, and only a stride meets one.
        let step_ahead = if paving.is_some() && gait.speed > PIVOT_STOP_MPS {
            1.
        } else {
            0.
        };
        let (walking, run) = gait.weights();
        let (air, plant) = (gait.air, gait.plant);
        // Lets go of the ground as fast as the actor leaves it.
        let hold = (1. - air).powi(4);
        let stride = walking * (1. - air);
        let phase = gait.phase + gait.coast;
        let feet_phase = phase;
        let hips = rig.hips.model.translation;
        let legs = [0, 1].map(|i| Leg::new(&rig.sides[i], gait.flight_pose([1., -1.][i])));
        // Laid over the gait. Its pelvis goes through the same leg solver, so the
        // soles stay where the ground and the stride put them.
        let gesture = gait.gestures.sample(Legs {
            thigh_m: legs[0].upper,
            shin_m: legs[0].lower,
            hip_m: legs[0].thigh - hips,
        });
        let stance =
            |amplitude: f32| gesture.map_or((Quat::IDENTITY, Vec3::ZERO), |g| g.pelvis(amplitude));
        // The feet stay on the actor's line of travel while the pelvis turns and
        // shifts over them.
        let ankle_at = |leg: &Leg, advance: f32| leg.foot + Vec3::Z * advance;
        // Ankle rise, pitch and roll that rest the sole on the relief.
        let footing = |leg: &Leg, advance: f32, swing: f32| {
            let ankle = ankle_at(leg, advance);
            let lift = swing * step_ahead;
            let (floor, slope, roll) = sole_patch(ankle, Quat::IDENTITY, leg.ends, relief, lift);
            // A tilted foot holds its ankle higher over the same ground.
            let tilt = Vec3::new(slope.tan(), 1., roll.tan()).length() - 1.;
            let floor = floor + leg.lever * tilt;
            (floor, slope, roll)
        };
        let clear = stairs.lift_m.map(|lift| 0.09 + lift);
        let handover = walking * (HANDOVER_M[0] + HANDOVER_M[1] * run)
            + GESTURE_HANDOVER_M * gesture.map_or(0., |g| g.weight);
        let bob = |phase: f32| walking * phase.sin().powi(2) * 0.025;
        let dash = gait.dash;
        let pivot_crouch = gait.pivot.crouch_drop_m();
        let brace = gait.skills.brace();
        let leap = gait.skills.leap();
        let (landing_drop, landing_lean) = ajian_skills::landing(gait.crouch, phase, walking);
        let crouch = 0.003
            + landing_drop
            + DASH_DROP_M * dash
            + pivot_crouch
            + brace.drop_m
            + gesture.map_or(0., |g| g.drop_m());
        let swings = [0, 1].map(|i| gait.foot_path(i, phase, 1. - air).1);
        // Each foot's advance and fitted ground at this frame's phase, probed once.
        let feet = [0, 1].map(|i| {
            let (travel, swing) = gait.foot_path(i, phase, 1. - air);
            let advance = legs[i].advance(travel / scale);
            (advance, footing(&legs[i], advance, swing))
        });
        let rolls = feet.map(|(_, (_, _, roll))| roll * (1. - air));
        // Each segment turns ahead of the body into a curve. Fighter poses, dashes
        // and jumps keep their own facing.
        let leads = gait
            .steering
            .leads(gait.speed)
            .scaled((1. - dash) * (1. - gait.blow.weight) * (1. - gait.combat.weight()));
        // The pelvis at a share of the stride, and a leg solved from it.
        let posture = |phase: f32, amplitude: f32| {
            let trunk = gait.carriage(phase).trunk().scaled(walking * amplitude);
            let (facing, shift) = stance(amplitude);
            (
                turn(Vec3::Y, leads.hip * amplitude) * facing * turned(trunk.hips),
                shift + Vec3::X * trunk.sway,
            )
        };
        // A pitched foot turns about its toe or heel while it is on the ground. In
        // the swing it only has to stay high enough to keep that end off it.
        let rolled = |leg: &Leg, i: usize, phase: f32, amplitude: f32| {
            let (roll_off, pivot) = gait.roll_off(i, phase, amplitude);
            let (_, swing) = gait.foot_path(i, phase, amplitude);
            let full = rocker(roll_off, leg.lever, leg.ends);
            let spare = swing * clear[i] - full.y * (1. - pivot);
            let raised = soft_over(spare, SCUFF_M * swing) - spare;
            (roll_off, full * pivot + Vec3::Y * raised)
        };
        let folded = |reach: Reach, pelvis: f32, weight: f32| {
            let over = pelvis - reach.support();
            reach.raised(if weight > 0. {
                soft_over(over, RUN_FOLD_M * weight)
            } else {
                0.
            })
        };
        // The stride on the ground. Lower the shared pelvis enough for both
        // legs to reach. A hard minimum would snap both knees as support
        // changes sides.
        let supported = |phase: f32, level: bool| {
            let (facing, sway) = posture(phase, 1.);
            let reaches = [0, 1].map(|i| {
                let leg = &legs[i];
                let (travel, swing) = gait.foot_path(i, phase, 1.);
                let advance = leg.advance(travel / scale);
                let (floor, slope) = if level {
                    (0., 0.)
                } else {
                    // Grounded and not coasting, `feet` holds this very probe.
                    let (floor, slope, _) = if air == 0. && phase == feet_phase {
                        feet[i].1
                    } else {
                        footing(leg, advance, swing)
                    };
                    (floor + base * hold, slope)
                };
                let (roll_off, ankle) = rolled(leg, i, phase, 1.);
                let ankle = pitch(slope) * ankle;
                // The rocker consumes clearance normal to the slope. Its
                // vertical equivalent grows with the grade.
                let rise = floor + swing * clear[i] / slope.cos() + ankle.y;
                let step = leg.step(advance + ankle.z, rise, slope, roll_off);
                Reach::new(leg, step, hips, facing, sway)
            });
            let support = soft_min(reaches[0].support(), reaches[1].support(), handover);
            (reaches, support)
        };
        // A walk vaults over its standing leg, less a bob. A run sinks on it and
        // rises in flight, so its pelvis leans towards a spring from the height
        // at which either leg can touch down and leave.
        let heave = |phase: f32| {
            if run <= 0. {
                return -bob(phase);
            }
            let (facing, sway) = posture(phase, 1.);
            let reach = gait.stride_m() * gait.contact() * 0.5 / scale;
            let ends = [0, 1].map(|i| {
                let [front, back] = [reach, -reach].map(|travel| {
                    let step = legs[i].step(legs[i].advance(travel), 0., 0., 0.);
                    Reach::new(&legs[i], step, hips, facing, sway).support()
                });
                soft_min(front, back, SINK_BLEND_M)
            });
            let touch = soft_min(ends[0], ends[1], SINK_BLEND_M) - RUN_SLACK_M;
            let stride_s = gait.stride_m() / gait.speed.max(WALK_MPS);
            let spring = gait.cadence(phase).spring(stride_s) / scale;
            let rise = touch + spring - supported(phase, true).1;
            let sprung = smooth((gait.speed - WALK_MPS) / (SPRING_MPS - WALK_MPS));
            lerp(-bob(phase), RUN_SPRING * rise, sprung)
        };
        let striding = |phase: f32| {
            let (reaches, support) = supported(phase, false);
            let pelvis = support + heave(phase) - crouch - 0.56 * squat;
            let joints = reaches.map(|reach| folded(reach, pelvis, run).angles(pelvis));
            (joints, pelvis)
        };
        // Takeoff blends joints, not ankles. A nearly straight knee turns very
        // fast as its ankle starts to rise. The stride runs out
        // along the line of its last frame rather than around its own bends.
        let (mut joints, mut pelvis) = striding(gait.phase);
        let last = TAU * STEP_S * gait.speed / gait.stride_m();
        if last > 1e-4 && gait.coast.abs() > 1e-6 {
            let (before, low) = striding(gait.phase - last);
            let ahead = 1. + gait.coast / last;
            joints = [0, 1].map(|i| mix(before[i], joints[i], ahead));
            pelvis = lerp(low, pelvis, ahead);
        }
        joints = [0, 1].map(|i| {
            let [hip, knee, ankle] = legs[i].flight;
            mix(joints[i], [hip, knee, ankle, 0.], air)
        });
        let [left, right] = legs.map(|leg| leg.step(0., 0., 0., 0.).support());
        let aloft = left.min(right);
        pelvis = lerp(pelvis, aloft, air);
        // Landing blends ankles, so a sole follows the relief under where it is
        // and not under where the stride would have put it.
        // Eased, so that a short drop has let go of its flight pose at touchdown. What
        // is left of it would sink a sole into the ground.
        let shadow_plant = plant;
        let plant = smooth(plant);
        if plant > 1e-4 {
            let weight = 1. - air * (1. - plant);
            let under = base.max(0.) * weight + base.min(0.) * (1. - air);
            let (facing, sway) = posture(phase, 1. - air);
            let steps = [0, 1].map(|i| {
                let (travel, swing) = gait.foot_path(i, phase, 1. - air);
                let (forward, bent, foot) = legs[i].aloft();
                let advance = lerp(legs[i].advance(travel / scale), forward, air);
                let (floor, slope, _) = footing(&legs[i], advance, swing);
                let lift = swing * clear[i] / slope.cos();
                let (roll_off, ankle) = rolled(&legs[i], i, phase, 1. - air);
                let ankle = pitch(slope) * ankle;
                let rise = floor * weight + under + lift + ankle.y;
                let slope = lerp(slope, foot, air);
                let step = legs[i].step(advance + ankle.z, rise, slope, roll_off);
                let reach = Reach::new(&legs[i], step, hips, facing, sway);
                (reach, bent * air, lift)
            });
            let support = soft_min(
                steps[0].0.support(),
                steps[1].0.support(),
                handover * (1. - air) + LANDING_HANDOVER_M * air * plant,
            );
            // Bent legs hang above the ground. Lower the body until one meets it.
            let [left, right] = steps.map(|(_, bent, lift)| bent + lift);
            let sink = plant * air * soft_min(left, right, SINK_BLEND_M);
            let low = aloft
                + (support - aloft - under) * weight
                + under
                + (heave(phase) - crouch) * (1. - air)
                - 0.56 * squat
                - sink;
            joints = [0, 1].map(|i| {
                let (reach, bent, _) = steps[i];
                let reach = folded(reach.raised(bent - sink), low, run * (1. - air));
                mix(joints[i], reach.angles(low), plant)
            });
            pelvis = lerp(pelvis, low, plant);
        }
        let social = (PI * gait.social_s / SOCIAL_S).sin().powi(2);
        let reach = if gait.offer { social } else { 0. };
        let nod = 0.21 * social + 0.14 * gait.gather + 0.09 * gait.craft;
        // The pelvis settles with the feet as the actor leaves the ground. The
        // trunk keeps its lean.
        let cadence = gait.carriage(phase);
        let full = cadence.trunk().scaled(walking);
        let mut trunk = full.scaled(1. - air);
        trunk.chest.pitch = full.chest.pitch;
        trunk.head.pitch = full.head.pitch;
        let (hips_turn_base, hips_shift) = posture(phase, 1. - air);
        let hips_turn = (pivot_quat * hips_turn_base).normalize();
        let mut chest = trunk.chest.within(trunk.hips);
        let mut head = trunk.head.within(trunk.chest);
        chest.yaw += (leads.chest - leads.hip) * (1. - air);
        head.yaw += (leads.head - leads.chest) * (1. - air);
        let lean = gait.lean
            + landing_lean
            + stairs.pitch
            + brace.pitch
            + leap.pitch
            + 0.24 * gait.gather
            + 0.1 * gait.craft
            + 0.12 * gait.blow.weight
            + DASH_LEAN * dash;
        // A smooth union. Switching the largest weight kinks the arms.
        let still = (1. - gait.air) * (1. - gait.crouch) * (1. - dash);
        let moving = 1. - (1. - walking) * still;
        // The arms come down at their own rate. Their swing is gone before the
        // resting stride moves to its next phase.
        let carried = 1. - (1. - smooth(gait.poise / WALK_MPS)) * still;
        let bundle = props
            .as_ref()
            .filter(|_| player)
            .and_then(|_| carried_props::support(&rig, gait.hands.bundle_weight(), &bones));
        // Fades under a landing, a dash or a stride that is still coasting to rest.
        let tea = tea.as_ref().filter(|_| player).and_then(|tea| {
            let weight = tea.weight()
                * (1. - moving)
                * (1. - gait.blow.weight)
                * (1. - gait.combat.weight());
            (weight > 0.).then_some((weight, **tea))
        });
        // Procedural leg deltas before curb/slope Foot-IK and world-space pinning.
        let mut thigh_deltas = [Quat::IDENTITY; 2];
        let mut shin_deltas = [Quat::IDENTITY; 2];
        let mut foot_deltas = [Quat::IDENTITY; 2];
        let mut m_thighs = [Quat::IDENTITY; 2];
        let mut m_shins = [Quat::IDENTITY; 2];
        let mut m_foots = [Quat::IDENTITY; 2];
        let mut ik_weights = [0_f32; 2];
        let mut bearings = [Quat::IDENTITY; 2];
        let mut rocker_pitches = [0_f32; 2];
        let mut foot_grounds = [crate::ik::FootGround {
            hip: Vec3::ZERO,
            knee: Vec3::ZERO,
            ankle: Vec3::ZERO,
            ground_y_m: 0.,
            ground_normal: Vec3::Y,
            ankle_clearance_m: 0.,
            forward: Vec3::Z,
            pelvis_drop_m: 0.,
            weight: 0.,
        }; 2];
        let mut target_xzs = [Vec2::ZERO; 2];
        let pivot_pos = hips + hips_shift + Vec3::Y * pelvis;
        let treadmill = rig.pins.detect_treadmill(
            walking >= REST_WEIGHT || dash > 1e-4,
            phase,
            gait.speed,
            dash,
            actor_step,
        );
        let fwd_foot = pivot_quat * Vec3::Z;
        let pin_disabled = teleported || gait.flying || air > 0.25 || gait.dashing || gait.dodging;
        for i in 0..2 {
            let side = rig.sides[i];
            let sign = if i == 0 { 1. } else { -1. };
            // Solved in leg pitch. Apply as turns from the bind pose.
            let ([hip, knee, ankle, splay], [upper, lower]) = (joints[i], legs[i].pitch);
            let (hip, knee, ankle) = (hip - upper, knee + upper - lower, ankle + lower);
            let lift = if i == 0 { high } else { 0. };
            let bend = squat + lift;
            let shin = (hip + knee) * (1. - bend);
            let hip = hip * (1. - bend) - 1.31 * squat - 1.922 * lift;
            thigh_deltas[i] = (turn(Vec3::Z, splay * (1. - bend))
                * pitch(hip)
                * turn(Vec3::Z, -sign * 0.103 * squat))
            .normalize();
            shin_deltas[i] = (pitch(knee * (1. - bend) + 1.85 * lift)
                * Quat::from_rotation_x(2.60 * squat))
            .normalize();
            // The sole faces the ground whatever the pelvis and the leg do.
            let level = pitch(-shin)
                * turn(Vec3::Z, -splay * (1. - bend))
                * hips_turn_base.inverse()
                * pitch(shin);
            foot_deltas[i] =
                (level * pitch(ankle * (1. - bend) - 1.29 * squat) * turn(Vec3::Z, rolls[i]))
                    .normalize();
            m_thighs[i] = (hips_turn * thigh_deltas[i]).normalize();
            m_shins[i] = (m_thighs[i] * shin_deltas[i]).normalize();
            let planted = swings[i] <= PIN_SWING_EPS && !pin_disabled && bend < 0.01;
            let bearing = Quat::from_rotation_y(gait.steering.foot_yaw(i));
            bearings[i] = bearing;
            m_foots[i] = (bearing * m_shins[i] * foot_deltas[i]).normalize();
            foot_deltas[i] = (m_shins[i].inverse() * m_foots[i]).normalize();

            let hip_m = pivot_pos + hips_turn * (side.thigh.model.translation - hips);
            let knee_m =
                hip_m + m_thighs[i] * (side.shin.model.translation - side.thigh.model.translation);
            let ankle_m =
                knee_m + m_shins[i] * (side.foot.model.translation - side.shin.model.translation);

            let (roll_off, ankle_rocker) = rolled(&legs[i], i, phase, 1. - air);
            rocker_pitches[i] = roll_off;
            let rocker_xz = (bearing * pivot_quat * Vec3::new(0., 0., ankle_rocker.z)).xz();
            let sample_ground = |local: Vec3| (height(local) - actor.translation.y) / scale;
            // Fit the sole at its unrolled anchor, just like the stride. At
            // heel-off the ankle moves forward but the toe stays on its tread.
            // Evaluate that same plane under the moving ankle on a slope.
            let ground_patch = |xz: Vec2| {
                let p = Vec3::new(xz.x, 0., xz.y);
                let lift = swings[i] * step_ahead;
                let (floor_y, slope_rad, roll_rad) =
                    sole_patch(p, pivot_quat, side.ends, sample_ground, lift);
                let normal = pivot_quat
                    * Vec3::new(-roll_rad.tan(), 1., slope_rad.tan())
                        .try_normalize()
                        .unwrap_or(Vec3::Y);
                let ankle_floor = floor_y - normal.xz().dot(rocker_xz) / normal.y;
                (ankle_floor, slope_rad, roll_rad, normal)
            };

            let anchor = ankle_m.xz() - rocker_xz;
            let proc_patch = ground_patch(anchor);
            let (proc_ground_y, _, _, proc_normal) = proc_patch;
            let nominal_anchor = Vec3::new(anchor.x, proc_ground_y, anchor.y);
            let max_horiz_reach = (legs[i].upper + legs[i].lower) * PIN_MAX_REACH_RATIO;
            let pinned_xz = rig.pins.resolve_foot(
                i,
                planted,
                treadmill,
                pin_disabled || bend >= 0.01,
                nominal_anchor,
                Vec2::new(hip_m.x, hip_m.z),
                max_horiz_reach,
                actor.translation,
                actor.rotation,
                scale,
                pin_dt,
            );
            let target_xz = pinned_xz + rocker_xz;
            target_xzs[i] = target_xz;

            // A slow swing can outlast the release, so the release weight takes
            // the solver to zero by itself.
            let swing_fade = if planted {
                1.
            } else {
                rig.pins.release_weight(i) * (1. - swings[i] / PIN_SWING_RELEASE).clamp(0., 1.)
            };
            let ik_w = swing_fade * (1. - air) * (1. - bend).clamp(0., 1.);
            ik_weights[i] = ik_w;
            #[cfg(test)]
            {
                rig.pins.ik_weights[i] = ik_w;
            }

            // An unpinned foot keeps the anchor that was just probed.
            let (ground_y_m, slope_ik, roll_ik, ground_normal) = if pinned_xz == anchor {
                proc_patch
            } else {
                ground_patch(pinned_xz)
            };
            let base_clearance = (legs[i].lever + ankle_rocker.y).max(0.);
            let proc_floor_ankle_y = proc_ground_y + base_clearance / proc_normal.y.max(0.2);
            let procedural_lift = (ankle_m.y - proc_floor_ankle_y).max(0.);
            foot_grounds[i] = crate::ik::FootGround {
                hip: hip_m,
                knee: knee_m,
                ankle: ankle_m,
                ground_y_m,
                ground_normal,
                ankle_clearance_m: base_clearance + procedural_lift * ground_normal.y.max(0.2),
                forward: fwd_foot,
                pelvis_drop_m: 0.,
                weight: ik_w,
            };
            // The contact shadow lies under the IK target, or under the stride
            // once the solver has let go of the foot.
            if let Some(mut shadow) = side.shadow.and_then(|id| bones.get_mut(id).ok()) {
                let lifted = |ground: f32| ground.clamp(-0.22, 0.22) + 0.0006 / scale;
                let (translation, slope, roll, plant) = if ik_w > 1e-4 {
                    let ankle_pos = Vec3::new(target_xz.x, 0., target_xz.y);
                    let centre = ankle_pos + fwd_foot * 0.04;
                    let y = lifted(sample_ground(centre));
                    (Vec3::new(centre.x, y, centre.z), slope_ik, roll_ik, plant)
                } else {
                    let (advance, (_, slope, roll)) = feet[i];
                    let centre = ankle_at(&legs[i], advance) + Vec3::Z * 0.04;
                    let y = lifted(base + relief(centre));
                    let at = pivot_quat * Vec3::new(centre.x, y, centre.z);
                    (at, slope, roll, shadow_plant)
                };
                let strength = lerp(hold, 1. - air, plant) * (1. - swings[i]);
                shadow.translation = translation;
                shadow.rotation = pivot_quat * pitch(slope) * turn(Vec3::Z, roll);
                shadow.scale = Vec3::new(0.115 * strength, 1., 0.205 * strength);
            }
        }
        let ik_poses = crate::ik::solve_feet_ground_ik(foot_grounds, target_xzs);
        let ik_pelvis_drop = ik_poses
            .iter()
            .flatten()
            .map(|p| p.pelvis_drop_m)
            .fold(0_f32, f32::max);
        pelvis -= ik_pelvis_drop;
        for i in 0..2 {
            if let Some(ik_pose) = ik_poses[i] {
                // A pinned downhill leg can lower both hips. The unpinned
                // share of the other leg must keep its procedural clearance.
                let lift = ik_pelvis_drop * (1. - ik_weights[i]);
                if ik_weights[i] <= 1e-4 && lift <= 1e-4 {
                    continue;
                }
                let root = foot_grounds[i].hip - Vec3::Y * ik_pelvis_drop;
                let [hip, knee] = leg_turns(root, ik_pose.leg, lift, fwd_foot);
                let m_thigh_new = (hip * m_thighs[i]).normalize();
                let m_shin_new = (knee * hip * m_shins[i]).normalize();
                thigh_deltas[i] = (hips_turn.inverse() * m_thigh_new).normalize();
                shin_deltas[i] = (m_thigh_new.inverse() * m_shin_new).normalize();
                // The solver already weighted the target slope. Fade out
                // the procedural slope before applying that delta once.
                let rocker = bearings[i] * pivot_quat * pitch(rocker_pitches[i]);
                let m_foot_new =
                    (ik_pose.foot_delta * m_foots[i].slerp(rocker, ik_weights[i])).normalize();
                foot_deltas[i] = (m_shin_new.inverse() * m_foot_new).normalize();
            }
        }
        let hips_parent_inv = rig.hips_parent_inv;
        let mut apply = |joint: Joint, delta: Quat, weight: f32| {
            let Ok(mut bone) = bones.get_mut(joint.entity) else {
                return;
            };
            saved
                .0
                .push((joint.entity, bone.rotation, bone.translation));
            bone.rotation = blend(bone.rotation, joint.rotated(delta), weight);
            if joint.entity == rig.hips.entity {
                let offset = hips_shift + Vec3::Y * pelvis;
                let local = hips_parent_inv.transform_vector3(offset);
                if local.is_finite() {
                    bone.translation = joint.rest.translation + local;
                }
            }
        };
        apply(rig.hips, hips_turn, 1.);
        let torso = moving
            .max(gait.gather)
            .max(gait.craft)
            .max(social)
            .max(gait.blow.weight);
        let chest_share = if rig.chest.is_some() { 0.45 } else { 0. };
        let bend = |weight| {
            turn(Vec3::Z, (gait.bank + brace.roll + chest.roll) * weight)
                * pitch((lean + chest.pitch) * weight)
                * turn(Vec3::Y, chest.yaw * weight)
        };
        apply(rig.spine, bend(1. - chest_share), torso);
        if let Some(chest) = rig.chest {
            apply(chest, bend(chest_share), torso);
        }
        apply(
            rig.head,
            // A jump aims the head itself, whatever its trunk does.
            pitch(
                nod - lean * HEAD_LEVEL + head.pitch + leap.look - leap.pitch * (1. - HEAD_LEVEL),
            ) * turn(Vec3::Y, head.yaw)
                * turn(Vec3::Z, head.roll),
            torso,
        );
        for i in 0..2 {
            let side = rig.sides[i];
            let sign = if i == 0 { 1. } else { -1. };
            apply(side.thigh, thigh_deltas[i], 1.);
            apply(side.shin, shin_deltas[i], 1.);
            apply(side.foot, foot_deltas[i], 1.);
            let arm = cadence.arm(i, stride);
            let action = if i == 1 {
                gait.gather * 0.7 + reach * 0.98
            } else {
                reach * 0.42
            };
            let lift = action + 0.74 * gait.craft;
            let spread = 1.34 - 0.07 * run - 0.53 * gait.air - DASH_ARM_SPREAD * dash - arm.out;
            let raise = if i == 0 { arm_raise } else { 0. };
            // The right arm strikes. Its weight is separate because the lift
            // passes one radian.
            let blow = if i == 1 { gait.blow } else { default() };
            let arm_weight = carried
                .max(lift)
                .max(gait.craft)
                .max(raise)
                .max(blow.weight);
            apply(
                side.arm,
                // The arms swing less and trail behind a dash.
                pitch(
                    ((arm.swing - trunk.chest.pitch) * (1. - 0.5 * dash) + DASH_ARM_SWEEP * dash)
                        * (1. - blow.weight)
                        - leap.arms * (1. - blow.weight)
                        - lift
                        - blow.lift
                        - 0.28 * gait.air,
                ) * turn(Vec3::Y, -sign * 1.3 * raise)
                    * turn(Vec3::Z, -sign * spread * (1. - raise))
                    * pitch(arm.inward * (1. - raise) * (1. - blow.weight)),
                arm_weight,
            );
            apply(
                side.elbow,
                turn(
                    Vec3::Y,
                    -sign
                        * (1.48 * raise
                            + lerp(arm.elbow, HANG_ELBOW, DASH_ELBOW_SHARE * dash)
                            + 0.39 * gait.air
                            + 0.43 * gait.craft),
                ),
                arm_weight,
            );
            if let Some((weight, arms)) = bundle {
                apply(side.arm, arms[i][0], weight);
                apply(side.elbow, arms[i][1], weight);
            }
        }
        if let Some(gesture) = &gesture {
            let turns = gesture.trunk(rig.chest.is_some(), rig.neck.is_some());
            let trunk = [Some(rig.spine), rig.chest, rig.neck, Some(rig.head)];
            for (joint, delta) in trunk.into_iter().zip(turns) {
                if let Some(joint) = joint {
                    saved.repose(&mut bones, joint.entity, |posed| joint.over(posed, delta));
                }
            }
        }
        // The stance has bent the trunk by now, and the cup stands upright on it.
        let tea = tea.and_then(|(weight, tea)| {
            let trunk = rig.trunk().fold(Quat::IDENTITY, |turn, joint| {
                turn * bones
                    .get(joint.entity)
                    .map_or(Quat::IDENTITY, |bone| joint.turn_of(bone.rotation))
            });
            Some((weight, rig.tea_hold(&tea, trunk.normalize())?))
        });
        let mut repose = |id: Entity, pose: &dyn Fn(Quat) -> Quat| {
            saved.repose(&mut bones, id, pose);
        };
        if let Some((weight, hold)) = &tea {
            for (side, [upper, fore, _]) in rig.sides.iter().zip(hold.turns) {
                for (joint, delta) in [(side.arm, upper), (side.elbow, fore)] {
                    repose(joint.entity, &|posed| {
                        blend(posed, joint.rotated(delta), *weight)
                    });
                }
            }
        }
        let mut wrists = [None; 2];
        if let Some(gesture) = gesture {
            for (i, side) in rig.sides.iter().enumerate() {
                let Some([blade, upper, fore, wrist]) = gesture.arm(i, side.shoulder.is_some())
                else {
                    continue;
                };
                if let Some(shoulder) = side.shoulder {
                    repose(shoulder.entity, &|posed| shoulder.over(posed, blade));
                }
                for (joint, delta) in [(side.arm, upper), (side.elbow, fore)] {
                    repose(joint.entity, &|posed| {
                        blend(posed, joint.rotated(delta), gesture.weight)
                    });
                }
                wrists[i] = Some((gesture.weight, wrist));
            }
        }
        // Speech takes the arms and hands that nothing above has claimed.
        let speech = gait.gestures.speaking();
        for (side, hand) in rig.sides.iter().zip(speech) {
            let Some(hand) = hand else {
                continue;
            };
            for (joint, delta, weight) in [
                (side.arm, hand.upper, hand.weights[0]),
                (side.elbow, hand.lower, hand.weights[1]),
            ] {
                repose(joint.entity, &|posed| {
                    blend(posed, joint.rotated(delta), weight)
                });
            }
        }
        gait.combat.apply(&rig, |joint, delta, weight| {
            repose(joint.entity, &|posed| {
                blend(posed, joint.rotated(delta), weight)
            });
        });
        let tea = tea.map(|(weight, hold)| hand_pose::Tea {
            weight,
            grip: hold.grip,
            wrists: hold.turns.map(|[_, _, wrist]| wrist),
        });
        let bundle = bundle.map(|(weight, arms)| (weight, arms.map(|[_, _, wrist]| wrist)));
        rig.hands
            .blend_hands(&gait.hands, bundle, wrists, tea, &mut repose);
        rig.hands.blend_speech(speech, repose);
        if let (Some(support), Some(_)) = (props.as_deref_mut(), bundle) {
            support.0 = Some(entity);
        }
    }
}

#[cfg(test)]
pub(crate) fn test_rig(world: &mut World, actor: Entity) -> [Entity; 4] {
    // A minimalist rig with no chest or animation player exercises the
    // unkeyed bones and the optional-chest fallback in the CPU scene.
    let mut joint = |y| {
        let model = Transform::from_xyz(0., y, 0.);
        Joint {
            entity: world.spawn(model).id(),
            model,
            rest: model,
        }
    };
    let hips = joint(0.85);
    let skeleton = Skeleton {
        hips,
        hips_parent_inv: parent_inverse(hips),
        spine: joint(1.),
        chest: None,
        neck: None,
        head: joint(1.4),
        hands: default(),
        pins: FootPinState::default(),
        sides: [0, 1].map(|_| Side {
            thigh: joint(0.83),
            shin: joint(0.47),
            foot: joint(0.1),
            sole_y: 0.,
            ends: SHOE_ENDS_M,
            shadow: None,
            shoulder: None,
            arm: joint(1.26),
            elbow: joint(1.26),
            wrist: None,
        }),
    };
    let [head, arm, knee] = [
        skeleton.head.entity,
        skeleton.sides[1].arm.entity,
        skeleton.sides[0].shin.entity,
    ];
    let rig = world
        .spawn((
            ChildOf(actor),
            Transform::default(),
            Response::default(),
            skeleton,
        ))
        .id();
    [rig, head, arm, knee]
}

/// Moves the joints of a [`test_rig`] to an avatar's bind positions, in metres.
/// `at` covers the trunk and the left limbs, and the right side mirrors them.
#[cfg(test)]
pub(crate) fn fit_rig(world: &mut World, rig: Entity, at: impl Fn(&str) -> Vec3) {
    let mut skeleton = world.get_mut::<Skeleton>(rig).unwrap();
    let placed: Vec<_> = skeleton
        .joints_mut()
        .into_iter()
        .map(|(name, joint)| {
            let mut model = match name.strip_prefix("right_") {
                Some(limb) => at(limb) * Vec3::new(-1., 1., 1.),
                None => at(name.strip_prefix("left_").unwrap_or(name)),
            };
            std::mem::swap(&mut joint.model.translation, &mut model);
            joint.rest = joint.model;
            (joint.entity, joint.rest)
        })
        .collect();
    skeleton.hips_parent_inv = parent_inverse(skeleton.hips);
    for (entity, rest) in placed {
        *world.get_mut::<Transform>(entity).unwrap() = rest;
    }
}

#[cfg(test)]
#[path = "tea_grip_tests.rs"]
mod tea_grip_tests;

#[cfg(test)]
#[path = "gait_continuity.rs"]
mod gait_continuity;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contact_blob_has_a_darker_core_inside_the_same_feather() {
        let [core, _, _, peak] = contact_tone(Vec3::ZERO);
        let [mid, _, _, soft] = contact_tone(Vec3::X * 0.7);
        assert_eq!((peak, mid), (1., 1.));
        assert!(core < mid && soft < peak);
        assert_eq!(contact_tone(Vec3::X)[3], 0.);
    }

    #[test]
    fn footprint_mesh_has_16_tris_and_valid_attributes() {
        let mut world = World::new();
        world.init_resource::<Assets<Mesh>>();
        world.init_resource::<Assets<StandardMaterial>>();
        let shadow = ContactShadow::from_world(&mut world);
        let mesh = world.resource::<Assets<Mesh>>().get(&shadow.0).unwrap();

        assert_eq!(
            mesh.primitive_topology(),
            bevy::mesh::PrimitiveTopology::TriangleList
        );
        let indices: Vec<usize> = mesh.indices().unwrap().iter().collect();
        assert_eq!(indices.len() % 3, 0);
        let tri_count = indices.len() / 3;
        assert_eq!(tri_count, 16, "Footprint mesh must be exactly 16 triangles");

        let positions = mesh
            .attribute(Mesh::ATTRIBUTE_POSITION)
            .unwrap()
            .as_float3()
            .unwrap();
        let normals = mesh
            .attribute(Mesh::ATTRIBUTE_NORMAL)
            .unwrap()
            .as_float3()
            .unwrap();
        let uvs = match mesh.attribute(Mesh::ATTRIBUTE_UV_0).unwrap() {
            bevy::mesh::VertexAttributeValues::Float32x2(v) => v,
            other => panic!("expected Float32x2 UVs, got {other:?}"),
        };
        let colors = match mesh.attribute(Mesh::ATTRIBUTE_COLOR).unwrap() {
            bevy::mesh::VertexAttributeValues::Float32x4(v) => v,
            other => panic!("expected Float32x4 colors, got {other:?}"),
        };

        assert_eq!(positions.len(), 17);
        assert_eq!(normals.len(), positions.len());
        assert_eq!(uvs.len(), positions.len());
        assert_eq!(colors.len(), positions.len());

        for (i, ((&p, &n), (&uv, &c))) in positions
            .iter()
            .zip(normals)
            .zip(uvs.iter().zip(colors))
            .enumerate()
        {
            assert!(p.iter().all(|v| v.is_finite()), "non-finite pos {i}");
            assert!(n.iter().all(|v| v.is_finite()), "non-finite normal {i}");
            assert!(uv.iter().all(|v| v.is_finite()), "non-finite uv {i}");
            assert!(c.iter().all(|v| v.is_finite()), "non-finite color {i}");
            assert_eq!(n, [0., 1., 0.]);
            assert!((0.0..=1.0).contains(&uv[0]) && (0.0..=1.0).contains(&uv[1]));
            let r = Vec2::new(p[0], p[2]).length();
            if i == 0 {
                assert_eq!(p, [0., 0., 0.]);
                assert_eq!(c[3], 1.);
                assert!(c[0] < 0.5);
            } else {
                assert!((r - 1.).abs() < 1e-5, "rim vertex {i} radius {r}");
                assert!(c[3] < 1e-6, "rim vertex {i} alpha {}", c[3]);
            }
        }

        // Every triangle must wind CCW from +Y so it is never back-face culled.
        for tri in indices.as_chunks::<3>().0 {
            let a = Vec3::from(positions[tri[0]]);
            let b = Vec3::from(positions[tri[1]]);
            let c = Vec3::from(positions[tri[2]]);
            let cross = (b - a).cross(c - a);
            assert!(cross.y > 0., "triangle {tri:?} wound downwards: {cross:?}");
        }
    }

    #[test]
    fn fitted_soles_and_shadows_meet_the_paving() {
        let mut app = App::new();
        let mut paving = crate::scenery::Paving::default();
        let top = 0.019;
        paving.slab(Vec3::new(1., top, 1.), Vec2::splat(2.));
        app.insert_resource(paving)
            .insert_resource(Valley {
                id: crate::REGION,
                ground: crate::HeightMap::new(3, 3, 1.),
                houses: vec![],
            })
            .init_resource::<ClipPose>()
            .add_systems(Update, pose);
        let world = app.world_mut();
        let actor = world.spawn(Transform::from_xyz(1., 0.004, 1.)).id();
        let [root, ..] = test_rig(world, actor);
        let shadows = [0, 1].map(|_| world.spawn(Transform::default()).id());
        let mut rig = world.get_mut::<Skeleton>(root).unwrap();
        for (i, side) in rig.sides.iter_mut().enumerate() {
            side.sole_y = [0.006, -0.003][i];
            side.shin.model.translation.z = 0.035;
            side.shadow = Some(shadows[i]);
        }
        for scale in [0.88, 1., 1.12] {
            app.world_mut().get_mut::<Transform>(root).unwrap().scale = Vec3::splat(scale);
            app.update();
            let world = app.world();
            let rig = world.get::<Skeleton>(root).unwrap();
            let pose = |joint: Joint| *world.get::<Transform>(joint.entity).unwrap();
            for side in rig.sides {
                let hip = pose(side.thigh).rotation;
                let knee = hip * pose(side.shin).rotation;
                let thigh = side.thigh.model.translation;
                let shin = side.shin.model.translation;
                let foot = side.foot.model.translation;
                let ankle = thigh + pose(rig.hips).translation - rig.hips.rest.translation
                    + hip * (shin - thigh)
                    + knee * (foot - shin);
                let sole =
                    ankle + knee * pose(side.foot).rotation * Vec3::Y * (side.sole_y - foot.y);
                assert!((0.004 + scale * sole.y - top).abs() <= 0.002);
                let shadow = world.get::<Transform>(side.shadow.unwrap()).unwrap();
                assert!((0.004 + scale * shadow.translation.y - top).abs() < 0.001);
                assert!(shadow.scale.x > 0.);
            }
        }
    }

    // A foot the solver is not holding keeps the stride's shadow, sized by the
    // linear landing weight and not by the eased one.
    #[test]
    fn a_landing_shadow_without_ik_follows_the_linear_plant_weight() {
        let mut app = App::new();
        app.insert_resource(Valley {
            id: crate::REGION,
            ground: crate::HeightMap::new(3, 3, 1.),
            houses: vec![],
        })
        .init_resource::<ClipPose>()
        .add_systems(Update, pose);
        let world = app.world_mut();
        let actor = world.spawn(Transform::from_xyz(1., 0., 1.)).id();
        let [root, ..] = test_rig(world, actor);
        let shadows = [0, 1].map(|_| world.spawn(Transform::default()).id());
        for (side, shadow) in world
            .get_mut::<Skeleton>(root)
            .unwrap()
            .sides
            .iter_mut()
            .zip(shadows)
        {
            side.shadow = Some(shadow);
        }
        let gait = &mut world.get_mut::<Response>(root).unwrap().gait;
        (gait.speed, gait.phase, gait.air, gait.plant) = (WALK_MPS, 1., 0.5, 0.3);
        app.update();
        let world = app.world();
        let gait = &world.get::<Response>(root).unwrap().gait;
        let rig = world.get::<Skeleton>(root).unwrap();
        let (air, plant) = (gait.air, gait.plant);
        for (i, shadow) in shadows.into_iter().enumerate() {
            assert!(rig.pins.ik_weights[i] <= 1e-4);
            let swing = gait.foot_path(i, gait.phase + gait.coast, 1. - air).1;
            let strength = lerp((1. - air).powi(4), 1. - air, plant) * (1. - swing);
            assert!(strength > 0.);
            let scale = world.get::<Transform>(shadow).unwrap().scale;
            let expected = Vec3::new(0.115 * strength, 1., 0.205 * strength);
            assert_eq!(
                scale.to_array().map(f32::to_bits),
                expected.to_array().map(f32::to_bits),
                "side {i}: {scale} {expected}"
            );
        }
    }

    #[test]
    fn a_turning_body_steps_on_the_ground_it_faces() {
        let mut ground = crate::HeightMap::new(5, 5, 1.);
        for (i, y) in ground.data_mut().iter_mut().enumerate() {
            *y = (i / 5) as f32 * 0.4;
        }
        let mut app = App::new();
        app.insert_resource(Valley {
            id: crate::REGION,
            ground,
            houses: vec![],
        })
        .init_resource::<ClipPose>()
        .add_systems(Update, pose);
        let world = app.world_mut();
        let at = world.resource::<Valley>().point(Vec2::splat(2.));
        let actor = world.spawn(Transform::from_translation(at)).id();
        let [root, ..] = test_rig(world, actor);
        let shadow = world.spawn(Transform::default()).id();
        world.get_mut::<Skeleton>(root).unwrap().sides[0].shadow = Some(shadow);
        // Foot-IK places a planted foot. A swinging one rides the relief alone.
        let mut swinging = 0;
        for (yaw, step) in [0., PI / 2., -PI / 2., 3.]
            .into_iter()
            .flat_map(|yaw| (0..16).map(move |step| (yaw, step)))
        {
            let world = app.world_mut();
            let gait = &mut world.get_mut::<Response>(root).unwrap().gait;
            gait.speed = WALK_MPS;
            gait.phase = step as f32 / 16. * std::f32::consts::TAU;
            gait.pivot.yaw_blend = QuinticBlend::clamped(yaw, 0., 0., PIVOT_DURATION_S);
            app.update();
            let world = app.world();
            if world.get::<Skeleton>(root).unwrap().pins.ik_weights[0] > 0. {
                continue;
            }
            swinging += 1;
            let foot = at + world.get::<Transform>(shadow).unwrap().translation;
            let side = Vec2::new(yaw.cos(), -yaw.sin());
            assert!((foot - at).xz().dot(side).abs() < 1e-3, "{yaw}: {foot}");
            let floor = world.resource::<Valley>().point(foot.xz()).y;
            assert!(
                (foot.y - floor - 0.0006).abs() < 1e-4,
                "{yaw} at {step}: {foot} over {floor}"
            );
        }
        assert!(swinging >= 8, "{swinging}");
    }

    #[test]
    fn partial_release_preserves_the_ankle_target_when_the_bend_plane_turns() {
        let thigh = Vec3::NEG_Y * 0.356;
        let shin = Vec3::NEG_Y * 0.374;
        let root_delta = Quat::from_rotation_z(0.3) * Quat::from_rotation_x(-0.4);
        let mid_delta = Quat::from_rotation_x(0.6);
        let mid = root_delta * thigh;
        let leg = crate::ik::TwoBonePose {
            root_delta,
            mid_delta,
            mid,
            tip: mid + mid_delta * (root_delta * shin),
        };
        let lift_m = 0.05;
        let allocs = crate::heap::allocs(|| {
            let [hip, knee] = leg_turns(Vec3::ZERO, leg, lift_m, Vec3::Z);
            let ankle = hip * thigh + knee * (hip * shin);
            assert!(ankle.distance(leg.tip + Vec3::Y * lift_m) < 1e-4);
        });
        assert_eq!(allocs, 0);
    }

    #[test]
    fn partial_release_caps_both_turns_relative_to_the_animated_leg() {
        use crate::ik::{FootGround, MAX_JOINT_TURN_RAD, solve_feet_ground_ik};

        let foot = FootGround {
            hip: Vec3::ZERO,
            knee: Vec3::NEG_Y * 0.356,
            ankle: Vec3::NEG_Y * 0.730,
            ground_y_m: -0.730,
            ground_normal: Vec3::Y,
            ankle_clearance_m: 0.,
            forward: Vec3::Z,
            pelvis_drop_m: 0.,
            weight: 0.5,
        };
        let downhill = FootGround {
            ground_y_m: -1.080,
            weight: 1.,
            ..foot
        };
        let pose = solve_feet_ground_ik([foot, downhill], [Vec2::ZERO; 2])[0].unwrap();
        assert_eq!(pose.pelvis_drop_m, 0.350);
        let root = foot.hip - Vec3::Y * pose.pelvis_drop_m;
        let lift = pose.pelvis_drop_m * (1. - foot.weight);
        let [hip, knee] = leg_turns(root, pose.leg, lift, foot.forward)
            .map(|turn| turn.angle_between(Quat::IDENTITY));
        println!(
            "partial release hip {}°, knee {}°",
            hip.to_degrees(),
            knee.to_degrees()
        );
        assert!(hip <= MAX_JOINT_TURN_RAD && knee <= MAX_JOINT_TURN_RAD);
        assert!((knee - MAX_JOINT_TURN_RAD).abs() < 1e-5);
    }

    #[test]
    fn stair_walk_keeps_one_tread_per_stance_through_heel_off() {
        const RISE_M: f32 = 0.160;
        const STEPS: usize = 6;
        const FRAMES: usize = 24;
        // With the stair stride and without it: a planted sole never sees it.
        for (ascending, climbs) in [(true, false), (false, false), (true, true), (false, true)] {
            let mut app = App::new();
            app.insert_resource(Valley {
                id: crate::REGION,
                ground: crate::HeightMap::new(9, 9, 1.),
                houses: vec![],
            })
            .init_resource::<ClipPose>()
            .add_systems(Update, (restore_clip, pose).chain());
            let world = app.world_mut();
            let actor = world.spawn(Transform::default()).id();
            let [root, ..] = test_rig(world, actor);
            let gait = &mut world.get_mut::<Response>(root).unwrap().into_inner().gait;
            gait.speed = WALK_MPS;
            let tread = gait.stride_m() * 0.5;
            // Leave just 5 mm between the supporting toe (up) or heel (down)
            // and the higher tread. The rolling ankle moves farther than this.
            let edge = if ascending {
                SHOE_ENDS_M[1] + 0.005 - tread
            } else {
                SHOE_ENDS_M[0] - 0.005
            };
            let first = 2.;
            let level =
                |step: usize| (if ascending { step } else { STEPS + 1 - step }) as f32 * RISE_M;
            let mut paving = crate::scenery::Paving::default();
            // Include the approach and exit treads under the moving actor.
            for step in 0..=STEPS + 1 {
                let centre = first + edge + (step as f32 - 0.5) * tread;
                paving.slab(Vec3::new(4., level(step), centre), Vec2::new(2., tread));
            }
            app.insert_resource(paving);
            let mut plants = [0; 2];
            let mut previous = [false; 2];
            let mut worst = 0_f32;
            for tick in 0..STEPS * FRAMES {
                let step = tick / FRAMES;
                let t = (tick as f32 + 0.5) / FRAMES as f32;
                let mut pos = Vec3::new(4., 0., first + (t - 0.5) * tread);
                let world = app.world_mut();
                pos.y = world
                    .resource::<crate::scenery::Paving>()
                    .height(pos.xz(), 0.);
                world.get_mut::<Transform>(actor).unwrap().translation = pos;
                let gait = &mut world.get_mut::<Response>(root).unwrap().into_inner().gait;
                gait.phase = PI * t;
                if climbs {
                    let grade = if ascending { RISE_M } else { -RISE_M } / tread;
                    for _ in 0..4 {
                        gait.skills.advance(WALK_MPS, grade * WALK_MPS, false);
                    }
                    assert!(tick < FRAMES || gait.skills.grade() / grade > 0.9);
                }
                app.update();
                let world = app.world();
                let rig = world.get::<Skeleton>(root).unwrap();
                let i = step % 2;
                let locked = [0, 1].map(|j| rig.pins.is_locked(j));
                assert!(locked[i] && !locked[1 - i]);
                plants[i] += usize::from(locked[i] && !previous[i]);
                previous = locked;
                let bone = |j: Joint| *world.get::<Transform>(j.entity).unwrap();
                let side = rig.sides[i];
                let hips = bone(rig.hips);
                let thigh = hips.rotation * bone(side.thigh).rotation;
                let shin = thigh * bone(side.shin).rotation;
                let foot = shin * bone(side.foot).rotation;
                let [a, b, c] = [side.thigh, side.shin, side.foot].map(|j| j.model.translation);
                let ankle = pos
                    + hips.translation
                    + hips.rotation * (a - rig.hips.rest.translation)
                    + thigh * (b - a)
                    + shin * (c - b);
                let [heel, toe] = side.ends.map(|z| ankle + foot * Vec3::new(0., -c.y, z));
                let error = heel.y.min(toe.y) - level(step + 1);
                assert!(
                    error.abs() < 1e-4,
                    "ascending {ascending} climbs {climbs} tick {tick}: {error} m"
                );
                worst = worst.max(error.abs());
            }
            println!("ascending {ascending} climbs {climbs} plants {plants:?} worst {worst}");
            assert_eq!(plants, [STEPS / 2; 2]);
        }
    }

    #[test]
    fn stride_phase_survives_speed_changes_and_wraps() {
        let mut gait = Gait {
            phase: TAU - 0.02,
            ..default()
        };
        let mut prev = Vec3::ZERO;
        for speed in [WALK_MPS, RUN_MPS, 0.] {
            for _ in 0..90 {
                let before = gait.phase;
                let v = Vec3::Z * speed;
                gait.advance(v, v - prev, 0., 0., None);
                prev = v;
                let change = (gait.phase - before).rem_euclid(TAU);
                // A stand may move the phase, but only within its half cycle.
                if gait.weights().0 < REST_WEIGHT {
                    assert_eq!((gait.phase / PI) as i32, (before / PI) as i32);
                } else {
                    assert!(change < 0.22, "{before} -> {}", gait.phase);
                }
            }
        }
        assert!(gait.weights().0 < 1e-5);
        assert!((gait.phase % PI - REST_PHASE).abs() < 1e-5);
    }

    #[test]
    fn fitted_stride_preserves_stance_and_bounds_swing_without_allocating() {
        for speed in [WALK_MPS, (WALK_MPS + RUN_MPS) * 0.5, RUN_MPS] {
            let gait = Gait { speed, ..default() };
            let mut peak = 0_f32;
            let count = crate::heap::allocs(|| {
                for i in 0..512 {
                    let phase = TAU * i as f32 / 512.;
                    let (t, contact) = gait.contact_phase(phase);
                    let swing = ((t - contact) / (1. - contact)).max(0.);
                    let base = (PI * swing).sin().powi(2);
                    let (travel, lift) = gait.foot_path(0, phase, 1.);
                    assert_eq!(
                        travel,
                        gait.stride_m() * (contact * 0.5 - t + smooth(swing))
                    );
                    if base <= 0.5 {
                        assert_eq!(lift, base);
                    }
                    assert!((base..=1.).contains(&lift));
                    peak = peak.max(lift - base);
                }
            });
            eprintln!("fitted {speed} m/s peak extra lift {peak:.6}, allocations {count}");
            assert_eq!(count, 0);
            assert!((0.001..=0.007501).contains(&peak));
        }
    }

    #[test]
    fn planted_feet_track_travel_and_switch_sides_half_a_cycle_apart() {
        for speed in [WALK_MPS, RUN_MPS] {
            let mut gait = Gait {
                speed,
                pace: speed,
                phase: TAU * 0.2,
                ..default()
            };
            let (before, lift) = gait.foot_path(0, gait.phase, 1.);
            assert_eq!(lift, 0.);
            assert!(gait.foot_path(1, gait.phase, 1.).1 > 0.8);
            gait.advance(Vec3::Z * speed, Vec3::ZERO, 0., 0., None);
            let (after, lift) = gait.foot_path(0, gait.phase, 1.);
            assert_eq!(lift, 0.);
            assert!((before - after - speed * STEP_S).abs() < 1e-5);
            gait.phase += PI;
            assert!((gait.foot_path(1, gait.phase, 1.).0 - after).abs() < 1e-5);
        }
    }

    #[test]
    fn speed_blends_monotonically_and_turns_decay() {
        let mut gait = Gait::default();
        assert_eq!(gait.weights(), (0., 0.));
        let mut old = (0., 0.);
        for i in 1..=100 {
            gait.speed = RUN_MPS * i as f32 / 100.;
            let (walk, run) = gait.weights();
            assert!(walk >= old.0 && run >= old.1 && run <= walk);
            old = (walk, run);
        }
        assert_eq!(old, (1., 1.));
        let v = Vec3::Z * RUN_MPS;
        gait.advance(v, v, PI / 2., 0., None);
        assert!(gait.bank < 0. && gait.lean > 0.);
        for _ in 0..100 {
            gait.advance(v, Vec3::ZERO, 0., 0., None);
        }
        assert!(gait.bank.abs() + gait.lean.abs() < 1e-5);
    }

    #[test]
    fn a_reversal_banks_the_trunk_without_a_pop() {
        let v = Vec3::Z * RUN_MPS;
        let mut gait = Gait::default();
        let (mut last, mut speed, mut most) = (0., 0., 0_f32);
        for tick in 0..60 {
            // Two reversals the opposite way round, 200 ms apart.
            let yaw = match tick {
                0 => PI,
                12 => -PI,
                _ => 0.,
            };
            gait.advance(v, Vec3::ZERO, yaw, 0., None);
            let next = (gait.bank - last) / STEP_S;
            assert!((next - speed).abs() < 4., "tick {tick}: {speed} to {next}");
            (last, speed) = (gait.bank, next);
            most = most.max(gait.bank.abs());
        }
        assert!(most > 0.05, "the trunk must still lean: {most}");
    }

    #[test]
    fn descending_drop_airborne_threshold_is_inclusive_at_80mm() {
        for velocity in [Vec3::new(0., -1.2, 0.), Vec3::new(1.5, -0.8, 0.)] {
            for (clearance_mm, clearance_m, expect_airborne) in [
                (79, 0.079_f32, false),
                (80, 0.08_f32, true),
                (81, 0.081_f32, true),
            ] {
                let mut gait = Gait::default();
                gait.advance(velocity, Vec3::ZERO, 0., clearance_m, None);
                assert_eq!(
                    gait.flying, expect_airborne,
                    "velocity={velocity:?} clearance={clearance_mm}mm"
                );
                assert_eq!(
                    gait.footfall().0,
                    expect_airborne,
                    "footfall flying mismatch at {clearance_mm}mm"
                );
                if expect_airborne {
                    assert!(gait.air > 0., "air blend should rise at {clearance_mm}mm");
                } else {
                    assert_eq!(gait.air, 0., "air blend should stay 0 at {clearance_mm}mm");
                }
            }
        }
    }

    #[test]
    fn takeoff_apex_landing_and_recovery_are_bounded() {
        let mut gait = Gait::default();
        let mut prev = Vec3::ZERO;
        for i in 0..54 {
            let v = Vec3::Y * (4.5 - 0.165 * i as f32);
            gait.advance(
                v,
                v - prev,
                0.,
                0.075 + 0.065 * (i.min(53 - i)) as f32,
                None,
            );
            assert!(gait.flying && gait.air > 0. && gait.crouch == 0.);
            if i == 27 {
                assert!(gait.air > 0.99);
            }
            prev = v;
        }
        gait.advance(Vec3::ZERO, -prev, 0., 0.01, None);
        let first = gait.crouch;
        assert!(!gait.flying && first > 0.);
        // The blend keeps its velocity on contact, so it leaves slowly.
        assert!((0.8..1.).contains(&gait.air));
        for i in 0..120 {
            gait.advance(Vec3::ZERO, Vec3::ZERO, 0., 0.01, None);
            if i == 2 {
                assert!(gait.crouch > first);
            }
            if i == 5 {
                assert!(gait.air < 0.15 && gait.crouch > 0.25, "{gait:?}");
            }
            assert!((0.0..=1.).contains(&gait.crouch));
        }
        assert!(gait.crouch + gait.air < 1e-5);
    }

    #[test]
    fn a_grip_follows_the_wrist_and_the_view_follows_the_head() {
        let mut world = World::new();
        let actor = world.spawn_empty().id();
        let [root, ..] = test_rig(&mut world, actor);
        let mut rig = world.get::<Skeleton>(root).unwrap().without_hands();
        for (side, sign) in rig.sides.iter_mut().zip([1., -1.]) {
            let model = Transform::from_xyz(sign * 0.658, 1.26, 0.);
            side.elbow.model.translation = Vec3::new(sign * 0.426, 1.26, 0.);
            side.wrist = Some(Joint {
                entity: side.foot.entity,
                model,
                rest: model,
            });
        }
        let grips = [SAUCER_GRIP_M, Vec2::new(0.085, 0.03)];
        for bent in [
            Quat::IDENTITY,
            pitch(0.7),
            turn(Vec3::Z, -1.2) * pitch(-0.4),
        ] {
            let at = Vec3::new(2., 1., -3.);
            let wrist = Transform::from_translation(at).with_rotation(bent);
            let held = rig.grips(grips, |_| Some(wrist.into())).unwrap();
            for ((held, grip), sign) in held.into_iter().zip(grips).zip([1., -1.]) {
                let expected = at + bent * Vec3::new(sign * grip.x, -grip.y, 0.);
                assert!(held.distance(expected) < 1e-5, "{held} {expected}");
            }
        }
        assert!(rig.grips(grips, |_| None).is_none());
        rig.sides[0].wrist = None;
        assert!(
            rig.grips(grips, |_| Some(GlobalTransform::IDENTITY))
                .is_none()
        );

        // Turned to its left, the head has a camera straight ahead on its right.
        let head = Transform::from_xyz(0., 1.4, 0.).with_rotation(turn(Vec3::Y, 0.5));
        let eye = Vec3::new(0., 1.4, 3.);
        let seen = rig.seen_from(eye, |_| Some(head.into())).unwrap();
        assert!(seen.distance(3. * Vec3::new(-0.5_f32.sin(), 0., 0.5_f32.cos())) < 1e-5);
        assert!(rig.seen_from(eye, |_| None).is_none());
    }

    #[test]
    fn stance_reaches_both_heights_and_matches_pitch() {
        let step = Step {
            upper: 0.356,
            lower: 0.374,
            forward: 0.24,
            rise: 0.06,
            slope: -0.24,
            swing: 0.,
        };
        let opposite = Step {
            forward: -0.24,
            rise: -0.06,
            ..step
        };
        let pelvis = step.support().min(opposite.support()) - 0.003;
        for leg in [step, opposite] {
            let [hip, knee, foot] = leg.angles(pelvis);
            let offset =
                pitch(hip) * Vec3::NEG_Y * leg.upper + pitch(hip + knee) * Vec3::NEG_Y * leg.lower;
            assert!((offset.z - leg.forward).abs() < 1e-5);
            assert!((offset.y + leg.upper + leg.lower + pelvis - leg.rise).abs() < 1e-5);
            assert!((hip + knee + foot - leg.slope).abs() < 1e-5);
        }
    }

    #[test]
    fn rotated_rest_axes_and_extreme_inputs_stay_normalized() {
        let rest = Transform::from_rotation(Quat::from_rotation_z(PI / 2.));
        let joint = Joint {
            entity: Entity::PLACEHOLDER,
            rest,
            model: rest,
        };
        for angle in [f32::NAN, f32::INFINITY, -1e20, 1e20, PI / 2.] {
            let r = joint.rotated(pitch(angle));
            assert!(r.is_normalized() && r.angle_between(rest.rotation) <= 2.2001);
            assert!((r * Vec3::X).abs_diff_eq(pitch(angle) * Vec3::Y, 1e-5));
        }
    }

    #[test]
    fn bollo_quintic_c0_c1_c2_continuity_and_exact_convergence() {
        fn assert_copy<T: Copy>() {}
        assert_copy::<QuinticBlend>();
        assert_copy::<Inertializer>();
        assert_copy::<Vec3Inertializer>();
        assert_copy::<QuatInertializer>();
        assert_copy::<PivotTurn>();
        assert_copy::<FootPinState>();

        for (x0, v0, a0, duration) in [
            (1.25_f32, -2.5_f32, 4.0_f32, 0.25_f32),
            (-0.8, 3.0, -6.0, 0.15),
            (0.4, 1.5, 2.0, 0.40),
        ] {
            let b0 = QuinticBlend::new(x0, v0, a0, duration);
            assert!(b0.is_active());
            assert!((b0.duration_s() - duration).abs() < 1e-6);
            // Exact C0/C1/C2 at t = 0.
            assert!((b0.value() - x0).abs() < 1e-5);
            assert!((b0.velocity() - v0).abs() < 1e-4);
            assert!((b0.acceleration() - a0).abs() < 1e-3);

            // Finite-difference check of C1 & C2 across interior and boundaries.
            let h = 1e-3;
            let sample = |t: f32| {
                let mut b = b0;
                b.advance(t);
                (b.value(), b.velocity(), b.acceleration())
            };
            let (x_h, v_h, a_h) = sample(h);
            assert!(((x_h - x0) / h - 0.5 * (v0 + v_h)).abs() < 1e-2);
            assert!(((v_h - v0) / h - 0.5 * (a0 + a_h)).abs() < 0.2);

            for k in 1..20 {
                let t = duration * k as f32 / 20.;
                let (_, v, a) = sample(t);
                let (xm, vm, _) = sample((t - h).max(0.));
                let (xp, vp, _) = sample((t + h).min(duration));
                let span = (t + h).min(duration) - (t - h).max(0.);
                assert!(((xp - xm) / span - v).abs() < 0.05);
                assert!(((vp - vm) / span - a).abs() < 1.0);
            }

            // Approaching t = T: C0, C1, and C2 converge smoothly as O((T-t)^3),
            // O((T-t)^2), and O(T-t) respectively.
            let (x_near, v_near, a_near) = sample(duration - 1e-4);
            let (x_end, v_end, a_end) = sample(duration - 1e-5);
            assert!(
                x_end.abs() < 1e-6 && v_end.abs() < 1e-4 && a_end.abs() < 0.15,
                "t=T-1e-5: x={x_end} v={v_end} a={a_end}"
            );
            assert!(
                x_end.abs() <= x_near.abs() + 1e-9
                    && v_end.abs() <= v_near.abs() + 1e-9
                    && a_end.abs() <= 0.15 * a_near.abs() + 1e-4,
                "non-monotone C2 tail: ({x_near},{v_near},{a_near}) -> ({x_end},{v_end},{a_end})"
            );

            // Exact 0.0 at t >= T.
            let mut done = b0;
            done.advance(duration);
            assert!(!done.is_active());
            assert_eq!(done.value(), 0.);
            assert_eq!(done.velocity(), 0.);
            assert_eq!(done.acceleration(), 0.);
            done.advance(1.0);
            assert_eq!(done.value(), 0.);
        }

        // Non-finite inputs and negative/zero dt are sanitized.
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 0., -0.5] {
            let b = QuinticBlend::new(1., 0., 0., bad);
            assert!(!b.is_active() && b.value() == 0.);
        }
        let mut b = QuinticBlend::new(1., 0., 0., 0.2);
        b.advance(f32::NAN);
        b.advance(f32::INFINITY);
        b.advance(-0.1);
        assert!((b.value() - 1.).abs() < 1e-6);
        b.reset();
        assert!(!b.is_active() && b.value() == 0.);

        // Scalar Inertializer composes mid-blend discontinuities continuously.
        let mut inert = Inertializer::default();
        inert.trigger(1.0, -0.5, 0.2);
        inert.advance(0.05);
        let before = inert.offset();
        let vel_before = inert.velocity();
        inert.trigger(0.5, 0.2, 0.15);
        assert!((inert.offset() - (before + 0.5)).abs() < 1e-5);
        assert!((inert.velocity() - (vel_before + 0.2)).abs() < 1e-4);
        assert!(inert.acceleration().is_finite());
        assert!(inert.is_active());
        inert.advance(0.2);
        assert!(!inert.is_active() && inert.offset() == 0.);
        inert.reset();
        assert!(!inert.is_active());

        // 3D vector inertializer C0/C1/C2 and exact zero convergence.
        let x3 = Vec3::new(0.4, -0.3, 0.9);
        let v3 = Vec3::new(-1.0, 0.5, -2.0);
        let a3 = Vec3::new(2.0, -1.0, 3.0);
        let mut v_inert = Vec3Inertializer::new(x3, v3, a3, 0.2);
        assert!(v_inert.is_active());
        assert!(v_inert.value().distance(x3) < 1e-5);
        assert!(v_inert.velocity().distance(v3) < 1e-4);
        assert!(v_inert.acceleration().distance(a3) < 1e-3);
        v_inert.advance(0.2);
        assert!(!v_inert.is_active());
        assert_eq!(v_inert.value(), Vec3::ZERO);

        // Quaternion inertializer stays unit-length and converges to IDENTITY.
        let delta = Quat::from_axis_angle(Vec3::Y, 1.8);
        let mut q_inert = QuatInertializer::new(delta, Vec3::Y * -3.0, Vec3::Y * 4.0, 0.2);
        assert!(q_inert.is_active());
        assert!(q_inert.value().angle_between(delta) < 1e-4);
        assert!((q_inert.angle_rad() - 1.8).abs() < 1e-4);
        assert!((q_inert.angular_speed_rad_s() - (-3.0)).abs() < 1e-4);
        assert!((q_inert.angular_accel_rad_s2() - 4.0).abs() < 1e-3);
        for _ in 0..12 {
            q_inert.advance(0.02);
            assert!(q_inert.value().is_normalized());
        }
        assert!(!q_inert.is_active());
        assert_eq!(q_inert.value(), Quat::IDENTITY);
    }

    #[test]
    fn bollo_quintic_clamped_a0_has_zero_overshoot_and_zero_allocs() {
        for sign in [1.0_f32, -1.0_f32] {
            for v0 in [-40.0_f32, -12.0, -3.0, 0.0, 2.0] {
                for a0 in [-300.0_f32, -40.0, 0.0, 40.0, 300.0] {
                    let b0 = QuinticBlend::clamped(sign * 1.0, sign * v0, sign * a0, 0.25);
                    let t1 = b0.duration_s();
                    assert!(t1 > 0. && t1 <= 0.25 + 1e-6);
                    for i in 0..=200 {
                        let mut b = b0;
                        b.advance(t1 * i as f32 / 200.);
                        let x = b.value();
                        assert!(
                            x * sign >= -1e-5,
                            "overshoot for sign={sign} v0={v0} a0={a0}: x={x} at i={i}"
                        );
                    }
                    let mut end = b0;
                    end.advance(t1);
                    assert_eq!(end.value(), 0.);
                    assert_eq!(end.velocity(), 0.);
                    assert_eq!(end.acceleration(), 0.);
                }
            }
        }

        // Clamped 3D & quaternion variants also never overshoot zero.
        let mut vc = Vec3Inertializer::clamped(
            Vec3::new(0.5, -0.5, 1.0),
            Vec3::new(-15., 15., -25.),
            Vec3::new(-100., 100., -200.),
            0.2,
        );
        let mut qc = QuatInertializer::clamped(
            Quat::from_axis_angle(Vec3::Y, 2.4),
            Vec3::Y * -30.,
            Vec3::Y * -200.,
            0.2,
        );
        for _ in 0..100 {
            vc.advance(0.002);
            qc.advance(0.002);
            let v = vc.value();
            assert!(v.x >= -1e-5 && v.y <= 1e-5 && v.z >= -1e-5);
            assert!(qc.angle_rad() >= -1e-5 && qc.value().is_normalized());
        }
        assert_eq!(vc.value(), Vec3::ZERO);
        assert_eq!(qc.value(), Quat::IDENTITY);

        let allocs = crate::heap::allocs(|| {
            let mut inert = Inertializer::default();
            for i in 0..10_000 {
                let mut qb = QuinticBlend::clamped(1.0, -8.0, -50.0, 0.15);
                qb.advance(STEP_S);
                std::hint::black_box((qb.value(), qb.velocity(), qb.acceleration()));
                if i % 100 == 0 {
                    inert.trigger(0.3, -1.0, 0.12);
                }
                inert.advance(STEP_S);
                std::hint::black_box(inert.offset());
                let mut v3 = Vec3Inertializer::clamped(Vec3::ONE, -Vec3::ONE, Vec3::ZERO, 0.15);
                v3.advance(STEP_S);
                std::hint::black_box(v3.value());
                let mut q = QuatInertializer::clamped(
                    Quat::from_rotation_y(1.5),
                    Vec3::ZERO,
                    Vec3::ZERO,
                    0.15,
                );
                q.advance(STEP_S);
                std::hint::black_box(q.value());
            }
        });
        assert_eq!(allocs, 0);
    }

    #[test]
    fn pivot_world_yaw_tracks_quarter_and_half_turns_without_replaying_history() {
        let quarter = PI / 2.;
        for sign in [-1., 1.] {
            for turns in [
                [PI, 0.],
                [quarter, 0.],
                [quarter, quarter],
                [quarter, -quarter],
                [PI, -quarter],
            ] {
                let mut pivot = PivotTurn::default();
                // Start near the wrap seam. Measure actor + visual offset.
                let mut actor = sign * 3.;
                let mut visible = actor;
                for delta in turns.into_iter().chain([0.; 8]) {
                    let dy = sign * delta;
                    actor = wrap_pi(actor + dy);
                    pivot.update(RUN_MPS, dy, STEP_S, false);
                    let next = wrap_pi(actor + pivot.yaw_offset_rad());
                    let step = wrap_pi(next - visible);
                    // Peak derivative of a rest-to-rest quintic is 1.875.
                    assert!(
                        step.abs() / STEP_S <= 1.875 * PI / PIVOT_DURATION_S + 1e-4,
                        "turns {turns:?}, step {step}"
                    );
                    if dy == 0. {
                        let before = wrap_pi(actor - visible).abs();
                        assert!(wrap_pi(actor - next).abs() <= before + 1e-5);
                    }
                    visible = next;
                }
                assert!(wrap_pi(visible - actor).abs() < 1e-5);
            }
        }
    }

    #[test]
    fn steering_during_a_pivot_respects_the_world_yaw_speed_limit() {
        for sign in [-1., 1.] {
            let mut pivot = PivotTurn::default();
            let mut actor = 0.;
            let mut visible = 0.;
            for degrees in [180_f32, 0., 0., 0., 10.].into_iter().chain([0.; 8]) {
                let dy = sign * degrees.to_radians();
                actor += dy;
                pivot.update(RUN_MPS, dy, STEP_S, false);
                let next = actor + pivot.yaw_offset_rad();
                let step = wrap_pi(next - visible).abs();
                assert!(
                    step <= 1.875 * PI * STEP_S / PIVOT_DURATION_S + 1e-5,
                    "{step}"
                );
                visible = next;
            }
            assert_eq!(pivot.yaw_offset_rad(), 0.);
        }
    }

    #[test]
    fn diagonal_keyboard_turns_ease_on_both_sides_of_45_degrees() {
        for degrees in [-46_f32, -45., -44., 44., 45., 46.] {
            let dy = degrees.to_radians();
            let mut pivot = PivotTurn::default();
            pivot.update(WALK_MPS, dy, STEP_S, false);
            assert!((dy + pivot.yaw_offset_rad()).abs() < 1e-5);
            for _ in 0..7 {
                let before = pivot.yaw_offset_rad().abs();
                pivot.update(WALK_MPS, 0., STEP_S, false);
                assert!(pivot.yaw_offset_rad().abs() < before);
            }
            assert_eq!(pivot.yaw_offset_rad(), 0.);
        }
    }

    #[test]
    fn a_turning_body_carries_its_feet_and_plants_them_after() {
        let mut pins = FootPinState::default();
        let mut step = |yaw: f32, offset_yaw: f32, z| {
            let heading = Quat::from_rotation_y(offset_yaw);
            pins.face(heading, offset_yaw != 0.);
            let (actor, nominal) = (Quat::from_rotation_y(yaw), heading * Vec3::Z * 0.1);
            let at = Vec3::Z * z;
            let xz = pins.resolve_foot(
                0,
                true,
                false,
                false,
                nominal,
                Vec2::ZERO,
                0.55,
                at,
                actor,
                1.,
                STEP_S,
            );
            let off = (xz - nominal.xz()).extend(0.).xzy();
            (pins.is_locked(0), actor * off)
        };
        step(0., 0., 0.);
        let (locked, held) = step(0., 0., 0.1);
        assert!(locked && (held.z + 0.1).abs() < 1e-6, "{held}");
        // The actor snaps round while the body still faces the old way. The
        // foot must keep its side of the body and close in from there.
        let mut last = held;
        for tick in 0..8 {
            let (locked, off) = step(PI, PI, 0.1);
            assert!(!locked, "pinned mid-turn at tick {tick}");
            assert!(off.x.abs() < 1e-6, "{off}");
            assert!(off.z >= last.z && off.z < 1e-6, "tick {tick}: {off}");
            last = off;
        }
        assert!(last.length() < 1e-6);
        assert!(step(PI, 0., 0.1).0, "a finished turn plants again");
    }

    #[test]
    fn planted_foot_cannot_reacquire_during_the_full_eighty_ms_release() {
        for reach_break in [false, true] {
            let mut pins = FootPinState::default();
            let step = |pins: &mut FootPinState, planted, z, dt| {
                pins.resolve_foot(
                    0,
                    planted,
                    false,
                    false,
                    Vec3::ZERO,
                    Vec2::ZERO,
                    0.55,
                    Vec3::Z * z,
                    Quat::IDENTITY,
                    1.,
                    dt,
                )
                .y
            };
            step(&mut pins, true, 0., STEP_S);
            let mut previous = step(&mut pins, true, 0.1, STEP_S);
            assert!((previous + 0.1).abs() < 1e-6);
            let z = if reach_break { 0.5 } else { 0.1 };
            for tick in 0..8 {
                let offset = step(&mut pins, reach_break || tick > 0, z, 0.01);
                assert!(!pins.is_locked(0));
                assert!(offset >= previous && offset <= 0.);
                if tick < 7 {
                    assert!(pins.is_releasing(0) && offset < 0.);
                }
                previous = offset;
            }
            assert!(!pins.is_releasing(0));
            assert_eq!(previous, 0.);
            step(&mut pins, true, z, 0.01);
            assert!(pins.is_locked(0));
        }
    }

    #[test]
    fn pivot_180_detects_reversal_completes_within_120ms_and_handles_dt_spikes() {
        // Turns < 135 deg while moving do not trigger a 180-deg pivot.
        let mut pivot = PivotTurn::default();
        pivot.update(WALK_MPS, PI / 2., STEP_S, false);
        assert!(!pivot.is_active());
        assert!((PI / 2. + pivot.yaw_offset_rad()).abs() < 1e-5);

        // Rapid 180-deg reversal while moving triggers plant-and-turn.
        pivot.reset();
        pivot.update(RUN_MPS, PI, STEP_S, false);
        assert!(pivot.is_active());
        assert!(pivot.yaw_offset_rad().abs() > 2.5);

        // Must complete within <= 0.12 s (120 ms visual lag).
        let mut elapsed = 0_f32;
        while pivot.is_active() {
            pivot.update(RUN_MPS, 0., 0.005, false);
            elapsed += 0.005;
            assert!(pivot.yaw_offset_rad().is_finite());
            assert!(pivot.crouch_drop_m().is_finite() && pivot.crouch_drop_m() >= 0.);
            assert!(elapsed <= 0.120 + 1e-4, "pivot exceeded 120 ms: {elapsed}");
        }
        assert_eq!(pivot.yaw_offset_rad(), 0.);
        assert_eq!(pivot.crouch_drop_m(), 0.);

        // Multi-tick reversal >= 135 deg within window also triggers.
        pivot.reset();
        pivot.update(WALK_MPS, 1.25, STEP_S, false);
        assert!(!pivot.is_active());
        pivot.update(WALK_MPS, 1.25, STEP_S, false);
        assert!(pivot.is_active());

        // Stopping cancels the plant without snapping to the actor heading.
        let before = pivot.yaw_offset_rad();
        pivot.update(0., 0., STEP_S, false);
        assert!(!pivot.is_active());
        assert!((pivot.yaw_offset_rad() - before).abs() < 0.1);
        for _ in 0..7 {
            pivot.update(0., 0., STEP_S, false);
        }
        assert_eq!(pivot.yaw_offset_rad(), 0.);
        pivot.update(RUN_MPS, -PI, STEP_S, false);
        assert!(pivot.is_active());
        pivot.update(RUN_MPS, 0., STEP_S, true);
        assert!(!pivot.is_active() && pivot.yaw_offset_rad() == 0.);

        // Wired through Gait::advance (zero-tick sim delay, resets on dodge/airborne).
        let mut gait = Gait::default();
        let fwd = Vec3::Z * WALK_MPS;
        for _ in 0..10 {
            gait.advance(fwd, Vec3::ZERO, 0., 0., None);
        }
        assert!(!gait.pivot().is_active());
        gait.advance(-fwd, -2. * fwd, PI, 0., None);
        assert!(gait.pivot().is_active());
        for _ in 0..8 {
            gait.advance(-fwd, Vec3::ZERO, 0., 0., None);
        }
        assert!(!gait.pivot().is_active());

        // Zero-NaN behavior across arbitrary dt spikes and non-finite inputs.
        pivot.reset();
        pivot.update(RUN_MPS, PI, STEP_S, false);
        for dt in [
            0.,
            -0.5,
            1e-9,
            0.03,
            0.5,
            10.,
            1e20,
            f32::NAN,
            f32::INFINITY,
            f32::NEG_INFINITY,
        ] {
            pivot.update(RUN_MPS, 0., dt, false);
            assert!(pivot.yaw_offset_rad().is_finite());
            assert!(pivot.crouch_drop_m().is_finite());
        }
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            pivot.update(bad, PI, STEP_S, false);
            assert!(!pivot.is_active() && pivot.yaw_offset_rad() == 0.);
            pivot.update(RUN_MPS, bad, STEP_S, false);
            assert!(!pivot.is_active() && pivot.yaw_offset_rad() == 0.);
        }
    }

    #[test]
    fn foot_pin_state_locks_releases_and_clamps_across_teleports_with_zero_allocs() {
        let mut pins = FootPinState::default();
        let mut actor_pos = Vec3::new(1., 0., 1.);
        let rot = Quat::IDENTITY;
        let (teleported, _) = pins.step_actor(actor_pos, rot);
        assert!(!teleported);

        // Lock left foot at touchdown.
        let nominal0 = Vec3::new(0.09, 0., 0.15);
        let xz0 = pins.resolve_foot(
            0,
            true,
            false,
            false,
            nominal0,
            Vec2::new(0.09, 0.),
            0.55,
            actor_pos,
            rot,
            1.,
            STEP_S,
        );
        assert!(pins.is_locked(0));
        assert!((xz0 - Vec2::new(0.09, 0.15)).length() < 1e-6);

        // Actor moves forward 0.05 m; pinned foot shifts back 0.05 m in local space
        // so its world-space position stays locked.
        actor_pos.z += 0.05;
        let (teleported, _) = pins.step_actor(actor_pos, rot);
        assert!(!teleported);
        let xz1 = pins.resolve_foot(
            0,
            true,
            false,
            false,
            Vec3::new(0.09, 0., 0.12),
            Vec2::new(0.09, 0.),
            0.55,
            actor_pos,
            rot,
            1.,
            STEP_S,
        );
        assert!((actor_pos.z + xz1.y - 1.15).abs() < 1e-5);

        // Swing phase unpins smoothly via Bollo quintic and converges to nominal.
        let mut last = xz1;
        for _ in 0..8 {
            last = pins.resolve_foot(
                0,
                false,
                false,
                false,
                Vec3::new(0.09, 0., 0.12),
                Vec2::new(0.09, 0.),
                0.55,
                actor_pos,
                rot,
                1.,
                STEP_S,
            );
            assert!(last.is_finite());
        }
        assert!(!pins.is_locked(0) && !pins.is_releasing(0));
        assert!((last - Vec2::new(0.09, 0.12)).length() < 1e-5);

        // Teleport (> 1.0 m jump) immediately clears all locks without stretch.
        let _ = pins.resolve_foot(
            0,
            true,
            false,
            false,
            nominal0,
            Vec2::new(0.09, 0.),
            0.55,
            actor_pos,
            rot,
            1.,
            STEP_S,
        );
        assert!(pins.is_locked(0));
        actor_pos.z += 5.0;
        let (teleported, _) = pins.step_actor(actor_pos, rot);
        assert!(teleported && !pins.is_locked(0));

        // Zero heap allocations in steady-state stepping.
        let allocs = crate::heap::allocs(|| {
            let mut p = Vec3::ZERO;
            for step in 0..5_000 {
                p.z += WALK_MPS * STEP_S;
                let _ = pins.step_actor(p, rot);
                let planted = (step % 40) < 20;
                std::hint::black_box(pins.resolve_foot(
                    0,
                    planted,
                    false,
                    false,
                    Vec3::new(0.09, 0., 0.1),
                    Vec2::new(0.09, 0.),
                    0.55,
                    p,
                    rot,
                    1.,
                    STEP_S,
                ));
            }
        });
        assert_eq!(allocs, 0);
    }

    #[test]
    fn bollo_quintic_clamped_handles_tiny_offset_and_min_duration_saturation() {
        // Exact finding regression: tiny offset x0 = 1e-7 with large incoming
        // velocity v0 = -1.0 must never overshoot zero (previously dipped to -0.003125).
        let tiny = QuinticBlend::clamped(1e-7, -1.0, 0.0, 0.1);
        assert!(tiny.is_active());
        let t1 = tiny.duration_s();
        assert!(
            (MIN_INERTIAL_DURATION_S..=0.1).contains(&t1),
            "unexpected duration {t1}"
        );
        let mut mid = tiny;
        mid.advance(t1 * 0.5);
        assert!(
            mid.value() >= 0.0,
            "tiny-offset midpoint overshot zero: {}",
            mid.value()
        );
        for i in 0..=200 {
            let mut b = tiny;
            b.advance(t1 * i as f32 / 200.);
            let x = b.value();
            assert!(
                x.is_finite() && x >= 0.0,
                "tiny-offset overshoot at {i}: {x}"
            );
        }
        let mut end = tiny;
        end.advance(t1);
        assert_eq!(end.value(), 0.0);

        // Symmetric negative tiny offset + minimum-duration saturation cases.
        for (x0, v0, a0, duration, sign) in [
            (-1e-7_f32, 1.0_f32, 0.0_f32, 0.1_f32, -1.0_f32),
            (1e-9, -1.0, 0.0, 0.1, 1.0),
            (1e-4, -100.0, 0.0, 0.1, 1.0),
            (1e-4, -100.0, -500.0, 0.25, 1.0),
            (-1e-4, 100.0, 500.0, 0.25, -1.0),
            (0.0, -1.0, 0.0, 0.1, -1.0),
            (0.0, 1.0, -100.0, 0.1, 1.0),
        ] {
            let b0 = QuinticBlend::clamped(x0, v0, a0, duration);
            assert!(b0.is_active());
            let d = b0.duration_s();
            assert!((MIN_INERTIAL_DURATION_S..=duration).contains(&d));
            if x0.abs() > 0.
                && v0 * sign < 0.
                && (-4.999 * x0.abs() / (v0 * sign)) < MIN_INERTIAL_DURATION_S
            {
                assert!(
                    (d - MIN_INERTIAL_DURATION_S).abs() < 1e-7,
                    "expected min-duration saturation for ({x0}, {v0}), got {d}"
                );
            }
            for i in 0..=200 {
                let mut b = b0;
                b.advance(d * i as f32 / 200.);
                let x = b.value();
                assert!(
                    x.is_finite() && x * sign >= 0.0,
                    "overshoot for ({x0}, {v0}, {a0}, {duration}) at {i}: x={x}"
                );
            }
            let mut done = b0;
            done.advance(d);
            assert_eq!(done.value(), 0.0);
        }
    }

    #[test]
    fn pivot_180_does_not_false_trigger_on_gradual_turns() {
        for (speed, dy) in [(WALK_MPS, 0.06_f32), (RUN_MPS, 0.06), (RUN_MPS, -0.06)] {
            let mut pivot = PivotTurn::default();
            for tick in 0..60 {
                pivot.update(speed, dy, STEP_S, false);
                assert!(
                    !pivot.is_active() && pivot.yaw_offset_rad() == 0.,
                    "false pivot on gradual turn speed={speed} dy={dy} at tick {tick}: yaw={}",
                    pivot.yaw_offset_rad()
                );
            }
        }

        // Two 1.25 rad turns spaced beyond the 100 ms window must NOT combine.
        let mut pivot = PivotTurn::default();
        pivot.update(RUN_MPS, 1.25, STEP_S, false);
        assert!(!pivot.is_active());
        for _ in 0..7 {
            pivot.update(RUN_MPS, 0., STEP_S, false);
        }
        pivot.update(RUN_MPS, 1.25, STEP_S, false);
        assert!(
            !pivot.is_active(),
            "expired yaw sample leaked across 100 ms window"
        );
    }

    #[test]
    fn teleport_resets_pivot_turn_and_yaw_window_permanently() {
        let mut app = App::new();
        app.insert_resource(Valley {
            id: crate::REGION,
            ground: crate::HeightMap::new(16, 16, 1.),
            houses: vec![],
        })
        .init_resource::<ClipPose>()
        .add_systems(Update, (restore_clip, pose).chain());
        let world = app.world_mut();
        let actor = world.spawn(Transform::from_xyz(2., 0., 2.)).id();
        let [root, ..] = test_rig(world, actor);

        // Warm up steady running and trigger an active 180-deg pivot.
        let fwd = Vec3::Z * RUN_MPS;
        {
            let mut resp = app.world_mut().get_mut::<Response>(root).unwrap();
            for _ in 0..10 {
                resp.gait.advance(fwd, Vec3::ZERO, 0., 0., None);
            }
            resp.gait.advance(-fwd, -2. * fwd, PI, 0., None);
            assert!(resp.gait.pivot().is_active());
        }
        app.update();
        assert!(
            app.world()
                .get::<Response>(root)
                .unwrap()
                .gait
                .pivot()
                .is_active(),
            "pivot should remain active before teleport"
        );

        // Teleport > PIN_TELEPORT_M: must permanently clear PivotTurn, not just suppress 1 frame.
        app.world_mut()
            .get_mut::<Transform>(actor)
            .unwrap()
            .translation
            .z += 5.0;
        app.update();
        {
            let p = app.world().get::<Response>(root).unwrap().gait.pivot();
            assert!(!p.is_active() && p.yaw_offset_rad() == 0.);
        }

        // Next non-teleport frame must NOT resume the cancelled pivot.
        app.world_mut()
            .get_mut::<Transform>(actor)
            .unwrap()
            .translation
            .z += RUN_MPS * STEP_S;
        app.world_mut()
            .get_mut::<Response>(root)
            .unwrap()
            .gait
            .advance(-fwd, Vec3::ZERO, 0., 0., None);
        app.update();
        {
            let p = app.world().get::<Response>(root).unwrap().gait.pivot();
            assert!(
                !p.is_active() && p.yaw_offset_rad() == 0.,
                "pivot resumed after teleport: yaw={}",
                p.yaw_offset_rad()
            );
        }

        // Teleport must also clear accumulated sub-threshold yaw history.
        app.world_mut()
            .get_mut::<Response>(root)
            .unwrap()
            .gait
            .advance(-fwd, Vec3::ZERO, 1.25, 0., None);
        app.world_mut()
            .get_mut::<Transform>(actor)
            .unwrap()
            .translation
            .z += 5.0;
        app.update();
        app.world_mut()
            .get_mut::<Response>(root)
            .unwrap()
            .gait
            .advance(-fwd, Vec3::ZERO, 1.25, 0., None);
        assert!(
            !app.world()
                .get::<Response>(root)
                .unwrap()
                .gait
                .pivot()
                .is_active(),
            "pre-teleport accumulated yaw leaked across teleport"
        );
    }
}
