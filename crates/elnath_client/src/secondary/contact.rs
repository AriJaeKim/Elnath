//! World-space contact primitives. A zero-length capsule has one sphere center.
use bevy::prelude::*;
use bevy_vrm1::prelude::ColliderShape;

#[derive(Clone, Copy, Debug)]
pub(super) struct Shape {
    a: Vec3,
    b: Vec3,
    radius: f32,
    pub capsule: bool,
}

pub(super) fn scale(t: GlobalTransform) -> (f32, bool) {
    let m = t.affine().matrix3;
    // The largest absolute row sum of MᵀM bounds its largest eigenvalue.
    // This stays tight for orthogonal axes and includes inherited shear.
    let (x, y, z) = (m.x_axis, m.y_axis, m.z_axis);
    let sizes = Vec3::new(x.length_squared(), y.length_squared(), z.length_squared());
    let (xy, xz, yz) = (x.dot(y).abs(), x.dot(z).abs(), y.dot(z).abs());
    let off_diagonal = Vec3::new(xy + xz, xy + yz, xz + yz);
    (
        (sizes + off_diagonal).max_element().sqrt(),
        sizes.max_element().sqrt() - sizes.min_element().sqrt() > 1e-5
            || off_diagonal.max_element() > sizes.max_element() * 1e-5,
    )
}

impl Shape {
    pub fn world(shape: ColliderShape, t: GlobalTransform) -> Self {
        let (a, b, capsule) = match shape {
            ColliderShape::Sphere(s) => (s.offset, s.offset, false),
            ColliderShape::Capsule(c) => (c.offset, c.tail, true),
        };
        Self {
            a: t.transform_point(a.into()),
            b: t.transform_point(b.into()),
            radius: shape.radius() * scale(t).0,
            capsule,
        }
    }

    fn closest_fraction(self, point: Vec3) -> f32 {
        let axis = self.b - self.a;
        let len2 = axis.length_squared();
        if len2 <= 1e-14 {
            0.
        } else {
            ((point - self.a).dot(axis) / len2).clamp(0., 1.)
        }
    }

    fn closest(self, point: Vec3) -> Vec3 {
        self.a.lerp(self.b, self.closest_fraction(point))
    }

    pub fn gap(self, point: Vec3, hit: f32) -> f32 {
        point.distance(self.closest(point)) - self.radius - hit
    }

    fn normal(self, offset: Vec3, prior: Vec3, rest: Vec3) -> Vec3 {
        if let Some(n) = offset.try_normalize() {
            return n;
        }
        let axis = (self.b - self.a).normalize_or_zero();
        let prior = prior - axis * prior.dot(axis);
        if let Some(n) = prior.try_normalize() {
            return n;
        }
        axis.cross(rest).try_normalize().unwrap_or_else(|| {
            if axis == Vec3::ZERO {
                rest.any_orthonormal_vector()
            } else {
                axis.any_orthonormal_vector()
            }
        })
    }

    pub fn push(self, point: &mut Vec3, hit: f32, prior: &mut Vec3, rest: Vec3) -> bool {
        let closest = self.closest(*point);
        let offset = *point - closest;
        if offset.length_squared() >= (self.radius + hit).powi(2) {
            return false;
        }
        *prior = self.normal(offset, *prior, rest);
        *point = closest + *prior * (self.radius + hit);
        true
    }

    // A radial push followed by a length projection can put the point back
    // inside the sphere. Intersect the two spheres at the closest segment
    // point and choose the nearest direction on that circle. For a capsule,
    // subsequent passes refresh the closest point. Impossible spans retain
    // their length and report the remaining penetration.
    pub fn constrain(
        self,
        head: Vec3,
        rest: Vec3,
        point: &mut Vec3,
        hit: f32,
        prior: &mut Vec3,
    ) -> bool {
        let length = rest.length();
        let direction = rest / length;
        if !self.push(point, hit, prior, direction) {
            return false;
        }
        *point = head + (*point - head).try_normalize().unwrap_or(direction) * length;
        let center = self.closest(*point);
        let radius = self.radius + hit;
        if point.distance_squared(center) < radius * radius {
            let distance = center.distance(head);
            if distance > 1e-7 {
                let axis = (center - head) / distance;
                let cosine = ((length * length + distance * distance - radius * radius)
                    / (2. * distance * length))
                    .clamp(-1., 1.);
                let side = axis.cross(*point - head);
                let tangent = if side.length_squared() > 1e-12 * length * length {
                    side.normalize().cross(axis)
                } else {
                    axis.any_orthonormal_vector()
                };
                *point = head + length * (axis * cosine + tangent * (1. - cosine * cosine).sqrt());
            }
        }
        true
    }

    fn relative(self, point: Vec3, hit: f32) -> Self {
        Self {
            a: self.a - point,
            b: self.b - point,
            radius: self.radius + hit,
            ..self
        }
    }

    // Search earlier intervals first, with the moving tail at the origin.
    // A separating endpoint does not rule out a later hit on the shaft.
    fn rotating_contact(
        self,
        end: Self,
        final_shape: Self,
        depth: u8,
        budget: &mut usize,
    ) -> Option<(Vec3, f32)> {
        const EPS_M: f32 = 1e-6;
        *budget = budget.checked_sub(1)?;
        let u = self.closest_fraction(Vec3::ZERO);
        let center = self.a.lerp(self.b, u);
        let gap = center.length() - self.radius;
        if let Some(n) = (-center).try_normalize() {
            let correction = final_shape.a.lerp(final_shape.b, u).dot(n) + final_shape.radius;
            if gap <= EPS_M && correction > EPS_M {
                return Some((n, correction));
            }
            // Both endpoints stay behind this plane throughout the interval.
            if gap >= -EPS_M && end.a.dot(n).max(end.b.dot(n)) + end.radius <= EPS_M {
                return None;
            }
        }
        // For each fixed segment fraction, squared clearance |c|²-r²
        // interpolates linearly minus t(1-t)(|dc|²-dr²). Bound |dc| by
        // the faster endpoint and use each end's minimum clearance.
        let start_sq = center.length_squared() - self.radius * self.radius;
        let end_sq = end.closest(Vec3::ZERO).length_squared() - end.radius * end.radius;
        let travel_sq = self
            .a
            .distance_squared(end.a)
            .max(self.b.distance_squared(end.b));
        if depth == 0 || (start_sq >= 0. && end_sq >= 0. && start_sq + end_sq >= travel_sq) {
            return None;
        }
        let mid = Self {
            a: self.a.lerp(end.a, 0.5),
            b: self.b.lerp(end.b, 0.5),
            radius: (self.radius + end.radius) * 0.5,
            ..self
        };
        self.rotating_contact(mid, final_shape, depth - 1, budget)
            .or_else(|| mid.rotating_contact(end, final_shape, depth - 1, budget))
    }

    // Conservative advancement with a relative speed bound over the step.
    // Each segment point's relative displacement is a convex combination
    // of the two endpoint displacements, including during rotation.
    pub fn sweep(self, old: Self, from: Vec3, to: &mut Vec3, hit: f32, prior: &mut Vec3) -> bool {
        let motion = *to - from;
        let travel = motion
            .distance(self.a - old.a)
            .max(motion.distance(self.b - old.b))
            + (self.radius - old.radius).abs();
        let gap = old.gap(from, hit);
        if travel < 1e-7 || gap > travel || gap < -1e-5 {
            return false;
        }
        if self.capsule && (self.b - self.a).distance_squared(old.b - old.a) > 1e-12 {
            let start = old.relative(from, hit);
            let mut pushed = false;
            // Changing the tail's path can expose a later contact at another
            // fraction. Recheck the corrected sweep before length projection.
            for _ in 0..4 {
                let end = self.relative(*to, hit);
                let mut budget = 128;
                let Some((normal, correction)) = start.rotating_contact(end, end, 22, &mut budget)
                else {
                    break;
                };
                *prior = normal;
                *to += normal * correction;
                pushed = true;
            }
            return pushed;
        }
        let mut t = 0.;
        for _ in 0..16 {
            let shape = Self {
                a: old.a.lerp(self.a, t),
                b: old.b.lerp(self.b, t),
                radius: old.radius + (self.radius - old.radius) * t,
                ..self
            };
            let p = from.lerp(*to, t);
            let fraction = shape.closest_fraction(p);
            let closest = shape.a.lerp(shape.b, fraction);
            let distance = p.distance(closest) - shape.radius - hit;
            if distance <= 1e-6 {
                let Some(normal) = (p - closest).try_normalize() else {
                    return false;
                };
                // Only carry the contacting segment point forward. The far
                // end can swing across this normal while contact separates.
                let witness = self.a.lerp(self.b, fraction);
                let correction = (witness - *to).dot(normal) + self.radius + hit;
                if correction <= 0. {
                    return false;
                }
                *prior = normal;
                *to += normal * correction;
                return true;
            }
            t += distance / travel;
            if t > 1. {
                break;
            }
        }
        false
    }
}

// Two overlapping obstacles can keep undoing one another's projection.
// On the last pass intersect the active boundary circles on the bone's
// length sphere. Only accept a candidate that improves the worst actual gap.
pub(super) fn resolve_overlap(
    shapes: &[Shape],
    head: Vec3,
    rest: Vec3,
    hit: f32,
    point: &mut Vec3,
) {
    if shapes.len() < 2 {
        return;
    }
    let gap = |p| {
        shapes
            .iter()
            .map(|s| s.gap(p, hit))
            .fold(f32::INFINITY, f32::min)
    };
    let start = *point;
    let mut best = gap(start);
    if best >= -1e-5 {
        return;
    }
    let length = rest.length();
    let plane = |s: Shape| {
        let c = s.closest(start) - head;
        let n = c.try_normalize()?;
        let k = (length * length + c.length_squared() - (s.radius + hit).powi(2))
            / (2. * length * c.length());
        (k.abs() <= 1.).then_some((n, k))
    };
    let mut nearest = f32::INFINITY;
    for &a in shapes.iter().filter(|s| s.gap(start, hit) < 0.) {
        let Some((u, x)) = plane(a) else { continue };
        for &b in shapes {
            let Some((v, y)) = plane(b) else { continue };
            let normal = u.cross(v);
            let denom = normal.length_squared();
            if denom < 1e-8 {
                continue;
            }
            let base = (x * v.cross(normal) + y * normal.cross(u)) / denom;
            let h2 = 1. - base.length_squared();
            if h2 < 0. {
                continue;
            }
            let offset = normal * (h2 / denom).sqrt();
            for direction in [base + offset, base - offset] {
                let candidate = head + length * direction.normalize_or_zero();
                let score = gap(candidate).min(0.);
                let distance = candidate.distance_squared(start);
                if score > best || (score >= -1e-6 && best >= -1e-6 && distance < nearest) {
                    best = score;
                    nearest = distance;
                    *point = candidate;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn capsule() -> Shape {
        Shape {
            a: Vec3::NEG_Y,
            b: Vec3::Y,
            radius: 0.25,
            capsule: true,
        }
    }

    #[test]
    fn intersecting_spheres_keep_both_contacts_and_length() {
        let sphere = |x| Shape {
            a: Vec3::new(x, 1., 0.),
            b: Vec3::new(x, 1., 0.),
            radius: 0.6,
            capsule: false,
        };
        let shapes = [sphere(-0.3), sphere(0.3)];
        let mut point = Vec3::Y;
        resolve_overlap(&shapes, Vec3::ZERO, Vec3::Y, 0., &mut point);
        assert!(shapes.iter().all(|s| s.gap(point, 0.) > -1e-5));
        assert!((point.length() - 1.).abs() < 1e-6);
    }

    #[test]
    fn length_projection_cannot_undo_a_radial_push() {
        let sphere = Shape {
            a: Vec3::Y * 1.1,
            b: Vec3::Y * 1.1,
            ..capsule()
        };
        let mut point = Vec3::Y;
        assert!(sphere.constrain(Vec3::ZERO, Vec3::Y, &mut point, 0., &mut Vec3::default()));
        assert!((point.length() - 1.).abs() < 1e-6);
        assert!(sphere.gap(point, 0.) > -1e-6);
    }

    #[test]
    fn clamped_capsule_and_sphere_use_fitted_radii() {
        let c = capsule();
        assert_eq!(c.closest(Vec3::X), Vec3::ZERO);
        assert_eq!(c.closest(Vec3::Y * 2.), Vec3::Y);
        assert_eq!(c.closest(Vec3::NEG_Y * 2.), Vec3::NEG_Y);
        let sphere = Shape::world(
            ColliderShape::Sphere(bevy_vrm1::prelude::Sphere {
                offset: [1., 0., 0.],
                radius: 0.25,
            }),
            GlobalTransform::from_scale(Vec3::new(2., 3., 1.)),
        );
        let mut p = Vec3::X * 2.1;
        assert!(sphere.push(&mut p, 0.25, &mut Vec3::default(), Vec3::Y));
        assert_eq!(p, Vec3::X * 3.);
    }

    #[test]
    fn exact_overlap_and_zero_length_keep_a_stable_normal() {
        let mut n = Vec3::ZERO;
        let mut p = Vec3::ZERO;
        assert!(capsule().push(&mut p, 0., &mut n, Vec3::Y));
        assert!(p.is_finite() && p.y == 0. && (p.length() - 0.25).abs() < 1e-6);
        let sphere = Shape {
            a: Vec3::Y,
            ..capsule()
        };
        p = Vec3::Y;
        let prior = n;
        sphere.push(&mut p, 0., &mut n, Vec3::Y);
        assert_eq!(p, Vec3::Y + prior * 0.25);
    }

    #[test]
    fn inherited_shear_bounds_the_longest_stretch() {
        let t = GlobalTransform::from_scale(Vec3::new(2., 1., 1.)).mul_transform(
            Transform::from_rotation(Quat::from_rotation_z(std::f32::consts::FRAC_PI_4)),
        );
        let (radius, nonuniform) = scale(t);
        assert!(nonuniform && radius >= 2.);
    }

    #[test]
    fn separating_rotating_capsule_leaves_stationary_tail_alone() {
        let old = Shape {
            a: Vec3::ZERO,
            b: Vec3::Y,
            radius: 0.1,
            capsule: true,
        };
        let new = Shape {
            a: Vec3::new(-0.3, 0.1, 0.),
            b: Vec3::new(0.3, 0.9, 0.),
            ..old
        };
        let tail = Vec3::X * 0.1;
        let mut end = tail;
        assert!(!new.sweep(old, tail, &mut end, 0., &mut Vec3::default()));
        assert_eq!(end, tail);
    }

    #[test]
    fn separating_endpoint_does_not_hide_a_rotating_shaft_crossing() {
        let old = Shape {
            a: Vec3::ZERO,
            b: Vec3::Y * 0.5,
            radius: 0.05,
            capsule: true,
        };
        let new = Shape {
            a: Vec3::new(-0.15, -0.5, 0.),
            b: Vec3::new(0.25, -0.2, 0.),
            ..old
        };
        let tail = Vec3::X * 0.05;
        let mut end = tail;
        assert!(new.sweep(old, tail, &mut end, 0., &mut Vec3::default()));
        for step in 0..=100 {
            let t = step as f32 / 100.;
            let shape = Shape {
                a: old.a.lerp(new.a, t),
                b: old.b.lerp(new.b, t),
                ..old
            };
            assert!(shape.gap(tail.lerp(end, t), 0.) >= -1e-5, "crossing at {t}");
        }
    }

    #[test]
    fn swept_tail_and_moving_capsule_cannot_cross_unnoticed() {
        let c = capsule();
        let mut end = Vec3::X;
        assert!(c.sweep(c, Vec3::NEG_X, &mut end, 0., &mut Vec3::default()));
        assert!(end.x <= -0.25);
        let moved = Shape {
            a: c.a + 2. * Vec3::X,
            b: c.b + 2. * Vec3::X,
            ..c
        };
        end = Vec3::X;
        assert!(moved.sweep(c, Vec3::X, &mut end, 0., &mut Vec3::default()));
        assert!(end.x >= 2.25);
    }
}
