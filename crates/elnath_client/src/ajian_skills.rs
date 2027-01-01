//! Stair, reversal and crouch shaping from the analytical skills of
//! `ajian-motion` (MIT, see NOTICE), ported there from Ajian Motion 6.5.0.
//!
//! The samplers return whole poses for their own rig. Elnath takes only what its
//! solver does not already decide: trunk lean and roll, pelvis drop and the height
//! of a swinging foot. Support, reach and the ground under each sole stay with
//! `pose`, so a planted foot never sees any of this. Nothing here allocates, reads
//! the simulation or writes to it.
//!
//! `+X` is the character's own left and side 0. The samplers call `+X` the right,
//! so their right foot is side 0 here. A negative roll leans into a left turn.

use super::{STEP_S, lerp, settle, smooth};
use ajian_motion::skills::{
    recovery::{sample_crouch_move, sample_reversal},
    stairs::{StairParams, sample_stair_phase},
};
use std::f32::consts::{PI, TAU};

// Climb and travel share this rate, so their ratio is the true grade from the
// first step on a slope. One 45 mm curb at a walk stays below the first grade.
const CLIMB_RATE: f32 = 5.;
const MIN_TRAVEL_MPS: f32 = 0.3;
// Grades where the stair shaping starts and is complete.
const STAIR_GRADES: [f32; 2] = [0.06, 0.20];
// The sampler's own limits.
const TREAD_M: [f32; 2] = [0.249, 0.463];
const RISE_M: f32 = 0.232;
// `footing` already lifts a swing foot over the riser ahead. This adds margin.
const STAIR_LIFT_SHARE: f32 = 0.2;
const STAIR_LEAN_SHARE: f32 = 0.6;

/// How long the body takes to recover from a reversal. The plant is shorter.
const RECOVERY_S: f32 = 0.5;
// The sampled take is a stumble. A chosen turn shows less of it.
const RECOVERY_SHARE: f32 = 0.45;
const BRACE_RATE: f32 = 30.;
// The sampler wraps a half turn to the other side.
const MAX_TURN_RAD: f32 = PI - 0.01;

// A landing bends the legs 135 mm. The sampler's full crouch drops its pelvis
// from 0.910 to 0.583 m.
const LANDING_LEVEL: f32 = 0.135 / (0.910 - 0.583);

#[derive(Clone, Copy, Debug)]
struct Reversal {
    speed_mps: f32,
    yaw_rad: f32,
    elapsed_s: f32,
}

/// Pelvis drop in metres, trunk pitch and trunk roll in radians.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Brace {
    pub drop_m: f32,
    pub pitch: f32,
    pub roll: f32,
}

/// What a grade adds to the level stride.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Stairs {
    pub pitch: f32,
    /// Extra height of each foot at the top of its swing, in metres.
    pub lift_m: [f32; 2],
}

/// The part of the skills that carries over from tick to tick.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Skills {
    climb_mps: f32,
    climb_rate: f32,
    travel_mps: f32,
    travel_rate: f32,
    reversal: Option<Reversal>,
    // Drop, pitch and roll, eased so that a second reversal cannot pop.
    brace: [f32; 3],
    brace_rate: [f32; 3],
}

impl Skills {
    /// One fixed tick. `climb_mps` is the rise of a grounded actor, and zero in
    /// the air and at touchdown.
    pub fn advance(&mut self, speed_mps: f32, climb_mps: f32, cancel: bool) {
        let climb_mps = if climb_mps.is_finite() { climb_mps } else { 0. };
        settle(
            &mut self.climb_mps,
            &mut self.climb_rate,
            climb_mps,
            CLIMB_RATE,
        );
        settle(
            &mut self.travel_mps,
            &mut self.travel_rate,
            speed_mps,
            CLIMB_RATE,
        );
        if cancel {
            self.reversal = None;
        }
        let mut goal = [0.; 3];
        if let Some(turn) = &mut self.reversal {
            turn.elapsed_s += STEP_S;
            let u = turn.elapsed_s / RECOVERY_S;
            let sample = sample_reversal(turn.speed_mps, turn.yaw_rad, u);
            goal = [
                -sample.pelvis_offset.y,
                sample.trunk_pitch_rad,
                sample.trunk_roll_rad,
            ]
            .map(|x| x * RECOVERY_SHARE);
            if u >= 1. {
                self.reversal = None;
            }
        }
        for ((x, rate), goal) in self.brace.iter_mut().zip(&mut self.brace_rate).zip(goal) {
            settle(x, rate, goal, BRACE_RATE);
            // Let go entirely, so that a steady stride is exactly itself again.
            if self.reversal.is_none() && x.abs() < 1e-6 && rate.abs() < 1e-4 {
                (*x, *rate) = (0., 0.);
            }
        }
    }

    pub fn reverse(&mut self, speed_mps: f32, yaw_rad: f32) {
        self.reversal = Some(Reversal {
            speed_mps,
            yaw_rad: yaw_rad.clamp(-MAX_TURN_RAD, MAX_TURN_RAD),
            elapsed_s: 0.,
        });
    }

    pub fn reset(&mut self) {
        *self = Self::default();
    }

    pub fn brace(&self) -> Brace {
        let [drop_m, pitch, roll] = self.brace;
        Brace {
            drop_m,
            pitch,
            roll,
        }
    }

    /// Rise of the ground per metre travelled.
    pub fn grade(&self) -> f32 {
        self.climb_mps / self.travel_mps.max(MIN_TRAVEL_MPS)
    }

    /// The stair shaping at a stride `phase` in radians. `weight` fades it with
    /// the stride.
    pub fn stairs(&self, phase: f32, speed_mps: f32, run: f32, step_m: f32, weight: f32) -> Stairs {
        let grade = self.grade();
        let [from, to] = STAIR_GRADES;
        let weight = weight * smooth((grade.abs() - from) / (to - from));
        if weight <= 0. {
            return Stairs::default();
        }
        let tread_m = step_m.clamp(TREAD_M[0], TREAD_M[1]);
        // The left foot of the sampler is side 1, mid-stance at three quarters.
        let p = phase / TAU - 0.75;
        let [flight, level] = [grade * tread_m, 0.].map(|rise_m| {
            let params = StairParams {
                tread_m,
                rise_m: rise_m.clamp(-RISE_M, RISE_M),
                speed_mps,
                run_blend: run,
                ..StairParams::default()
            };
            sample_stair_phase(&params, p)
        });
        // The gait has its own level lean and lift. Add what the steps add.
        Stairs {
            pitch: STAIR_LEAN_SHARE * weight * (flight.trunk_pitch_rad - level.trunk_pitch_rad),
            lift_m: [
                flight.right_foot_lift_m - level.right_foot_lift_m,
                flight.left_foot_lift_m - level.left_foot_lift_m,
            ]
            .map(|lift| STAIR_LIFT_SHARE * weight * lift.max(0.)),
        }
    }
}

/// Pelvis drop in metres and trunk pitch in radians of a landing `crouch`, which
/// runs from 0 to 1. `walking` is the weight of the stride whose `phase`, in
/// radians, it follows: a stand may move its phase at once.
pub(super) fn landing(crouch: f32, phase: f32, walking: f32) -> (f32, f32) {
    if crouch <= 0. {
        return (0., 0.);
    }
    let at = |p: f32| {
        let sample = sample_crouch_move(LANDING_LEVEL * crouch, p);
        (-sample.pelvis_offset.y, sample.trunk_pitch_rad)
    };
    let (still, moving) = (at(0.), at(phase / TAU - 0.25));
    (
        lerp(still.0, moving.0, walking),
        lerp(still.1, moving.1, walking),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::locomotion::{Gait, RUN_MPS, WALK_MPS};
    use bevy::prelude::default;

    fn unit(pose: &ajian_motion::types::Pose) -> bool {
        pose.root_pos.is_finite()
            && pose
                .rotations
                .iter()
                .all(|q| q.is_finite() && (q.length() - 1.).abs() < 1e-4)
    }

    fn climbing(speed: f32, grade: f32) -> Skills {
        let mut skills = Skills::default();
        for _ in 0..240 {
            skills.advance(speed, speed * grade, false);
        }
        skills
    }

    #[test]
    fn sampled_skills_are_finite_unit_poses_for_any_input() {
        for speed in [0., WALK_MPS, RUN_MPS, f32::NAN, f32::INFINITY] {
            for i in 0..64 {
                let p = i as f32 / 64.;
                for rise_m in [-0.3, -0.1, 0., 0.1, 0.3, f32::NAN] {
                    let params = StairParams {
                        rise_m,
                        speed_mps: speed,
                        ..StairParams::default()
                    };
                    assert!(unit(&sample_stair_phase(&params, p).pose));
                }
                for yaw in [-MAX_TURN_RAD, 0., MAX_TURN_RAD, f32::NAN] {
                    assert!(unit(&sample_reversal(speed, yaw, p).pose));
                }
                for crouch in [0., LANDING_LEVEL, 1., f32::NAN] {
                    assert!(unit(&sample_crouch_move(crouch, p).pose));
                }
            }
        }
    }

    #[test]
    fn stairs_lift_the_swinging_foot_and_vanish_on_the_level() {
        for speed in [WALK_MPS, RUN_MPS] {
            let gait = Gait { speed, ..default() };
            let run = gait.weights().1;
            let step = gait.stride_m() * 0.5;
            for (grade, leans) in [(0.25, 1.), (-0.25, -1.)] {
                let skills = climbing(speed, grade);
                assert!((skills.grade() - grade).abs() < 1e-4);
                let mut most = [0_f32; 2];
                for i in 0..128 {
                    let phase = TAU * i as f32 / 128.;
                    let stairs = skills.stairs(phase, speed, run, step, 1.);
                    assert!(stairs.pitch * leans > 0. && stairs.pitch.abs() < 0.12);
                    for (side, lift) in stairs.lift_m.into_iter().enumerate() {
                        let swing = gait.foot_path(side, phase, 1.).1;
                        assert!((0. ..0.04).contains(&lift));
                        if swing > 0.9 {
                            assert!(lift > 0.005, "{speed} side {side} phase {phase}: {lift}");
                        }
                        most[side] = most[side].max(lift * swing);
                    }
                }
                assert!((most[0] - most[1]).abs() < 1e-3, "{most:?}");
            }
            // A level stride, a stand and one curb.
            let level = climbing(speed, 0.);
            assert_eq!(level.stairs(1., speed, run, step, 1.), Stairs::default());
            assert_eq!(
                climbing(speed, 0.25).stairs(1., speed, run, step, 0.),
                Stairs::default()
            );
            let mut curb = level;
            curb.advance(speed, 0.045 / STEP_S, false);
            for _ in 0..120 {
                assert_eq!(curb.stairs(1., speed, run, step, 1.), Stairs::default());
                curb.advance(speed, 0., false);
            }
        }
    }

    #[test]
    fn a_bad_climb_reads_as_level_ground() {
        let mut skills = Skills::default();
        for climb in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            skills.advance(WALK_MPS, climb, false);
        }
        assert_eq!(skills.grade(), 0.);
    }

    #[test]
    fn a_reversal_braces_into_the_turn_and_lets_go() {
        for speed in [WALK_MPS, RUN_MPS] {
            let mut mirrored = [Brace::default(); 2];
            for (sign, most) in [1., -1.].into_iter().zip(&mut mirrored) {
                let mut skills = Skills::default();
                skills.reverse(speed, sign * PI);
                let mut ticks = 0;
                while skills.reversal.is_some() || skills.brace() != Brace::default() {
                    skills.advance(speed, 0., false);
                    let brace = skills.brace();
                    assert!(brace.roll * sign <= 1e-4, "{speed} {brace:?}");
                    most.drop_m = most.drop_m.max(brace.drop_m);
                    most.pitch = most.pitch.max(brace.pitch);
                    most.roll = most.roll.max(brace.roll.abs());
                    ticks += 1;
                    assert!(ticks < 120);
                }
                assert!((0.01..0.07).contains(&most.drop_m), "{most:?}");
                assert!((0.1..0.35).contains(&most.pitch), "{most:?}");
                assert!((0.03..0.16).contains(&most.roll), "{most:?}");
            }
            let [a, b] = mirrored;
            assert!((a.roll - b.roll).abs() < 1e-4 && (a.pitch - b.pitch).abs() < 1e-4);
        }
    }

    #[test]
    fn a_landing_crouch_keeps_its_depth_and_ignores_the_phase_of_a_stand() {
        assert_eq!(landing(0., 1., 1.), (0., 0.));
        let still = landing(1., 0., 0.);
        for i in 0..64 {
            let phase = TAU * i as f32 / 64.;
            assert_eq!(landing(1., phase, 0.), still);
            let (drop, pitch) = landing(1., phase, 1.);
            assert!((drop - 0.135).abs() < 0.005, "{drop}");
            assert!((0.18..0.26).contains(&pitch), "{pitch}");
        }
    }
}
