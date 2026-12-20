//! Stylized secondary-chain constraints. All lengths are in world metres.
//! Use the VRM humanoid axes, never joint names or simulation inputs.
use super::{clock, contact::Shape};
use bevy::prelude::*;

const CONE_RAD: f32 = 65_f32.to_radians();
const WIND_MPS2: Vec3 = Vec3::new(0.75, -1.2, 0.35);
const DRAG_FLOOR: f32 = 0.08;

#[derive(Clone, Copy)]
pub(super) struct Limits {
    floor_y: f32,
    chest: Transform,
    pub torso: Shape,
}

impl Limits {
    pub fn sample([root, hips, chest]: [GlobalTransform; 3]) -> Option<Self> {
        let chest = clock::basis(chest)?;
        let torso = Shape::segment(hips.translation(), chest.translation, 0.095 * chest.scale.y);
        Some(Self {
            floor_y: root.translation().y,
            chest,
            torso,
        })
    }

    pub fn drift(self, velocity: Vec3, drag: f32, length: f32, dt: f32) -> Vec3 {
        // Limit stored inertia after abrupt direction reversals. The bias
        // is acceleration (m/s^2), separate from authored VRM gravity.
        velocity.clamp_length_max(length * 0.6) * (1. - drag.max(DRAG_FLOOR))
            + WIND_MPS2 * (dt * dt * self.chest.scale.y)
    }

    pub fn project(self, head: Vec3, rest: Vec3, hit: f32, point: &mut Vec3) {
        let length = rest.length();
        let axis = rest / length;
        let dir = (*point - head).try_normalize().unwrap_or(axis);
        if dir.dot(axis) < CONE_RAD.cos() {
            *point = head + length * (axis * CONE_RAD.cos() + tangent(axis, dir) * CONE_RAD.sin());
        }
        let chest = self.chest;
        let local = chest.rotation.inverse() * (*point - chest.translation);
        let scale = chest.scale.y;
        if local.x.abs() < 0.16 * scale && (-0.21 * scale..0.055 * scale).contains(&local.y) {
            let forward = chest.rotation * Vec3::Z;
            let side = if (head - chest.translation).dot(forward) < 0. {
                -forward
            } else {
                forward
            };
            plane(
                head,
                length,
                side,
                0.075 * scale + hit - (head - chest.translation).dot(side),
                point,
            );
        }
        plane(head, length, Vec3::Y, self.floor_y + hit - head.y, point);
    }
}

fn tangent(normal: Vec3, dir: Vec3) -> Vec3 {
    normal
        .cross(dir)
        .cross(normal)
        .try_normalize()
        .unwrap_or_else(|| normal.any_orthonormal_vector())
}

// Intersect the plane with the length sphere. If the plane is unreachable,
// retain length and take the closest available point.
fn plane(head: Vec3, length: f32, normal: Vec3, distance: f32, point: &mut Vec3) {
    let offset = *point - head;
    if normal.dot(offset) < distance {
        let h = distance.clamp(-length, length);
        *point =
            head + normal * h + tangent(normal, offset) * (length * length - h * h).max(0.).sqrt();
    }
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
    fn cone_handles_an_antiparallel_tail() {
        let head = Vec3::Y * 2.;
        let mut p = head - Vec3::X;
        limits().project(head, Vec3::X, 0., &mut p);
        assert!((p.distance(head) - 1.).abs() < 1e-6);
        assert!((p - head).angle_between(Vec3::X) <= CONE_RAD + 1e-6);
    }

    #[test]
    fn floor_and_chest_planes_keep_span_and_side() {
        let head = Vec3::new(1., 0.1, 0.);
        let mut p = head - Vec3::Y * 0.2;
        limits().project(head, Vec3::NEG_Y * 0.2, 0.01, &mut p);
        assert!((p.y - 0.01).abs() < 1e-6 && (p.distance(head) - 0.2).abs() < 1e-6);
        for side in [-1., 1.] {
            let head = Vec3::new(0., 1.3, 0.1 * side);
            let mut p = Vec3::new(0., 1.1, 0.);
            let rest = p - head;
            let l = limits();
            l.project(head, rest, 0.01, &mut p);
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
