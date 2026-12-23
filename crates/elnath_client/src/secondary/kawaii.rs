//! Stylized secondary-chain constraints. All lengths are in world metres.
//! Use the VRM humanoid axes, never joint names or simulation inputs.
use super::{clock, contact::Shape};
use crate::atmosphere::EnvironmentWind;
use bevy::prelude::*;

const CONE_RAD: f32 = 65_f32.to_radians();
const DRAG_FLOOR: f32 = 0.08;
const CHEST_DEADBAND_M: f32 = 0.02;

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

    pub fn drift(self, velocity: Vec3, drag: f32, length: f32, dt: f32) -> Vec3 {
        // Limit stored inertia after abrupt direction reversals.
        velocity.clamp_length_max(length * 0.6) * (1. - drag.max(DRAG_FLOOR))
            + self.wind * (dt * dt * self.chest.scale.y)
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

    pub fn project(self, head: Vec3, rest: Vec3, hit: f32, side: Option<f32>, point: &mut Vec3) {
        let Some(axis) = rest.try_normalize() else {
            return;
        };
        let length = rest.length();
        let dir = (*point - head).try_normalize().unwrap_or(axis);
        let mut offset = if dir.dot(axis) < CONE_RAD.cos() {
            length * (axis * CONE_RAD.cos() + tangent(axis, dir) * CONE_RAD.sin())
        } else {
            length * dir
        };
        let chest = self.chest;
        let local = chest.rotation.inverse() * (head + offset - chest.translation);
        let scale = chest.scale.y;
        if let Some(side) = side
            && local.x.abs() < 0.16 * scale
            && (-0.21 * scale..0.055 * scale).contains(&local.y)
        {
            let normal = chest.rotation * Vec3::Z * side;
            plane(
                axis,
                length,
                normal,
                0.075 * scale + hit - (head - chest.translation).dot(normal),
                &mut offset,
            );
        }
        plane(
            axis,
            length,
            Vec3::Y,
            self.floor_y + hit - head.y,
            &mut offset,
        );
        *point = head + offset;
    }
}

fn tangent(normal: Vec3, dir: Vec3) -> Vec3 {
    normal
        .cross(dir)
        .cross(normal)
        .try_normalize()
        .unwrap_or_else(|| normal.any_orthonormal_vector())
}

// The length sphere cuts the plane in a circle. On that circle the cone
// bounds the component along the projected rest axis. Keep the nearest
// feasible azimuth, or maximize alignment when the constraints conflict.
fn plane(axis: Vec3, length: f32, normal: Vec3, distance: f32, offset: &mut Vec3) {
    if normal.dot(*offset) >= distance {
        return;
    }
    let h = distance.clamp(-length, length);
    let center = normal * h;
    let radius = (length * length - h * h).max(0.).sqrt();
    let mut radial = tangent(normal, *offset) * radius;
    let required = length * CONE_RAD.cos() - axis.dot(center);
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
    fn limits() -> Limits {
        Limits::sample([
            GlobalTransform::IDENTITY,
            GlobalTransform::from_xyz(0., 0.9, 0.),
            GlobalTransform::from_xyz(0., 1.2, 0.),
        ])
        .unwrap()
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
                let mut next = tail + limits.drift(tail - prev, 0.4, 0.2, DT) + pull;
                limits.project(head, rest, 0.01, None, &mut next);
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
    fn cone_handles_an_antiparallel_tail() {
        let head = Vec3::Y * 2.;
        let mut p = head - Vec3::X;
        limits().project(head, Vec3::X, 0., None, &mut p);
        assert!((p.distance(head) - 1.).abs() < 1e-6);
        assert!((p - head).angle_between(Vec3::X) <= CONE_RAD + 1e-6);
    }

    #[test]
    fn zero_span_is_a_noop() {
        let mut point = Vec3::X;
        limits().project(Vec3::ZERO, Vec3::ZERO, 0., None, &mut point);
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
            l.project(head, p - head, 0., side, &mut p);
            assert!(expected * p.z >= 0.07499);
        }
    }

    #[test]
    fn floor_and_chest_planes_keep_span_and_side() {
        let head = Vec3::new(1., 0.1, 0.);
        let mut p = head - Vec3::Y * 0.2;
        limits().project(head, Vec3::NEG_Y * 0.2, 0.01, None, &mut p);
        assert!((p.y - 0.01).abs() < 1e-6 && (p.distance(head) - 0.2).abs() < 1e-6);
        for side in [-1., 1.] {
            let head = Vec3::new(0., 1.3, 0.1 * side);
            let mut p = Vec3::new(0., 1.1, 0.);
            let rest = p - head;
            let l = limits();
            l.project(head, rest, 0.01, Some(side), &mut p);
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
