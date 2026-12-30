//! Stylized secondary-chain constraints. All lengths are in world metres.
//! Use the VRM humanoid axes, never joint names or simulation inputs.
use super::{
    clock,
    cloth::{STILL_SHIFT_M, STILL_TURN_RAD},
    contact::Shape,
};
use crate::atmosphere::EnvironmentWind;
use bevy::{math::Affine3A, prelude::*};
use std::f32::consts::PI;

const CONE_RAD: f32 = 65_f32.to_radians();
// A coat, apron or skirt span may ride up over a raised thigh but should
// not fold in under the pelvis. Lateral swing keeps the ordinary cone.
const OUTWARD_CONE_RAD: f32 = 110_f32.to_radians();
const INWARD_CONE_RAD: f32 = 25_f32.to_radians();
const DRAG_FLOOR: f32 = 0.08;
const CHEST_DEADBAND_M: f32 = 0.02;
// Metres of floor depth, or cosine of the cone angle.
const LIMIT_SLACK: f32 = 2e-6;

/// Whether a pose is within the cloth's quiet thresholds of another. Compares
/// basis columns, whose drift is the turn in radians at unit scale.
pub(super) fn still(from: &Affine3A, to: &Affine3A) -> bool {
    let (a, b) = (from.matrix3, to.matrix3);
    let turn = (a.x_axis - b.x_axis)
        .length_squared()
        .max((a.y_axis - b.y_axis).length_squared())
        .max((a.z_axis - b.z_axis).length_squared());
    from.translation.distance_squared(to.translation) <= STILL_SHIFT_M * STILL_SHIFT_M
        && turn <= STILL_TURN_RAD * STILL_TURN_RAD
}

/// Small angle between two unit rotations, in radians. `Quat::angle_between`
/// takes an arc cosine, which cannot resolve turns under about 0.0005.
pub(super) fn turned(a: Quat, b: Quat) -> f32 {
    2. * (a - b).length().min((a + b).length())
}

// Most a span frame may untwist in one authored step, in radians.
const MAX_TWIST_RAD: f32 = 0.2;

/// Direction of `v`. The square of a finite but huge vector overflows, so fall
/// back to scaling by the largest component first.
pub(super) fn unit(v: Vec3) -> Option<Vec3> {
    v.try_normalize()
        .or_else(|| (v / v.abs().max_element()).try_normalize())
}

/// Cosserat frame of one span: a rotation taking `from` to `to`, both unit.
/// The shortest arc from rest turns over as a span passes straight back, so
/// carry the last frame along with the tangent instead and let its twist relax
/// to that arc. The rate falls to zero where the arc is undefined. The result
/// keeps the sign of `last`, so its components stay continuous past 180 degrees.
pub(super) fn frame(last: Quat, from: Vec3, to: Vec3) -> Quat {
    const REVERSED_COS: f32 = -0.9999;
    let tangent = last * from;
    let carried = if tangent.dot(to) < REVERSED_COS {
        // No shortest turn exists. Go about a direction fixed in the material.
        let about = last * from.any_orthonormal_vector();
        Quat::from_rotation_arc(-tangent, to) * Quat::from_axis_angle(about, PI) * last
    } else {
        Quat::from_rotation_arc(tangent, to) * last
    }
    .normalize();
    let arc = Quat::from_rotation_arc(from, to).normalize();
    let delta = arc * carried.inverse();
    let delta = if delta.w < 0. { -delta } else { delta };
    let twist = 2. * delta.xyz().dot(to).atan2(delta.w);
    let limit = MAX_TWIST_RAD * 0.5 * (1. + from.dot(to)).max(0.);
    let next = if twist.abs() <= limit {
        arc
    } else {
        (Quat::from_axis_angle(to, twist.clamp(-limit, limit)) * carried).normalize()
    };
    if next.dot(last) < 0. { -next } else { next }
}

#[derive(Clone, Copy)]
pub(super) struct Limits {
    floor_y: f32,
    chest: Transform,
    pub torso: Shape,
    /// Acceleration in m/s^2, separate from authored VRM gravity.
    pub wind: Vec3,
}

impl Limits {
    pub fn sample([root, hips, chest]: [GlobalTransform; 3]) -> Option<Self> {
        let chest = clock::basis(chest)?;
        let torso = Shape::segment(hips.translation(), chest.translation, 0.095 * chest.scale.y);
        Some(Self {
            floor_y: root.translation().y,
            chest,
            torso,
            wind: EnvironmentWind::default().acceleration,
        })
    }

    /// Stored inertia and drag, limited after abrupt direction reversals.
    pub fn inertia(self, velocity: Vec3, drag: f32, length: f32) -> (Vec3, f32) {
        (
            velocity.clamp_length_max(length * 0.6),
            drag.max(DRAG_FLOOR),
        )
    }

    /// Wind travel over one step of `dt` seconds.
    pub fn breeze(self, dt: f32) -> Vec3 {
        self.wind * (dt * dt * self.chest.scale.y)
    }

    // Update once per fixed step. Interpolated displays reuse that decision.
    pub fn chest_side(self, head: Vec3, previous: Option<f32>) -> f32 {
        let depth = (head - self.chest.translation).dot(self.chest.rotation * Vec3::Z);
        if depth.abs() <= CHEST_DEADBAND_M * self.chest.scale.y
            && let Some(side) = previous
        {
            return side;
        }
        if depth < 0. { -1. } else { 1. }
    }

    // `outward` is the rest side of a hem chain and makes its cone directional.
    pub fn project(
        self,
        head: Vec3,
        rest: Vec3,
        hit: f32,
        side: Option<f32>,
        outward: Option<Vec3>,
        point: &mut Vec3,
    ) {
        let length = rest.length();
        if !(length > 0. && length.is_finite()) {
            return;
        }
        // Rounds like `try_normalize`, which multiplies by the reciprocal.
        let axis = rest * (1.0 / length);
        let dir = (*point - head).try_normalize().unwrap_or(axis);
        let cone = outward.map_or(CONE_RAD, |out| cone(axis, dir, out));
        let cos_cone = cone.cos();
        let mut offset = if dir.dot(axis) < cos_cone {
            length * (axis * cos_cone + tangent(axis, dir) * cone.sin())
        } else {
            length * dir
        };
        if let Some(side) = side {
            let chest = self.chest;
            let local = chest.rotation.inverse() * (head + offset - chest.translation);
            let scale = chest.scale.y;
            if local.x.abs() < 0.16 * scale && (-0.21 * scale..0.055 * scale).contains(&local.y) {
                let normal = chest.rotation * Vec3::Z * side;
                plane(
                    axis,
                    cos_cone,
                    length,
                    normal,
                    0.075 * scale + hit - (head - chest.translation).dot(normal),
                    &mut offset,
                );
            }
        }
        plane(
            axis,
            cos_cone,
            length,
            Vec3::Y,
            self.floor_y + hit - head.y,
            &mut offset,
        );
        *point = head + offset;
    }

    // The checks `project` satisfies when its limits are compatible. The slack
    // only covers float error in a pose that already lies on the boundary.
    pub fn in_cone(self, head: Vec3, rest: Vec3, outward: Option<Vec3>, point: Vec3) -> bool {
        let (Some(axis), Some(dir)) = (rest.try_normalize(), (point - head).try_normalize()) else {
            return true;
        };
        let cone = outward.map_or(CONE_RAD, |out| cone(axis, dir, out));
        dir.dot(axis) >= cone.cos() - LIMIT_SLACK
    }

    pub fn above_floor(self, hit: f32, point: Vec3) -> bool {
        point.y >= self.floor_y + hit - LIMIT_SLACK
    }
}

fn tangent(normal: Vec3, dir: Vec3) -> Vec3 {
    normal
        .cross(dir)
        .cross(normal)
        .try_normalize()
        .unwrap_or_else(|| normal.any_orthonormal_vector())
}

// Half-angle for the azimuth `dir` leans toward, continuous all the way round.
fn cone(axis: Vec3, dir: Vec3, outward: Vec3) -> f32 {
    let lean = axis.cross(dir).cross(axis).normalize_or_zero();
    let side = lean.dot(axis.cross(outward).cross(axis).normalize_or_zero());
    let edge = if side > 0. {
        OUTWARD_CONE_RAD
    } else {
        INWARD_CONE_RAD
    };
    CONE_RAD + (edge - CONE_RAD) * side.abs()
}

// The length sphere cuts the plane in a circle. On that circle the cone
// bounds the component along the projected rest axis. Keep the nearest
// feasible azimuth, or maximize alignment when the constraints conflict.
fn plane(axis: Vec3, cos_cone: f32, length: f32, normal: Vec3, distance: f32, offset: &mut Vec3) {
    if normal.dot(*offset) >= distance {
        return;
    }
    let h = distance.clamp(-length, length);
    let center = normal * h;
    let radius = (length * length - h * h).max(0.).sqrt();
    let mut radial = tangent(normal, *offset) * radius;
    let required = length * cos_cone - axis.dot(center);
    if radial.dot(axis) < required {
        let in_plane = normal.cross(axis).cross(normal);
        if let Some(along) = in_plane.try_normalize() {
            let x = (required / in_plane.length()).clamp(-radius, radius);
            let across = normal.cross(along);
            let y = (radius * radius - x * x)
                .max(0.)
                .sqrt()
                .copysign(across.dot(radial));
            radial = along * x + across * y;
        }
    }
    *offset = center + radial;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn still_limits_translation_and_each_basis_column_separately() {
        let a = Affine3A::IDENTITY;
        let s: f32 = 0.0005;
        let t: f32 = 0.002;
        for (x, y, xy, yz, zx, expected) in [
            (0., 0., 0., 0., 0., true),
            (s, 0., 0., 0., 0., true),
            (s, s, 0., 0., 0., false),
            (s / 2., -s / 2., t, -t, t, true),
            (-s, 0., -t, t, -t, true),
            (2. * s, 0., 0., 0., 0., false),
            (0., 0., 2. * t, 0., 0., false),
            (0., 0., 0., -2. * t, 0., false),
            (0., 0., 0., 0., 2. * t, false),
        ] {
            let mut b = Affine3A::IDENTITY;
            b.translation.x = x;
            b.translation.y = y;
            b.matrix3.x_axis.y = xy;
            b.matrix3.y_axis.z = yz;
            b.matrix3.z_axis.x = zx;
            assert_eq!(still(&a, &b), expected, "identity to {b:?}");
            assert_eq!(still(&b, &a), expected, "{b:?} to identity");
        }
    }

    fn limits() -> Limits {
        Limits::sample([
            GlobalTransform::IDENTITY,
            GlobalTransform::from_xyz(0., 0.9, 0.),
            GlobalTransform::from_xyz(0., 1.2, 0.),
        ])
        .unwrap()
    }

    // A target on the head falls back to the rest axis, which must round like
    // `try_normalize`: a reciprocal multiply, not a division.
    #[test]
    fn a_coincident_target_lands_on_the_normalized_rest_axis_bit_for_bit() {
        let rest = Vec3::new(0.03, 0.08, 0.);
        let mut point = Vec3::ZERO;
        limits().project(Vec3::ZERO, rest, 0., None, None, &mut point);
        let expected = rest.length() * rest.try_normalize().unwrap();
        assert_eq!(
            point.to_array().map(f32::to_bits),
            expected.to_array().map(f32::to_bits),
            "{point} {expected}"
        );
    }

    #[test]
    fn a_hanging_tail_leans_with_the_wind_inside_its_cone() {
        const DT: f32 = 1. / 60.;
        let head = Vec3::Y * 1.5;
        let rest = Vec3::NEG_Y * 0.2;
        let lean = |wind: Option<Vec3>| {
            let mut limits = limits();
            if let Some(wind) = wind {
                limits.wind = wind;
            }
            let (mut prev, mut tail) = (head + rest, head + rest);
            let mut peak = 0_f32;
            for _ in 0..600 {
                // The authored spring pull, as a stiffness of 60 s^-2.
                let pull = (head + rest - tail) * (60. * DT * DT);
                let (velocity, drag) = limits.inertia(tail - prev, 0.4, 0.2);
                let mut next = tail + velocity * (1. - drag) + limits.breeze(DT) + pull;
                limits.project(head, rest, 0.01, None, None, &mut next);
                assert!(next.is_finite());
                assert!((next.distance(head) - 0.2).abs() < 1e-5);
                assert!((next - head).angle_between(rest) <= CONE_RAD + 1e-3);
                (prev, tail) = (tail, next);
                peak = peak.max(tail.x - head.x);
            }
            (tail.x - head.x, peak)
        };
        let baseline = lean(None).0;
        assert_eq!(baseline, lean(Some(Vec3::new(0.75, -1.2, 0.35))).0);
        assert!(lean(Some(Vec3::NEG_Y * 1.2)).0.abs() < 1e-6);
        let gale = lean(Some(Vec3::new(4., -1.2, 0.))).0;
        assert!(
            baseline > 0.005 && gale > baseline * 3.,
            "{baseline} {gale}"
        );
        assert!(lean(Some(Vec3::X * 500.)).1 <= 0.2);
    }

    #[test]
    fn a_huge_finite_push_still_has_a_direction() {
        for v in [
            Vec3::X * 2e19,
            Vec3::splat(-1.5e19),
            Vec3::new(3e38, 0., -3e38),
        ] {
            let u = unit(v).unwrap();
            assert!((u.length() - 1.).abs() < 1e-6, "{v}: {u}");
            assert!((u - (v / 1e25).normalize()).length() < 1e-6, "{v}: {u}");
        }
        let v = Vec3::new(0.12, -0.16, 0.03);
        assert_eq!(unit(v), v.try_normalize());
        assert_eq!(unit(Vec3::ZERO), None);
        assert_eq!(unit(Vec3::X * f32::INFINITY), None);
        assert_eq!(unit(Vec3::Y * f32::NAN), None);
    }

    #[test]
    fn a_frame_is_the_shortest_arc_while_it_is_well_defined() {
        let from = Vec3::NEG_Y;
        let mut last = Quat::IDENTITY;
        for i in 0..240 {
            let t = i as f32 / 20.;
            let to = (from + Vec3::new(0.6 * t.sin(), 0., 0.5 * (1.7 * t).cos() - 0.5)).normalize();
            last = frame(last, from, to);
            assert_eq!(last, Quat::from_rotation_arc(from, to).normalize());
        }
    }

    #[test]
    fn a_ribbon_swung_through_180_degrees_never_flips() {
        const STEP_RAD: f32 = 0.05;
        let from = Vec3::NEG_Y;
        // Over the top dead on, and a hair to either side of it.
        for side in [0., 1e-7, 1e-4, 0.01, -0.01, 0.1] {
            let at = |angle: f32| {
                let p = Vec3::new(angle.sin(), -angle.cos(), 0.) + Vec3::Z * side * angle.sin();
                (p + Vec3::Z * side * 0.5).normalize()
            };
            let (mut last, mut arc) = (Quat::IDENTITY, Quat::IDENTITY);
            let (mut worst, mut arc_worst) = (0_f32, 0_f32);
            // Two turns forward, then back again.
            for i in (0..=252).chain((0..252).rev()) {
                let to = at(i as f32 * STEP_RAD);
                let next = frame(last, from, to);
                assert!(next.is_finite() && next.is_normalized());
                assert!((next * from - to).length() < 1e-4, "{side} {i}");
                assert!(next.dot(last) >= 0., "{side} {i}: changed hemisphere");
                worst = worst.max(next.angle_between(last));
                last = next;
                let next = Quat::from_rotation_arc(from, to).normalize();
                arc_worst = arc_worst.max(next.angle_between(arc));
                arc = next;
            }
            let cap = MAX_TWIST_RAD + 4. * STEP_RAD;
            assert!(worst < cap, "{side}: {worst} rad in one step");
            if side.abs() == 0.01 {
                assert!(arc_worst > 0.5, "{side}: the arc alone turned {arc_worst}");
            }
        }
    }

    #[test]
    fn a_frame_survives_an_exact_reversal_in_one_step() {
        for from in [Vec3::NEG_Y, Vec3::X, Vec3::new(1., 2., -3.).normalize()] {
            let bent = Quat::from_rotation_arc(from, from.any_orthonormal_vector());
            for last in [Quat::IDENTITY, bent] {
                let to = -(last * from);
                let next = frame(last, from, to);
                assert!(next.is_finite() && next.is_normalized());
                assert!((next * from - to).length() < 1e-5, "{from}");
                assert!(next.dot(last) >= 0., "{from}");
            }
        }
        // Held just short of straight back, the twist still comes home.
        let to = Vec3::new(0.3, 1., 0.).normalize();
        let mut last = Quat::from_axis_angle(to, 2.5) * Quat::from_rotation_arc(Vec3::NEG_Y, to);
        for _ in 0..2000 {
            last = frame(last, Vec3::NEG_Y, to);
        }
        assert!(last.angle_between(Quat::from_rotation_arc(Vec3::NEG_Y, to)) < 1e-3);
    }

    #[test]
    fn cone_handles_an_antiparallel_tail() {
        let head = Vec3::Y * 2.;
        let mut p = head - Vec3::X;
        limits().project(head, Vec3::X, 0., None, None, &mut p);
        assert!((p.distance(head) - 1.).abs() < 1e-6);
        assert!((p - head).angle_between(Vec3::X) <= CONE_RAD + 1e-6);
    }

    #[test]
    fn a_hem_cone_opens_outward_and_closes_inward() {
        let head = Vec3::Y * 2.;
        let angle = |lean: Vec3| {
            let mut p = head + Vec3::Y + lean * 0.4;
            limits().project(head, Vec3::NEG_Y, 0., None, Some(Vec3::Z), &mut p);
            assert!((p.distance(head) - 1.).abs() < 1e-6);
            (p - head).angle_between(Vec3::NEG_Y).to_degrees()
        };
        for (lean, expected) in [(Vec3::Z, 110.), (Vec3::X, 65.), (Vec3::NEG_Z, 25.)] {
            assert!((angle(lean) - expected).abs() < 1e-3, "{lean}");
        }
    }

    #[test]
    fn zero_span_is_a_noop() {
        let mut point = Vec3::X;
        limits().project(Vec3::ZERO, Vec3::ZERO, 0., None, None, &mut point);
        assert_eq!(point, Vec3::X);
    }

    #[test]
    fn chest_side_survives_nods_inside_the_deadband() {
        let l = limits();
        let mut side = None;
        for (z, expected) in [
            (0.03, 1.),
            (-0.015, 1.),
            (0., 1.),
            (-0.021, -1.),
            (0.019, -1.),
            (0.021, 1.),
        ] {
            let head = Vec3::new(0., 1.3, z);
            side = Some(l.chest_side(head, side));
            let mut p = Vec3::new(0., 1.1, 0.);
            l.project(head, p - head, 0., side, None, &mut p);
            assert!(expected * p.z >= 0.07499);
        }
    }

    #[test]
    fn floor_and_chest_planes_keep_span_and_side() {
        let head = Vec3::new(1., 0.1, 0.);
        let mut p = head - Vec3::Y * 0.2;
        limits().project(head, Vec3::NEG_Y * 0.2, 0.01, None, None, &mut p);
        assert!((p.y - 0.01).abs() < 1e-6 && (p.distance(head) - 0.2).abs() < 1e-6);
        for side in [-1., 1.] {
            let head = Vec3::new(0., 1.3, 0.1 * side);
            let mut p = Vec3::new(0., 1.1, 0.);
            let rest = p - head;
            let l = limits();
            l.project(head, rest, 0.01, Some(side), None, &mut p);
            assert!(p.z * side >= 0.08499);
            let mut n = Vec3::ZERO;
            for _ in 0..4 {
                l.torso.constrain(head, rest, &mut p, 0.01, &mut n);
            }
            assert!(l.torso.gap(p, 0.01) > -1e-5);
            assert!((p.distance(head) - rest.length()).abs() < 1e-5);
        }
    }
}
