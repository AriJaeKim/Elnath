//! Pop and loop-seam checks over local joint rotations. No renderer or clock.
use bevy::math::{Quat, Vec3};
use bevy_vrm1::prelude::{RestGlobalTransform, RestTransform, RestWorldTransform};
use serde::Serialize;

pub(crate) type Joint = (&'static str, Quat);

/// Angular velocity change allowed between consecutive frames, in rad/s.
/// A one-frame pop of angle `a` changes velocity by up to `2a / dt`.
#[derive(Clone, Copy, Debug, Serialize)]
pub(crate) struct Limit {
    pub(crate) body: f32,
    /// Legs swing faster than the body, so they need their own limit.
    pub(crate) legs: f32,
}

fn leg(joint: &str) -> bool {
    ["thigh", "shin", "foot"].iter().any(|s| joint.ends_with(s))
}

/// The largest velocity change in each group, null when unmeasured.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize)]
pub(crate) struct Jumps {
    pub(crate) body: Option<Peak>,
    pub(crate) legs: Option<Peak>,
}

pub(crate) const IDLE: Limit = Limit { body: 1., legs: 1. };
/// The test rigs measure 0.3 and 5.3 rad/s in a walk, 1.9 and 12.8 in a run.
pub(crate) const WALK: Limit = Limit { body: 1., legs: 8. };
pub(crate) const RUN: Limit = Limit {
    body: 3.,
    legs: 16.,
};
/// Starts, stops and reversals are quicker than any steady cycle. On the CPU
/// the scripted session changes the body by 10.3 rad/s in one frame and a leg
/// by 15.6. The CPU rig reaches 16.8 in the legs when it starts to run on a 25%
/// grade. The hips are measured against [`HEADING`].
pub(crate) const SESSION: Limit = Limit {
    body: 12.,
    legs: 20.,
};

/// The visible heading: the actor's yaw and what the pivot has yet to turn.
/// Half a turn on the 115 ms quintic changes speed by up to 22.9 rad/s in a
/// frame, and no profile inside the 120 ms budget stays under 14. An actor
/// turn that the body does not ease changes it by 188.
pub(crate) const HEADING: Limit = Limit {
    body: 23.,
    legs: 0.,
};

/// The bind rotation of a bone's parent in the model frame, from the same rest
/// transforms that the rig binds to.
pub(crate) fn rest_parent(
    root: &RestWorldTransform,
    local: &RestTransform,
    global: &RestGlobalTransform,
) -> Quat {
    global.0.reparented_to(&root.0).rotation * local.0.rotation.inverse()
}

fn valid(q: Quat) -> bool {
    q.is_finite() && q.is_normalized()
}

/// Splits the visible heading off the hips of a local pose and returns it.
/// The actor snaps round in one tick and the hips undo that in the same tick,
/// so alone the local hips show a pop that nobody sees. `offset` is in the
/// model frame and `parent` is the rotation of the hips' parent in it.
///
/// Normalizing would hide a malformed rotation from [`check`], so one is an
/// error here and leaves the pose as it was.
pub(crate) fn split_heading(
    actor: Quat,
    offset: Quat,
    parent: Quat,
    pose: &mut [Joint],
) -> Result<Joint, String> {
    let (_, hips) = pose
        .iter_mut()
        .find(|(name, _)| *name == "hips")
        .ok_or("missing hips")?;
    for (name, q) in [
        ("actor", actor),
        ("heading offset", offset),
        ("hip parent", parent),
        ("hips", *hips),
    ] {
        if !valid(q) {
            return Err(format!("invalid {name} rotation"));
        }
    }
    let local = parent.inverse() * offset * parent;
    *hips = (local.inverse() * *hips).normalize();
    Ok(("heading", (actor * offset).normalize()))
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub(crate) struct Peak {
    joint: &'static str,
    /// Speed peaks between this frame and the next. Jumps peak at this frame.
    frame: usize,
    pub(crate) radps: f32,
}

#[derive(Debug, Serialize)]
pub(crate) struct Continuity {
    frames: usize,
    joints: usize,
    looped: bool,
    max_jump_radps: Limit,
    // Null when an invalid frame leaves nothing trustworthy to measure.
    peak_speed: Option<Peak>,
    pub(crate) peak_jump: Jumps,
    seam_step_deg: Option<f32>,
    pub(crate) errors: Vec<String>,
    pub(crate) passed: bool,
}

/// A step with `|w|` this small is a half turn to within rounding.
const HALF_TURN_W: f32 = 1e-6;

/// The shortest rotation from `a` to `b` as a scaled axis, and whether it is a
/// half turn. Both ways round a half turn are equally short, so the sign of the
/// axis then says nothing.
fn turn(a: Quat, b: Quat) -> (Vec3, bool) {
    let delta = b * a.inverse();
    // Shortest arc: q and -q are the same pose.
    let delta = if delta.w < 0. { -delta } else { delta };
    (delta.to_scaled_axis(), delta.w.abs() <= HALF_TURN_W)
}

/// How much the step changes. A half turn is read the way round that changes
/// the least, whichever way its quaternions happen to be signed.
fn change((a, a_half): (Vec3, bool), (b, b_half): (Vec3, bool)) -> f32 {
    let same = (b - a).length();
    if a_half || b_half {
        same.min((b + a).length())
    } else {
        same
    }
}

/// `looped` frames cover one period without repeating the first frame, so the
/// last-to-first transition is measured like every other one.
pub(crate) fn check(frames: &[Vec<Joint>], dt_s: f32, looped: bool, limit: Limit) -> Continuity {
    let joints = frames.first().map_or(0, Vec::len);
    let mut out = Continuity {
        frames: frames.len(),
        joints,
        looped,
        max_jump_radps: limit,
        peak_speed: None,
        peak_jump: Jumps::default(),
        seam_step_deg: None,
        errors: Vec::new(),
        passed: false,
    };
    if joints == 0 || frames.len() < 3 || !dt_s.is_finite() || dt_s <= 0. {
        out.errors.push("too few frames or joints".into());
        return out;
    }
    for (i, frame) in frames.iter().enumerate() {
        if frame.len() != joints || frame.iter().zip(&frames[0]).any(|(a, b)| a.0 != b.0) {
            out.errors.push(format!("joint set changed at frame {i}"));
        } else if let Some((name, _)) = frame.iter().find(|(_, q)| !valid(*q)) {
            out.errors
                .push(format!("invalid {name} rotation at frame {i}"));
        }
        if !out.errors.is_empty() {
            return out;
        }
    }
    let n = frames.len();
    let steps = if looped { n } else { n - 1 };
    let raise = |peak: &mut Option<Peak>, next: Peak| {
        if peak.is_none_or(|p| next.radps > p.radps) {
            *peak = Some(next);
        }
    };
    for (j, &(name, _)) in frames[0].iter().enumerate() {
        let step = |i: usize| turn(frames[i % n][j].1, frames[(i + 1) % n][j].1);
        for i in 0..steps {
            let here = step(i);
            let peak = |frame, radps| Peak {
                joint: name,
                frame,
                radps,
            };
            raise(&mut out.peak_speed, peak(i, here.0.length() / dt_s));
            if looped || i + 1 < steps {
                let jump = change(here, step(i + 1)) / dt_s;
                let group = if leg(name) {
                    &mut out.peak_jump.legs
                } else {
                    &mut out.peak_jump.body
                };
                raise(group, peak((i + 1) % n, jump));
            }
        }
        if looped {
            let seam = step(n - 1).0.length().to_degrees();
            out.seam_step_deg = Some(out.seam_step_deg.map_or(seam, |s| s.max(seam)));
        }
    }
    for (peak, max) in [
        (out.peak_jump.body, limit.body),
        (out.peak_jump.legs, limit.legs),
    ] {
        if let Some(peak) = peak.filter(|p| p.radps > max) {
            out.errors.push(format!(
                "{} pops at frame {} by {:.1} rad/s (max {max})",
                peak.joint, peak.frame, peak.radps
            ));
        }
    }
    out.passed = out.errors.is_empty();
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::PI;

    const DT: f32 = 1. / 60.;

    /// One joint turned about +Y by each angle, in degrees. `flip` negates the
    /// quaternions of the frames it picks, which leaves every pose as it was.
    fn yaws(angles: &[f32], flip: impl Fn(usize) -> bool) -> Vec<Vec<Joint>> {
        angles
            .iter()
            .enumerate()
            .map(|(i, degrees)| {
                let q = Quat::from_rotation_y(degrees.to_radians());
                vec![("hips", if flip(i) { -q } else { q })]
            })
            .collect()
    }

    fn scored(angles: &[f32], signs: u32) -> (f32, f32) {
        let frames = yaws(angles, |i| signs & (1 << i) != 0);
        let out = check(&frames, DT, false, IDLE);
        let speed = out.peak_speed.unwrap().radps;
        let jump = out.peak_jump.body.unwrap().radps;
        assert!(speed.is_finite() && jump.is_finite());
        (speed, jump)
    }

    #[test]
    fn antipodal_quaternions_are_one_pose() {
        let (speed, jump) = scored(&[37.; 4], 0b0101);
        assert!(speed < 1e-3 && jump < 1e-3, "{speed} {jump}");
    }

    #[test]
    fn a_half_turn_scores_the_same_for_every_quaternion_sign() {
        for angles in [
            [0., 180., 360., 540.],
            [0., 0., 180., 180.],
            [0., 180., 0., 180.],
            [10., 190., 369., 549.],
            [0., -180., -181., -182.],
        ] {
            let first = scored(&angles, 0);
            for signs in 1..16 {
                let next = scored(&angles, signs);
                assert!((next.0 - first.0).abs() < 1e-2, "{angles:?} {signs}");
                assert!((next.1 - first.1).abs() < 1e-2, "{angles:?} {signs}");
            }
        }
        // Steady half turns have no jump. A stop after one is a full pop.
        assert!(scored(&[0., 180., 360., 540.], 0b0110).1 < 1e-2);
        let (speed, jump) = scored(&[0., 180., 180., 180.], 0);
        assert!((speed - PI / DT).abs() < 1e-2 && (jump - PI / DT).abs() < 1e-2);
    }

    #[test]
    fn steps_near_a_half_turn_keep_their_direction() {
        // Steady turning just short of a half turn has no jump.
        assert!(scored(&[0., 179.9, 359.8, 539.7], 0b1010).1 < 0.1);
        // Reversing there is nearly a whole turn of change, mirrored or not.
        let want = (2. * 179.9_f32).to_radians() / DT;
        for side in [1., -1.] {
            for signs in [0, 0b0010] {
                let jump = scored(&[179.9 * side, 0., 179.9 * side], signs).1;
                assert!((jump - want).abs() < 0.1, "{jump}");
            }
        }
    }
}
