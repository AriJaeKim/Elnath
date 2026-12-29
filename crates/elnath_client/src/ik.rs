//! Closed-form two-bone IK for a hip, knee and ankle or a shoulder, elbow and
//! wrist. Presentation only: pure functions that read no clock, journal or
//! simulation state and never allocate.
//!
//! Written from the law of cosines. The features follow the two-bone job of
//! ozz-animation (MIT), but no code was taken from it.
//!
//! Every vector shares one space, best the avatar's model space: `f32` loses
//! the promised accuracy kilometres from its origin.

use bevy::math::{Mat3, Quat, Vec2, Vec3};
use std::f32::consts::{FRAC_PI_2, PI};

/// Shorter bones have no usable direction.
const MIN_BONE_M: f32 = 1e-3;
/// The tip never comes closer to the root than this share of the limb.
const MIN_REACH: f32 = 1e-3;
/// Sine below which two directions count as parallel.
const PARALLEL_SIN: f32 = 1e-3;
/// Sine of the thigh-to-leg angle at which the animated bend fully steers
/// the knee again (about 0.57 degrees).
const FULL_KNEE_POLE_SIN: f32 = 0.01;

/// Hinge limits of a knee in radians of flexion: just off straight, then calf
/// against thigh.
pub(crate) const KNEE_FLEX_RAD: [f32; 2] = [0.02, 2.6];
/// Share of the leg's reach at which a planted foot starts to lag its target.
const FOOT_SOFTEN: f32 = 0.97;
/// Steeper ground is treated as this steep.
const MAX_SLOPE_RAD: f32 = 0.87;
/// Furthest the pelvis sinks for a low foot.
pub(crate) const MAX_PELVIS_DROP_M: f32 = 0.35;
/// Largest turn of a hip or knee away from its animated pose. A step up of more
/// than about a quarter of a metre needs more, and then the ankle falls short.
pub(crate) const MAX_JOINT_TURN_RAD: f32 = FRAC_PI_2;
/// How strongly the body's forward steers a knee against its animated bend. A
/// knee bent further off the leg's axis than this mostly keeps its own plane.
const KNEE_FORWARD_M: f32 = 0.01;

/// One limb and what it should reach.
#[derive(Clone, Copy, Debug)]
pub(crate) struct TwoBone {
    pub root: Vec3,
    pub mid: Vec3,
    pub tip: Vec3,
    pub target: Vec3,
    /// Direction the middle joint points to, any length.
    pub pole: Vec3,
    /// Share of the full reach, 0 to 1, that is followed exactly. Beyond it the
    /// tip falls behind the target, so the hinge never snaps straight. 1 turns
    /// the damping off.
    pub soften: f32,
    /// Hinge limits as flexion: 0 is a straight limb and π folds it shut.
    pub min_angle_rad: f32,
    pub max_angle_rad: f32,
    /// 0 keeps the input pose and 1 is the full solution.
    pub weight: f32,
}

/// Turns in the space of the input. The root bone becomes
/// `root_delta * rotation`, and the middle one `mid_delta * root_delta * rotation`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct TwoBonePose {
    pub root_delta: Quat,
    pub mid_delta: Quat,
    /// Where the two turns put the joints.
    pub mid: Vec3,
    pub tip: Vec3,
}

/// Solves one limb. `None` for a non-finite input, a bone without length or
/// limits that are not `0 <= min <= max <= π`. The caller keeps its pose.
pub(crate) fn solve_two_bone_ik(limb: &TwoBone) -> Option<TwoBonePose> {
    solve_with_root_turn(limb, RootTurn::MatchHinge)
}

enum RootTurn {
    MatchHinge,
    ShortestArc,
}

fn solve_with_root_turn(limb: &TwoBone, turn: RootTurn) -> Option<TwoBonePose> {
    let limits = 0. <= limb.min_angle_rad
        && limb.min_angle_rad <= limb.max_angle_rad
        && limb.max_angle_rad <= PI;
    if !(limits && limb.pole.is_finite() && limb.soften.is_finite() && limb.weight.is_finite()) {
        return None;
    }
    let [upper, lower] = [limb.mid - limb.root, limb.tip - limb.mid];
    let [a, b] = [upper.length(), lower.length()];
    let to = limb.target - limb.root;
    let wanted = to.length();
    // Finite points can still be too far apart to measure. The sum also catches
    // every NaN.
    if !(a > MIN_BONE_M && b > MIN_BONE_M && (a + b + wanted).is_finite()) {
        return None;
    }
    let weight = limb.weight.clamp(0., 1.);
    if weight == 0. {
        return Some(TwoBonePose {
            root_delta: Quat::IDENTITY,
            mid_delta: Quat::IDENTITY,
            mid: limb.mid,
            tip: limb.tip,
        });
    }
    let [u, l] = [upper / a, lower / b];

    let far = span(a, b, limb.min_angle_rad).max(MIN_REACH * (a + b));
    let near = span(a, b, limb.max_angle_rad).clamp(MIN_REACH * (a + b), far);
    let d = softened(wanted, far, limb.soften.clamp(0., 1.)).max(near);

    // A target on the root has no direction. Keep the limb's own.
    let aim = to
        .try_normalize()
        .or_else(|| (limb.tip - limb.root).try_normalize())
        .unwrap_or(u);
    let side = across(limb.pole, aim)
        .or_else(|| across(upper, aim))
        .unwrap_or_else(|| aim.any_orthonormal_vector());
    let normal = aim.cross(side);

    // The middle joint in the plane of `aim` and `side`.
    let along = ((a * a - b * b + d * d) / (2. * d)).clamp(-a, a);
    let off = ((a - along) * (a + along)).max(0.).sqrt();
    let new_upper = aim * along + side * off;
    let new_u = new_upper.try_normalize()?;
    let new_l = (aim * d - new_upper).try_normalize()?;

    // Upper bone and hinge axis both land on the new ones, so the thigh turns
    // with the knee. `side` is off the axis on the outside of the bend, so the
    // bend turns the other way round: from upper to lower about `-normal`.
    let hinge = -normal;
    let bend = u.cross(l);
    let full_root = if matches!(turn, RootTurn::MatchHinge) && bend.length() > PARALLEL_SIN {
        let old = bend.normalize();
        let frame = |x: Vec3, z: Vec3| Mat3::from_cols(x, z.cross(x), z);
        Quat::from_mat3(&(frame(new_u, hinge) * frame(u, old).transpose())).normalize()
    } else {
        // A straight limb has no hinge axis to match. Swing clearance also
        // uses this shortest turn to avoid twisting around the thigh.
        arc(u, new_u, hinge)
    };
    let full_mid = arc((full_root * l).normalize(), new_l, hinge);

    let blend = |full: Quat| {
        if weight < 1. {
            Quat::IDENTITY.slerp(full, weight)
        } else {
            full
        }
    };
    posed(limb, blend(full_root), blend(full_mid))
}

/// The limb after both turns. `None` if anything overflowed on the way.
fn posed(limb: &TwoBone, root_delta: Quat, mid_delta: Quat) -> Option<TwoBonePose> {
    let mid = limb.root + root_delta * (limb.mid - limb.root);
    let tip = mid + mid_delta * (root_delta * (limb.tip - limb.mid));
    let finite = root_delta.is_finite() && mid_delta.is_finite() && tip.is_finite();
    finite.then_some(TwoBonePose {
        root_delta,
        mid_delta,
        mid,
        tip,
    })
}

/// Root to tip for bones `a` and `b` at a flexion.
fn span(a: f32, b: f32, flex_rad: f32) -> f32 {
    (a * a + b * b + 2. * a * b * flex_rad.cos()).max(0.).sqrt()
}

/// Follows `wanted` exactly up to `soften * far`, then approaches `far` without
/// ever reaching it. The slope is continuous and never negative.
fn softened(wanted: f32, far: f32, soften: f32) -> f32 {
    let start = soften * far;
    let room = far - start;
    if wanted <= start {
        wanted
    } else if room <= f32::EPSILON * far {
        wanted.min(far)
    } else {
        start + room * (1. - (-(wanted - start) / room).exp())
    }
}

/// Unit direction of `v` once its part along the unit `axis` is gone. `None`
/// when nothing reliable is left.
fn across(v: Vec3, axis: Vec3) -> Option<Vec3> {
    across_with_sin(v, axis).map(|(side, _)| side)
}

fn across_with_sin(v: Vec3, axis: Vec3) -> Option<(Vec3, f32)> {
    let v = v.try_normalize()?;
    let off = v - axis * v.dot(axis);
    let sin = off.length();
    if sin < PARALLEL_SIN {
        return None;
    }
    // Once more, or a short remainder keeps some rounding along the axis.
    let off = off.normalize();
    let side = (off - axis * off.dot(axis)).try_normalize()?;
    Some((side, sin))
}

/// Shortest turn between unit vectors. `Quat::from_rotation_arc` treats turns
/// under 0.7 mrad as none, which is 0.3 mm at an ankle. Opposite vectors turn
/// about `axis`.
fn arc(from: Vec3, to: Vec3, axis: Vec3) -> Quat {
    let cross = from.cross(to);
    let w = 1. + from.dot(to);
    if w < PARALLEL_SIN * PARALLEL_SIN {
        return Quat::from_axis_angle(axis, PI);
    }
    Quat::from_xyzw(cross.x, cross.y, cross.z, w).normalize()
}

/// At most `limit_rad` of the shortest way round.
pub(crate) fn bounded(turn: Quat, limit_rad: f32) -> Quat {
    let half = turn.xyz().length().atan2(turn.w.abs());
    if half * 2. <= limit_rad {
        turn
    } else {
        // Slerping by a rounded fraction can overshoot the hard limit.
        // Construct the capped turn directly on the shortest-arc axis.
        let axis = turn.xyz().normalize() * turn.w.signum();
        Quat::from_axis_angle(axis, limit_rad)
    }
}

/// An animated leg over a patch of ground. +Y is up.
#[derive(Clone, Copy, Debug)]
pub(crate) struct FootGround {
    pub hip: Vec3,
    pub knee: Vec3,
    pub ankle: Vec3,
    /// Ground height straight below the ankle.
    pub ground_y_m: f32,
    /// Ground normal there, any length.
    pub ground_normal: Vec3,
    /// Ankle to sole, measured along the ground normal.
    pub ankle_clearance_m: f32,
    /// Where the body faces. Knees bend this way.
    pub forward: Vec3,
    /// Pelvis drop already decided. For two feet, solve both with zero, then
    /// both again with the larger result.
    pub pelvis_drop_m: f32,
    /// 1 for a planted foot, 0 for one in the air.
    pub weight: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct FootPose {
    /// Lower the pelvis, and so the whole leg, by this before the turns.
    /// Between 0 and [`MAX_PELVIS_DROP_M`].
    pub pelvis_drop_m: f32,
    /// Turns of hip and knee, each at most [`MAX_JOINT_TURN_RAD`]. The joint
    /// positions include the drop.
    pub leg: TwoBonePose,
    /// Lays the sole on the slope: the foot becomes `foot_delta * rotation`,
    /// from its animated rotation and not the leg's.
    pub foot_delta: Quat,
}

/// Plants one ankle on sloped ground directly beneath `foot.ankle`. `None` for
/// input `solve_two_bone_ik` would refuse, or a normal that does not point up.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn foot_ground_ik(foot: &FootGround) -> Option<FootPose> {
    foot_ground_target_ik(foot, Vec2::new(foot.ankle.x, foot.ankle.z))
}

/// Plants one ankle on sloped or stepped ground at horizontal `target_xz` (for
/// world-space foot pinning and curb/slope adjustment). `None` for non-finite
/// inputs, degenerate bones, or a normal that does not point up.
pub(crate) fn foot_ground_target_ik(foot: &FootGround, target_xz: Vec2) -> Option<FootPose> {
    let numbers = [
        foot.ground_y_m,
        foot.ankle_clearance_m,
        foot.pelvis_drop_m,
        foot.weight,
    ];
    if !(numbers.iter().all(|n| n.is_finite()) && foot.forward.is_finite() && target_xz.is_finite())
    {
        return None;
    }
    let normal = foot.ground_normal.try_normalize().filter(|n| n.y > 0.)?;
    let weight = foot.weight.clamp(0., 1.);
    let slope = bounded(arc(Vec3::Y, normal, Vec3::X), MAX_SLOPE_RAD);
    let normal = slope * Vec3::Y;
    // Straight up, the plane through the ankle is further away on a slope.
    let ankle_y = foot.ground_y_m + foot.ankle_clearance_m.max(0.) / normal.y;
    let target = Vec3::new(target_xz.x, ankle_y, target_xz.y);

    let [a, b] = [
        (foot.knee - foot.hip).length(),
        (foot.ankle - foot.knee).length(),
    ];
    let leg = foot.ankle - foot.hip;
    let far = span(a, b, KNEE_FLEX_RAD[0]);
    // A leg the clip already holds straighter than the damping allows keeps
    // its length, so level ground changes nothing.
    let soften = FOOT_SOFTEN.max(leg.length() / far).min(1.);
    let drop = {
        let from = foot.hip - target;
        let sideways_sq = from.x * from.x + from.z * from.z;
        let reach = soften * far;
        let height = (reach * reach - sideways_sq).max(0.).sqrt();
        (weight * (from.y - height))
            .max(foot.pelvis_drop_m)
            .clamp(0., MAX_PELVIS_DROP_M)
    };
    let down = Vec3::Y * drop;

    let bend = leg.try_normalize().map_or(Vec3::ZERO, |aim| {
        (foot.knee - foot.hip).reject_from_normalized(aim)
    });
    let limb = TwoBone {
        root: foot.hip - down,
        mid: foot.knee - down,
        tip: foot.ankle - down,
        target,
        pole: bend + foot.forward.normalize_or_zero() * KNEE_FORWARD_M,
        soften,
        min_angle_rad: KNEE_FLEX_RAD[0],
        max_angle_rad: KNEE_FLEX_RAD[1],
        weight,
    };
    Some(FootPose {
        pelvis_drop_m: drop,
        leg: solve_leg(&limb, RootTurn::MatchHinge)?,
        foot_delta: Quat::IDENTITY.slerp(slope, weight),
    })
}

fn solve_leg(limb: &TwoBone, turn: RootTurn) -> Option<TwoBonePose> {
    let full = solve_with_root_turn(limb, turn)?;
    posed(
        limb,
        bounded(full.root_delta, MAX_JOINT_TURN_RAD),
        bounded(full.mid_delta, MAX_JOINT_TURN_RAD),
    )
}

/// Restore swing clearance after the other leg lowered the pelvis. Transport
/// the knee's offset from the old hip-ankle axis with the axis itself. Using
/// the thigh as a pole would reverse the hinge as the new axis passes it.
pub(crate) fn compensate_pelvis_drop(
    root: Vec3,
    leg: TwoBonePose,
    lift_m: f32,
    forward: Vec3,
) -> Option<TwoBonePose> {
    let target = leg.tip + Vec3::Y * lift_m;
    let old = (leg.tip - root).try_normalize()?;
    let aim = (target - root).try_normalize()?;
    let bend = across_with_sin(leg.mid - root, old);
    let mut pole = bend.map_or(Vec3::ZERO, |(side, _)| arc(old, aim, side) * side);
    let mut guide = forward;
    if aim.y > -FULL_KNEE_POLE_SIN {
        // Replace the vertical-plane scale -aim.y with max(|aim.y|, 0.01).
        let heading = aim.with_y(0.).normalize_or_zero();
        let up = across(Vec3::Y, aim).unwrap_or(Vec3::ZERO);
        guide += up * ((aim.y + aim.y.abs().max(FULL_KNEE_POLE_SIN)) * forward.dot(heading));
    }
    let guide = across(guide, aim).unwrap_or_else(|| aim.any_orthonormal_vector());
    let width = FULL_KNEE_POLE_SIN - PARALLEL_SIN;
    let strength = |sin: f32| crate::locomotion::smooth((sin - PARALLEL_SIN) / width);
    if pole.dot(guide) < 0. {
        pole = pole.reflect(guide);
    }
    let pole = guide.lerp(pole, bend.map_or(0., |(_, sin)| strength(sin)));
    let limb = TwoBone {
        root,
        mid: leg.mid,
        tip: leg.tip,
        target,
        pole,
        soften: 1.,
        min_angle_rad: KNEE_FLEX_RAD[0],
        max_angle_rad: KNEE_FLEX_RAD[1],
        weight: 1.,
    };
    // Matching a nearly straight hinge can twist the hip past its turn limit.
    solve_leg(&limb, RootTurn::ShortestArc)
}

/// Two-pass foot ground IK for a pair of legs sharing one pelvis drop. Pass 1
/// determines the largest required drop; pass 2 re-solves any leg whose first
/// pass used a smaller drop so both feet stay planted together.
pub(crate) fn solve_feet_ground_ik(
    feet: [FootGround; 2],
    targets_xz: [Vec2; 2],
) -> [Option<FootPose>; 2] {
    let first = [
        foot_ground_target_ik(&feet[0], targets_xz[0]),
        foot_ground_target_ik(&feet[1], targets_xz[1]),
    ];
    let shared_drop = first
        .iter()
        .flatten()
        .map(|pose| pose.pelvis_drop_m)
        .fold(0_f32, f32::max);
    [0, 1].map(|i| match first[i] {
        Some(pose) if shared_drop > pose.pelvis_drop_m + 1e-6 => foot_ground_target_ik(
            &FootGround {
                pelvis_drop_m: shared_drop,
                ..feet[i]
            },
            targets_xz[i],
        ),
        other => other,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::TAU;

    const ACCURACY_M: f32 = 1e-4;

    /// xorshift32 in -1..1.
    struct Random(u32);
    impl Random {
        fn unit(&mut self) -> f32 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 17;
            self.0 ^= self.0 << 5;
            (self.0 >> 8) as f32 / (1 << 23) as f32 - 1.
        }
        fn within(&mut self, low: f32, high: f32) -> f32 {
            low + (high - low) * (self.unit() + 1.) / 2.
        }
        fn direction(&mut self) -> Vec3 {
            loop {
                let v = Vec3::new(self.unit(), self.unit(), self.unit());
                if (0.1..1.).contains(&v.length()) {
                    return v.normalize();
                }
            }
        }
    }

    fn leg() -> TwoBone {
        TwoBone {
            root: Vec3::new(0.1, 0.9, 0.),
            mid: Vec3::new(0.1, 0.49, 0.05),
            tip: Vec3::new(0.1, 0.09, 0.),
            target: Vec3::new(0.1, 0.3, 0.2),
            pole: Vec3::Z,
            soften: 1.,
            min_angle_rad: 0.,
            max_angle_rad: PI,
            weight: 1.,
        }
    }

    fn flex(limb: &TwoBone, pose: &TwoBonePose) -> f32 {
        (pose.mid - limb.root).angle_between(pose.tip - pose.mid)
    }

    fn lengths_hold(limb: &TwoBone, pose: &TwoBonePose) {
        for (new, old) in [
            (pose.mid - limb.root, limb.mid - limb.root),
            (pose.tip - pose.mid, limb.tip - limb.mid),
        ] {
            assert!((new.length() - old.length()).abs() < 1e-5);
        }
        assert!(pose.root_delta.is_normalized() && pose.mid_delta.is_normalized());
    }

    #[test]
    fn legs_and_arms_reach_every_target_in_range() {
        let mut random = Random(9);
        let mut worst = 0_f32;
        for _ in 0..50_000 {
            let [a, b] = [random.within(0.15, 0.55), random.within(0.15, 0.55)];
            let root = random.direction() * 2.;
            let mid = root + random.direction() * a;
            let tip = mid + random.direction() * b;
            let distance = random.within((a - b).abs() + 0.002, a + b);
            let limb = TwoBone {
                root,
                mid,
                tip,
                target: root + random.direction() * distance,
                pole: random.direction() * 3.,
                ..leg()
            };
            let pose = solve_two_bone_ik(&limb).unwrap();
            lengths_hold(&limb, &pose);
            worst = worst.max(pose.tip.distance(limb.target));
            // The joint is on the pole's side of the line to the target.
            let aim = (limb.target - root).normalize();
            let side = (pose.mid - root).reject_from_normalized(aim);
            let pole = limb.pole.reject_from_normalized(aim);
            if side.length() > 0.01 && pole.length() > 0.1 {
                assert!(side.angle_between(pole) < 0.01);
            }
        }
        assert!(worst < ACCURACY_M, "{worst}");
    }

    #[test]
    fn the_hinge_axis_turns_with_the_bone() {
        // Pole behind the bend: the thigh must roll half a turn, not bend back.
        let limb = TwoBone {
            pole: Vec3::X,
            ..leg()
        };
        let pose = solve_two_bone_ik(&limb).unwrap();
        let axis = |root: Vec3, mid: Vec3, tip: Vec3| (mid - root).cross(tip - mid).normalize();
        let old = axis(limb.root, limb.mid, limb.tip);
        let new = axis(limb.root, pose.mid, pose.tip);
        assert!((pose.root_delta * old).distance(new) < 1e-4);
        // The knee is a hinge: it turns about that axis only.
        let knee = pose.mid_delta.xyz().normalize();
        assert!(knee.cross(new).length() < 1e-3);
    }

    #[test]
    fn soft_extension_is_monotonic_smooth_and_never_reaches_full_length() {
        for soften in [0., 0.5, 0.9, 0.97] {
            let limb = TwoBone { soften, ..leg() };
            let full = (limb.mid - limb.root).length() + (limb.tip - limb.mid).length();
            let aim = Vec3::new(0.2, -1., 0.3).normalize();
            let mut last: Option<(f32, f32, f32)> = None;
            for step in 100..=1600 {
                let wanted = full * step as f32 / 1000.;
                let target = limb.root + aim * wanted;
                let pose = solve_two_bone_ik(&TwoBone { target, ..limb }).unwrap();
                let reach = pose.tip.distance(limb.root);
                let knee = flex(&limb, &pose);
                assert!(reach < full + 1e-6 && reach <= wanted + 1e-5);
                if wanted <= soften * full {
                    assert!(pose.tip.distance(target) < ACCURACY_M);
                }
                if let Some((reach_before, knee_before, gain_before)) = last {
                    let gain = reach - reach_before;
                    assert!(gain > -2e-6, "{soften} {step}");
                    // One step is 0.8 mm. The gain never jumps. Below 0.97 the
                    // room is too short for a finer bound.
                    assert!((gain - gain_before).abs() < 1e-4, "{soften} {step}");
                    assert!((knee - knee_before).abs() < 0.05, "{soften} {step}");
                }
                // With no exact part the first gain is already below a step.
                let share = if soften > 0. { 1. } else { (-0.1_f32).exp() };
                let gain = last.map_or(full / 1000. * share, |last| reach - last.0);
                last = Some((reach, knee, gain));
            }
        }
        // Undamped, the same millimetre near full reach turns the knee further.
        let snap = |soften: f32| {
            let limb = TwoBone { soften, ..leg() };
            let full = (limb.mid - limb.root).length() + (limb.tip - limb.mid).length();
            let knee = |share: f32| {
                let target = limb.root - Vec3::Y * full * share;
                flex(
                    &limb,
                    &solve_two_bone_ik(&TwoBone { target, ..limb }).unwrap(),
                )
            };
            knee(0.999) - knee(1.)
        };
        assert!(snap(1.) > 4. * snap(0.97));
    }

    #[test]
    fn hinge_limits_hold_for_near_and_far_targets() {
        for (distance, expected) in [(5., 0.3), (0.01, 2.)] {
            let limb = TwoBone {
                target: Vec3::new(0.1, 0.9 - distance, 0.),
                min_angle_rad: 0.3,
                max_angle_rad: 2.,
                ..leg()
            };
            let pose = solve_two_bone_ik(&limb).unwrap();
            assert!((flex(&limb, &pose) - expected).abs() < 1e-3);
            // It still points at the target.
            let aim = (pose.tip - limb.root).normalize();
            assert!(aim.dot(Vec3::NEG_Y) > 0.9999);
        }
        // A locked hinge only swings.
        let limb = TwoBone {
            min_angle_rad: 1.,
            max_angle_rad: 1.,
            ..leg()
        };
        let pose = solve_two_bone_ik(&limb).unwrap();
        assert!((flex(&limb, &pose) - 1.).abs() < 1e-3);
    }

    #[test]
    fn collinear_poles_and_straight_or_folded_limbs_stay_finite() {
        let bases = [
            leg(),
            // Straight, folded shut, and with the target on the root.
            TwoBone {
                mid: Vec3::new(0.1, 0.5, 0.),
                tip: Vec3::new(0.1, 0.1, 0.),
                ..leg()
            },
            TwoBone {
                mid: Vec3::new(0.1, 0.5, 0.),
                tip: Vec3::new(0.1, 0.9, 0.),
                ..leg()
            },
            TwoBone {
                target: leg().root,
                ..leg()
            },
        ];
        for base in bases {
            let to = base.target - base.root;
            for pole in [Vec3::ZERO, to, -to, to * 1e-20, to + Vec3::X * 1e-7] {
                let limb = TwoBone { pole, ..base };
                let pose = solve_two_bone_ik(&limb).unwrap();
                lengths_hold(&limb, &pose);
                if to != Vec3::ZERO {
                    assert!(pose.tip.distance(limb.target) < ACCURACY_M, "{limb:?}");
                }
            }
        }
        // Without a usable pole the knee keeps the side it was on.
        let limb = TwoBone {
            pole: leg().target - leg().root,
            ..leg()
        };
        let pose = solve_two_bone_ik(&limb).unwrap();
        let aim = (limb.target - limb.root).normalize();
        let side = |mid: Vec3| (mid - limb.root).reject_from_normalized(aim);
        assert!(side(pose.mid).dot(side(limb.mid)) > 0.);
        // A straight limb asked for its exact opposite.
        let limb = TwoBone {
            target: Vec3::new(0.1, 1.7, 0.),
            ..bases[1]
        };
        let pose = solve_two_bone_ik(&limb).unwrap();
        assert!(pose.tip.distance(limb.target) < ACCURACY_M);
    }

    #[test]
    fn unusable_input_is_refused_and_ratios_are_clamped() {
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 1e30] {
            for axis in 0..3 {
                for field in 0..5 {
                    let mut limb = leg();
                    let points = [
                        &mut limb.root,
                        &mut limb.mid,
                        &mut limb.tip,
                        &mut limb.target,
                        &mut limb.pole,
                    ];
                    let Some(point) = points.into_iter().nth(field) else {
                        unreachable!()
                    };
                    point[axis] = bad;
                    // A huge pole is still a direction.
                    let usable = field == 4 && bad.is_finite();
                    assert_eq!(solve_two_bone_ik(&limb).is_some(), usable, "{limb:?}");
                }
            }
        }
        let refused = |change: fn(&mut TwoBone)| {
            let mut limb = leg();
            change(&mut limb);
            assert_eq!(solve_two_bone_ik(&limb), None, "{limb:?}");
        };
        refused(|limb| limb.soften = f32::NAN);
        refused(|limb| limb.weight = f32::INFINITY);
        refused(|limb| limb.min_angle_rad = f32::NAN);
        refused(|limb| limb.max_angle_rad = f32::NAN);
        refused(|limb| limb.min_angle_rad = -0.1);
        refused(|limb| limb.max_angle_rad = 3.2);
        refused(|limb| (limb.min_angle_rad, limb.max_angle_rad) = (2., 1.));
        refused(|limb| limb.mid = limb.root);
        refused(|limb| limb.tip = limb.mid);
        let solve = |soften, weight| {
            solve_two_bone_ik(&TwoBone {
                soften,
                weight,
                ..leg()
            })
        };
        assert_eq!(solve(7., 9.), solve(1., 1.));
        assert_eq!(solve(-7., 1.), solve(0., 1.));
    }

    #[test]
    fn weight_blends_from_the_exact_input_pose() {
        let limb = leg();
        for weight in [0., -3.] {
            let pose = solve_two_bone_ik(&TwoBone { weight, ..limb }).unwrap();
            assert_eq!((pose.mid, pose.tip), (limb.mid, limb.tip));
            assert_eq!([pose.root_delta, pose.mid_delta], [Quat::IDENTITY; 2]);
        }
        let mut last = f32::MAX;
        for step in 0..=100 {
            let weight = step as f32 / 100.;
            let pose = solve_two_bone_ik(&TwoBone { weight, ..limb }).unwrap();
            lengths_hold(&limb, &pose);
            let left = pose.tip.distance(limb.target);
            assert!(left < last + 1e-6, "{weight}");
            last = left;
        }
        assert!(last < ACCURACY_M);
    }

    fn planted() -> FootGround {
        let limb = leg();
        FootGround {
            hip: limb.root,
            knee: limb.mid,
            ankle: limb.tip,
            ground_y_m: 0.,
            ground_normal: Vec3::Y,
            ankle_clearance_m: limb.tip.y,
            forward: Vec3::Z,
            pelvis_drop_m: 0.,
            weight: 1.,
        }
    }

    #[test]
    fn level_ground_leaves_a_standing_leg_alone() {
        // Bent, and as straight as the knee allows.
        for bend in [0.05, 0.005] {
            let mut foot = planted();
            foot.knee.z = bend;
            let pose = foot_ground_ik(&foot).unwrap();
            assert!(pose.pelvis_drop_m < 1e-5, "{pose:?}");
            assert!(pose.leg.tip.distance(foot.ankle) < ACCURACY_M);
            assert!(pose.leg.mid.distance(foot.knee) < 1e-3, "{pose:?}");
            assert_eq!(pose.foot_delta, Quat::IDENTITY);
        }
    }

    #[test]
    fn the_sole_meets_uneven_ground_and_the_turns_stay_bounded() {
        for heading in 0..8 {
            let turn = Quat::from_rotation_y(heading as f32 * TAU / 8.);
            for degrees in [0., 10., 25., 40.] {
                let normal = turn * Quat::from_rotation_x(f32::to_radians(degrees)) * Vec3::Y;
                for step in -10..=8 {
                    let foot = FootGround {
                        ground_y_m: step as f32 * 0.03,
                        ground_normal: normal * 4.,
                        ..planted()
                    };
                    let pose = foot_ground_ik(&foot).unwrap();
                    assert!((0. ..=MAX_PELVIS_DROP_M).contains(&pose.pelvis_drop_m));
                    for turn in [pose.leg.root_delta, pose.leg.mid_delta] {
                        assert!(turn.angle_between(Quat::IDENTITY) <= MAX_JOINT_TURN_RAD + 1e-3);
                    }
                    // Ankle to ground plane, along the normal.
                    let below = foot.ankle.with_y(foot.ground_y_m);
                    let height = (pose.leg.tip - below).dot(normal);
                    let error = (height - foot.ankle_clearance_m).abs();
                    assert!(error < ACCURACY_M, "{degrees} {step} {error}");
                    assert!((pose.leg.tip - foot.ankle).with_y(0.).length() < ACCURACY_M);
                    // The sole lies on the slope and the knee stays in front.
                    assert!((pose.foot_delta * Vec3::Y).distance(normal) < 1e-3);
                    assert!(pose.leg.mid.z > pose.leg.tip.z.min(foot.hip.z));
                    // Only ground out of reach sinks the pelvis.
                    assert_eq!(pose.pelvis_drop_m > 1e-4, pose.leg.tip.y < 0.09 - 0.001);
                }
            }
        }
    }

    #[test]
    fn downhill_compensation_keeps_aster_knee_forward() {
        // Aster's 356/374 mm leg, relative to the lowered hip. The new axis
        // crosses the thigh between 64 and 65 mm of downhill compensation.
        let bone = |length: f32, angle: f32| Quat::from_rotation_x(-angle) * Vec3::NEG_Y * length;
        let mid = bone(0.356, 0.42);
        let leg = TwoBonePose {
            mid,
            tip: mid + bone(0.374, 0.35),
            root_delta: Quat::IDENTITY,
            mid_delta: Quat::IDENTITY,
        };
        let mut previous = None::<Vec3>;
        for mm in 61..=67 {
            let lift = mm as f32 * 0.001;
            let pose = compensate_pelvis_drop(Vec3::ZERO, leg, lift, Vec3::Z).unwrap();
            let bend = pose.mid.reject_from_normalized(pose.tip.normalize());
            println!("{mm} mm lift, knee forward {:.3} mm", pose.mid.z * 1000.);
            assert!(bend.z > 0.);
            if let Some(last) = previous {
                assert!(pose.mid.distance(last) < 0.002);
            }
            assert!(pose.tip.distance(leg.tip + Vec3::Y * lift) < ACCURACY_M);
            for turn in [pose.root_delta, pose.mid_delta] {
                assert!(turn.angle_between(Quat::IDENTITY) <= MAX_JOINT_TURN_RAD + 1e-3);
            }
            previous = Some(pose.mid);
        }
    }

    #[test]
    fn oblique_lift_crosses_the_forward_boundary_without_switching_sides() {
        let leg = TwoBonePose {
            mid: Vec3::new(35.048_83, -397.434_15, 125.897_21) * 0.001,
            tip: Vec3::new(60., -790., 250.) * 0.001,
            root_delta: Quat::IDENTITY,
            mid_delta: Quat::IDENTITY,
        };
        let lifts = [0.064, 0.065];
        let poses =
            lifts.map(|lift| compensate_pelvis_drop(Vec3::ZERO, leg, lift, Vec3::Z).unwrap());
        let travel = poses[0].mid.distance(poses[1].mid);
        let errors = [0, 1].map(|i| poses[i].tip.distance(leg.tip + Vec3::Y * lifts[i]));
        println!("knee travel {travel} m, ankle errors {errors:?} m");
        assert!(travel < 0.002);
        assert!(errors.into_iter().all(|error| error < ACCURACY_M));
        for pose in poses {
            let bend = pose.mid.reject_from_normalized(pose.tip.normalize());
            assert!(bend.x > 0. && bend.z >= -f32::EPSILON);
        }
    }

    #[test]
    fn near_straight_knee_crosses_the_parallel_threshold_without_snapping() {
        let ankle = Vec3::new(0., -700.8, -204.4) * 0.001;
        let lift = 0.064;
        let knees = [[0.3, -341.8132, -99.4976], [0.3, -341.816, -99.488]];
        let poses = knees.map(|mm| {
            let leg = UNTURNED(Vec3::from_array(mm) * 0.001, ankle);
            compensate_pelvis_drop(Vec3::ZERO, leg, lift, Vec3::Z).unwrap()
        });
        let travel = poses[0].mid.distance(poses[1].mid);
        let errors = poses.map(|pose| pose.tip.distance(ankle + Vec3::Y * lift));
        println!("near-straight knee travel {travel} m, ankle errors {errors:?} m");
        assert!(travel <= 0.002);
        assert!(errors.into_iter().all(|error| error <= ACCURACY_M));
    }

    // Both joints start with identity corrections.
    const UNTURNED: fn(Vec3, Vec3) -> TwoBonePose = |mid, tip| TwoBonePose {
        mid,
        tip,
        root_delta: Quat::IDENTITY,
        mid_delta: Quat::IDENTITY,
    };

    #[test]
    fn knee_and_ankle_stay_continuous_through_a_straight_leg() {
        let sweep = |forward, sample: &dyn Fn(f32) -> (Vec3, Vec3, f32)| {
            let mut last = None;
            for i in -400..=400 {
                let (mid, tip, lift) = sample(i as f32 * 0.00001);
                let leg = UNTURNED(mid, tip);
                let pose = compensate_pelvis_drop(Vec3::ZERO, leg, lift, forward).unwrap();
                let travel = last.replace(pose.mid).map_or(0., |p| pose.mid.distance(p));
                assert!(travel <= 0.002, "{forward:?} {i} knee travel {travel} m");
                assert!(pose.tip.distance(tip + Vec3::Y * lift) <= ACCURACY_M);
            }
        };
        let down = Vec3::NEG_Y;
        for dir in [Vec3::X, Vec3::Z, OBLIQUE] {
            sweep(Vec3::Z, &|s| (down * 0.356 + dir * s, down * 0.730, 0.064));
        }
        let knee = Vec3::new(0.4, -31.219, 354.6285) * 0.001;
        let tip = Vec3::new(0., -64., 727.) * 0.001;
        for yaw in [0_f32, 1., 5., 17., 45., 90.] {
            let q = Quat::from_rotation_y(yaw.to_radians());
            sweep(q * Vec3::Z, &|s| (q * knee, q * tip, 0.064 + s));
        }
        sweep(OBLIQUE, &|s| (KNEE_MM * 0.001, TIP_MM * 0.001, 0.064 + s));
        let knee_at = |x| knee + Vec3::X * (x * 354.6285 / 727.);
        sweep(Vec3::Z, &|s| (knee_at(0.004), tip.with_x(0.004), 0.064 + s));
        sweep(Vec3::Z, &|s| (knee_at(s), tip.with_x(s), 0.060));
    }

    #[test]
    fn compensation_keeps_the_oblique_bend_plane_without_allocating() {
        let side = Vec3::new(0.6, 0., 0.8);
        let leg = TwoBonePose {
            mid: Vec3::NEG_Y * 0.35 + side * 0.04,
            tip: Vec3::NEG_Y * 0.72,
            root_delta: Quat::IDENTITY,
            mid_delta: Quat::IDENTITY,
        };
        let allocs = crate::heap::allocs(|| {
            let pose = compensate_pelvis_drop(Vec3::ZERO, leg, 0.08, Vec3::Z).unwrap();
            let bend = pose.mid.reject_from_normalized(pose.tip.normalize());
            assert!(bend.normalize().distance(side) < 1e-4);
        });
        assert_eq!(allocs, 0);
    }

    #[test]
    fn straight_leg_compensation_uses_forward_and_limits_the_knee() {
        let leg = UNTURNED(Vec3::NEG_Y * 0.356, Vec3::NEG_Y * 0.730);
        let pose = compensate_pelvis_drop(Vec3::ZERO, leg, MAX_PELVIS_DROP_M, Vec3::X).unwrap();
        assert!(pose.mid.x > 0. && pose.mid.z.abs() < ACCURACY_M);
        let turn = pose.mid_delta.angle_between(Quat::IDENTITY);
        assert!((turn - MAX_JOINT_TURN_RAD).abs() < 1e-3);
    }

    // Exact 36.87 degree fixture in millimetres.
    const OBLIQUE: Vec3 = Vec3::new(0.6, 0., 0.8);
    const KNEE_MM: Vec3 = Vec3::new(213.0971, -31.219, 283.4628);
    const TIP_MM: Vec3 = Vec3::new(436.2, -64., 581.6);

    #[test]
    fn a_shared_pelvis_drop_plants_both_feet() {
        let step = [0.1, -0.18].map(|ground_y_m| FootGround {
            ground_y_m,
            ..planted()
        });
        let drop = step
            .map(|foot| foot_ground_ik(&foot).unwrap().pelvis_drop_m)
            .into_iter()
            .fold(0., f32::max);
        assert!(drop > 0.1);
        for foot in step {
            let foot = FootGround {
                pelvis_drop_m: drop,
                ..foot
            };
            let pose = foot_ground_ik(&foot).unwrap();
            assert_eq!(pose.pelvis_drop_m, drop);
            let expected = foot.ground_y_m + foot.ankle_clearance_m;
            assert!((pose.leg.tip.y - expected).abs() < ACCURACY_M);
        }
    }

    #[test]
    fn feet_in_the_air_cliffs_and_bad_ground_are_safe() {
        let lifted = FootGround {
            ground_y_m: -0.2,
            ground_normal: Vec3::new(0.3, 1., 0.),
            weight: 0.,
            ..planted()
        };
        let pose = foot_ground_ik(&lifted).unwrap();
        assert_eq!(pose.pelvis_drop_m, 0.);
        assert_eq!((pose.leg.mid, pose.leg.tip), (lifted.knee, lifted.ankle));
        assert_eq!(pose.foot_delta, Quat::IDENTITY);

        // Far too low, far too high, and nearly a wall.
        for (ground_y_m, ground_normal) in [
            (-50., Vec3::Y),
            (50., Vec3::Y),
            (0., Vec3::new(1., 1e-4, 0.)),
        ] {
            let foot = FootGround {
                ground_y_m,
                ground_normal,
                ..planted()
            };
            let pose = foot_ground_ik(&foot).unwrap();
            assert!((0. ..=MAX_PELVIS_DROP_M).contains(&pose.pelvis_drop_m));
            let tilt = pose.foot_delta.angle_between(Quat::IDENTITY);
            assert!(tilt <= MAX_SLOPE_RAD + 1e-3);
            for turn in [pose.leg.root_delta, pose.leg.mid_delta] {
                assert!(turn.angle_between(Quat::IDENTITY) <= MAX_JOINT_TURN_RAD + 1e-3);
            }
        }
        for change in [
            |foot: &mut FootGround| foot.ground_normal = Vec3::ZERO,
            |foot: &mut FootGround| foot.ground_normal = Vec3::NEG_Y,
            |foot: &mut FootGround| foot.ground_normal.x = f32::NAN,
            |foot: &mut FootGround| foot.ground_y_m = f32::NAN,
            |foot: &mut FootGround| foot.ankle_clearance_m = f32::INFINITY,
            |foot: &mut FootGround| foot.pelvis_drop_m = f32::NAN,
            |foot: &mut FootGround| foot.forward.y = f32::NAN,
            |foot: &mut FootGround| foot.weight = f32::NAN,
            |foot: &mut FootGround| foot.knee.x = f32::NAN,
            |foot: &mut FootGround| foot.knee = foot.hip,
        ] {
            let mut foot = planted();
            change(&mut foot);
            assert_eq!(foot_ground_ik(&foot), None, "{foot:?}");
        }
    }

    #[test]
    fn a_hand_reaches_forward_with_its_elbow_down() {
        // A left arm hanging in an A-pose.
        let limb = TwoBone {
            root: Vec3::new(0.16, 1.35, 0.),
            mid: Vec3::new(0.34, 1.17, 0.),
            tip: Vec3::new(0.5, 1., 0.),
            target: Vec3::new(0.1, 1.2, 0.35),
            pole: Vec3::new(0.4, -1., -0.3),
            soften: 0.95,
            min_angle_rad: 0.,
            max_angle_rad: FRAC_PI_2 * 1.6,
            weight: 1.,
        };
        let pose = solve_two_bone_ik(&limb).unwrap();
        assert!(pose.tip.distance(limb.target) < ACCURACY_M);
        assert!(pose.mid.y < limb.root.y.min(limb.target.y));
    }

    #[test]
    fn opposite_poles_keep_one_tip() {
        for (pole, mid) in [
            (Vec3::Y, Vec3::new(0.3, 0.4, 0.)),
            (Vec3::NEG_Y, Vec3::new(0.3, -0.4, 0.)),
        ] {
            let limb = TwoBone {
                root: Vec3::ZERO,
                mid: Vec3::new(0.3, 0.4, 0.),
                tip: Vec3::new(0.6, 0., 0.),
                target: Vec3::new(0.6, 0., 0.),
                pole,
                soften: 1.,
                min_angle_rad: 0.,
                max_angle_rad: PI,
                weight: 1.,
            };
            let pose = solve_two_bone_ik(&limb).unwrap();
            assert!(pose.mid.distance(mid) <= 1e-5, "{pole}: {pose:?}");
            assert!(pose.tip.distance(limb.tip) <= 1e-5, "{pole}: {pose:?}");
            for length in [pose.mid.distance(limb.root), pose.tip.distance(pose.mid)] {
                assert!((length - 0.5).abs() <= 1e-5, "{pole}: {length}");
            }
        }
    }

    #[test]
    fn curb_45mm_and_slope_15deg_reach_target_without_nan_or_knee_lock() {
        const CURB_M: f32 = 0.045;
        let knee_flex = |root: Vec3, pose: &FootPose| {
            let hip = root - Vec3::Y * pose.pelvis_drop_m;
            (pose.leg.mid - hip).angle_between(pose.leg.tip - pose.leg.mid)
        };

        // Asymmetric 0.045 m curb: left foot stepped up on curb, right on road,
        // and vice versa (standing on curb with right foot dropping -0.045 m).
        for heights in [[CURB_M, 0.], [0., -CURB_M], [-CURB_M, CURB_M]] {
            let feet = [0, 1].map(|i| {
                let mut f = planted();
                let sign = if i == 0 { 1. } else { -1. };
                f.hip.x = sign * 0.09;
                f.knee.x = sign * 0.09;
                f.ankle.x = sign * 0.09;
                f.ground_y_m = heights[i];
                f
            });
            let targets = feet.map(|f| Vec2::new(f.ankle.x, f.ankle.z));
            let poses = solve_feet_ground_ik(feet, targets);
            let shared_drop = poses[0]
                .unwrap()
                .pelvis_drop_m
                .max(poses[1].unwrap().pelvis_drop_m);
            for (i, (foot, pose)) in feet.iter().zip(poses).enumerate() {
                let pose = pose.expect("curb IK must succeed");
                assert!((pose.pelvis_drop_m - shared_drop).abs() < 1e-5);
                let expected_y = foot.ground_y_m + foot.ankle_clearance_m;
                assert!(
                    (pose.leg.tip.y - expected_y).abs() < ACCURACY_M,
                    "foot {i} curb height err: got {}, expected {expected_y}",
                    pose.leg.tip.y
                );
                let flex = knee_flex(foot.hip, &pose);
                assert!(
                    (KNEE_FLEX_RAD[0] - 1e-3..=KNEE_FLEX_RAD[1] + 1e-3).contains(&flex),
                    "foot {i} knee flex out of bounds: {flex}"
                );
                assert!(
                    pose.leg.root_delta.is_normalized()
                        && pose.leg.mid_delta.is_normalized()
                        && pose.foot_delta.is_normalized()
                );
            }
        }

        // Smooth continuous sweep across +/-0.045 m curb without knee-lock pop.
        let mut prev_flex: Option<f32> = None;
        for step in -45..=45 {
            let h = step as f32 * 0.001;
            let foot = FootGround {
                ground_y_m: h,
                ..planted()
            };
            let pose = foot_ground_ik(&foot).expect("curb sweep must succeed");
            let flex = knee_flex(foot.hip, &pose);
            assert!((KNEE_FLEX_RAD[0] - 1e-3..=KNEE_FLEX_RAD[1] + 1e-3).contains(&flex));
            if let Some(before) = prev_flex {
                assert!(
                    (flex - before).abs() < 0.05,
                    "knee pop at {h}m: {before} -> {flex}"
                );
            }
            prev_flex = Some(flex);
        }

        // +/-15 degree slopes across 8 headings.
        for heading in 0..8 {
            let yaw = Quat::from_rotation_y(heading as f32 * TAU / 8.);
            for deg in [-15_f32, 15_f32] {
                let normal = yaw * Quat::from_rotation_x(deg.to_radians()) * Vec3::Y;
                let foot = FootGround {
                    ground_y_m: 0.02 * deg.signum(),
                    ground_normal: normal,
                    ..planted()
                };
                let pose = foot_ground_ik(&foot).expect("15-deg slope IK must succeed");
                let below = foot.ankle.with_y(foot.ground_y_m);
                let clearance = (pose.leg.tip - below).dot(normal);
                assert!(
                    (clearance - foot.ankle_clearance_m).abs() < ACCURACY_M,
                    "slope {deg} deg heading {heading}: clearance {clearance}"
                );
                assert!((pose.foot_delta * Vec3::Y).distance(normal) < 1e-3);
                let flex = knee_flex(foot.hip, &pose);
                assert!((KNEE_FLEX_RAD[0] - 1e-3..=KNEE_FLEX_RAD[1] + 1e-3).contains(&flex));
            }
        }
    }

    #[test]
    fn foot_ground_target_ik_reaches_pinned_xz_and_never_allocates() {
        let mut left = planted();
        let mut right = planted();
        left.hip.x = 0.09;
        left.knee.x = 0.09;
        left.ankle.x = 0.09;
        right.hip.x = -0.09;
        right.knee.x = -0.09;
        right.ankle.x = -0.09;
        left.ground_y_m = 0.045;
        right.ground_y_m = -0.03;
        let targets = [Vec2::new(0.11, 0.14), Vec2::new(-0.08, -0.12)];
        let poses = solve_feet_ground_ik([left, right], targets);
        for (i, pose) in poses.iter().enumerate() {
            let pose = pose.expect("pinned target IK must succeed");
            assert!(
                (Vec2::new(pose.leg.tip.x, pose.leg.tip.z) - targets[i]).length() < ACCURACY_M,
                "foot {i} missed pinned XZ target"
            );
        }
        assert_eq!(foot_ground_target_ik(&left, Vec2::new(f32::NAN, 0.)), None);
        let allocs = crate::heap::allocs(|| {
            for _ in 0..2_000 {
                std::hint::black_box(solve_feet_ground_ik([left, right], targets));
            }
        });
        assert_eq!(allocs, 0);
    }

    #[test]
    fn solving_never_allocates() {
        let mut random = Random(3);
        let allocs = crate::heap::allocs(|| {
            for _ in 0..10_000 {
                let target = leg().root + random.direction();
                std::hint::black_box(solve_two_bone_ik(&TwoBone { target, ..leg() }));
                let ground_y_m = random.unit() * 0.3;
                std::hint::black_box(foot_ground_ik(&FootGround {
                    ground_y_m,
                    ..planted()
                }));
            }
        });
        assert_eq!(allocs, 0);
    }
}
