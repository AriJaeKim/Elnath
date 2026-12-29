//! World-space contact primitives. A zero-length capsule has one sphere center.
use bevy::prelude::*;
use bevy_vrm1::prelude::ColliderShape;
use std::f32::consts::FRAC_PI_2;

const MAX_INITIAL_OVERLAP_M: f32 = 1e-5;
const SWEEP_EPS_M: f32 = 1e-6;

#[derive(Clone, Copy, Debug, serde::Serialize)]
pub(super) struct Shape {
    pub(super) a: Vec3,
    pub(super) b: Vec3,
    pub(super) radius: f32,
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

    pub(super) fn closest(self, point: Vec3) -> Vec3 {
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

    // A sweep places the endpoint on a contact plane. Normalizing the
    // displacement can take it straight back through that plane. In that
    // case choose the closest point on the plane's circle on the length
    // sphere. A radial hit has no preferred tangent, so clear the shaft.
    pub fn project_sweep(self, head: Vec3, rest: Vec3, point: Vec3, normal: Vec3) -> Vec3 {
        let length = rest.length();
        let offset = point - head;
        let projected = offset.try_normalize().map_or(rest, |v| v * length);
        let distance = normal.dot(offset);
        if normal.dot(projected) >= distance {
            return head + projected;
        }
        if distance >= length {
            return head + normal * length;
        }
        let side = normal.cross(offset);
        let tangent = if side.length_squared() > 1e-12 * length * length {
            side.normalize().cross(normal)
        } else {
            normal
                .cross(self.b - self.a)
                .try_normalize()
                .unwrap_or_else(|| normal.any_orthonormal_vector())
        };
        let radius = (length * length - distance * distance).max(0.).sqrt();
        head + normal * distance + tangent * radius
    }

    // Work in the moving tail's frame. Certify every subinterval, including
    // those after a separating endpoint. Unresolved intervals are unsafe.
    fn path_clear(self, end: Self, depth: u8, budget: &mut usize) -> bool {
        if *budget == 0 {
            return false;
        }
        *budget -= 1;
        let start_center = self.closest(Vec3::ZERO);
        let end_center = end.closest(Vec3::ZERO);
        let start_gap = start_center.length() - self.radius;
        let end_gap = end_center.length() - end.radius;
        if start_gap < -SWEEP_EPS_M || end_gap < -SWEEP_EPS_M {
            return false;
        }
        // A common separating plane at both ends covers all interpolated
        // segment fractions, since the endpoints and radius move linearly.
        if let Some(n) = (-start_center).try_normalize()
            && end.support(n) <= SWEEP_EPS_M
        {
            return true;
        }
        if let Some(n) = (-end_center).try_normalize()
            && self.support(n) <= SWEEP_EPS_M
        {
            return true;
        }
        // For each fixed segment fraction, squared clearance |c|²-r²
        // interpolates linearly minus t(1-t)(|dc|²-dr²). Bound |dc| by
        // the faster endpoint and use each end's minimum clearance.
        let start_sq = start_gap * (start_center.length() + self.radius);
        let end_sq = end_gap * (end_center.length() + end.radius);
        let travel_sq = self
            .a
            .distance_squared(end.a)
            .max(self.b.distance_squared(end.b));
        if start_sq >= 0. && end_sq >= 0. && start_sq + end_sq >= travel_sq {
            return true;
        }
        if depth == 0 {
            return false;
        }
        let mid = Self {
            a: self.a.lerp(end.a, 0.5),
            b: self.b.lerp(end.b, 0.5),
            radius: (self.radius + end.radius) * 0.5,
            ..self
        };
        self.path_clear(mid, depth - 1, budget) && mid.path_clear(end, depth - 1, budget)
    }

    fn support(self, normal: Vec3) -> f32 {
        self.a.dot(normal).max(self.b.dot(normal)) + self.radius
    }

    // The contact fraction can slide the entire length of a tilting shaft.
    // Bracket a safe displacement along the initial contact normal, then
    // reduce it only when the whole corrected path has proven clearance.
    fn rotating_push(self, end: Self, budget: usize) -> Option<Vec3> {
        let normal = (-self.closest(Vec3::ZERO)).try_normalize()?;
        let clear = |trial| {
            let mut remaining = budget;
            self.path_clear(trial, 22, &mut remaining)
        };
        let mut safe = end.support(normal);
        if safe <= SWEEP_EPS_M || clear(end) {
            return None;
        }
        // The upper bound keeps both endpoints behind the initial plane.
        // It remains valid even if every subdivision runs out of budget.
        let mut unsafe_distance = 0.;
        for _ in 0..12 {
            let mid = (unsafe_distance + safe) * 0.5;
            let trial = end.relative(normal * mid, 0.);
            if clear(trial) {
                safe = mid;
            } else {
                unsafe_distance = mid;
            }
        }
        Some(normal * safe)
    }

    // Earliest entry into a linearly translating and resizing sphere.
    // Solve |p + t v|^2 = (r + t dr)^2 in f64. Rationalizing the entry
    // root avoids cancellation near the surface and also covers a == 0.
    fn sphere_push(self, old: Self, from: Vec3, to: Vec3, hit: f32) -> Option<Vec3> {
        let p = from.as_dvec3() - old.a.as_dvec3();
        let end = to.as_dvec3() - self.a.as_dvec3();
        let v = end - p;
        let r = f64::from(old.radius + hit).min(p.length());
        let dr = f64::from(self.radius + hit) - r;
        let a = v.length_squared() - dr * dr;
        let b = p.dot(v) - r * dr;
        let c = (p.length_squared() - r * r).max(0.);
        let disc = b * b - a * c;
        if disc < 0. {
            return None;
        }
        let denom = disc.sqrt() - b;
        let t = if denom > 0. {
            c / denom
        } else if c == 0. && a < 0. {
            0.
        } else {
            return None;
        };
        if !(0. ..=1.).contains(&t) {
            return None;
        }
        let n = (p + t * v)
            .try_normalize()
            .or_else(|| end.try_normalize())
            .unwrap_or(bevy::math::DVec3::X);
        let depth = f64::from(self.radius + hit) - end.dot(n);
        (depth > 0.).then(|| (n * depth).as_vec3())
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
        if travel < 1e-7 || gap > travel || gap < -MAX_INITIAL_OVERLAP_M {
            return false;
        }
        if self.a == self.b && old.a == old.b {
            let Some(push) = self.sphere_push(old, from, *to, hit) else {
                return false;
            };
            *prior = push.normalize_or_zero();
            *to += push;
            return true;
        }
        let fallback = |to: &mut Vec3, prior: &mut Vec3| {
            let mut start = old.relative(from, hit);
            // Treat the admitted residual as touching at t=0. Otherwise the
            // negative clearance keeps the leftmost intervals alive until
            // the search budget runs out. The final radius stays exact.
            start.radius = start.radius.min(start.closest(Vec3::ZERO).length());
            let Some(push) = start.rotating_push(self.relative(*to, hit), 128) else {
                return false;
            };
            *prior = push.normalize();
            *to += push;
            true
        };
        if (self.b - self.a).distance_squared(old.b - old.a) > 1e-12 {
            return fallback(to, prior);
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
                return false;
            }
        }
        // Running out of iterations cannot certify a grazing path.
        fallback(to, prior)
    }
}

// Contact aims past the surface by this much, so float error in the bone
// rotation that follows cannot leave a measurable overlap.
const SPAN_SLACK_M: f32 = 2e-5;
// A span whose head lies in a capsule can score at most SPAN_SLACK_M, give or
// take rounding. Accept half of it so the search can still find that boundary.
const SPAN_ACCEPT_M: f32 = SPAN_SLACK_M * 0.5;
const SWING_MAX_RAD: f32 = 160_f32.to_radians();
// Sideways freedom of a hem span around its authored lean.
pub(super) const HEM_SIDE_RAD: f32 = 20_f32.to_radians();
const SWING_STEPS: u32 = 32;

// Closest distance between two segments (Ericson, 5.1.9).
fn segment_distance(a: Vec3, b: Vec3, c: Vec3, d: Vec3) -> f32 {
    let (u, v, w) = (b - a, d - c, a - c);
    let (uu, vv, uv) = (u.length_squared(), v.length_squared(), u.dot(v));
    let (uw, vw) = (u.dot(w), v.dot(w));
    if uu <= 1e-14 {
        return Shape::segment(c, d, 0.).gap(a, 0.);
    }
    if vv <= 1e-14 {
        return Shape::segment(a, b, 0.).gap(c, 0.);
    }
    let denom = uu * vv - uv * uv;
    let mut s = if denom > 1e-7 * uu * vv {
        ((uv * vw - uw * vv) / denom).clamp(0., 1.)
    } else {
        0.
    };
    let t = (uv * s + vw) / vv;
    let clamped = t.clamp(0., 1.);
    if t != clamped {
        s = ((uv * clamped - uw) / uu).clamp(0., 1.);
    }
    (a + u * s).distance(c + v * clamped)
}

impl Shape {
    // Distance from a span to the capsule's axis, before any radius.
    pub fn axis_gap(self, head: Vec3, tail: Vec3) -> f32 {
        segment_distance(head, tail, self.a, self.b)
    }

    // Clearance of a whole bone span. The head is fixed by the parent bone,
    // so a head already inside the capsule only asks the rest of the span not
    // to go deeper. The tail always has to reach the surface.
    pub fn span_gap(self, head: Vec3, tail: Vec3, hit: f32) -> f32 {
        let radius = self.radius + hit;
        let reach = radius.min(self.gap(head, -self.radius) - SPAN_SLACK_M);
        (self.axis_gap(head, tail) - reach).min(self.gap(tail, hit))
    }
}

pub(super) fn span_gap(shapes: &[Shape], head: Vec3, tail: Vec3, hit: f32) -> f32 {
    shapes
        .iter()
        .map(|s| s.span_gap(head, tail, hit))
        .fold(f32::INFINITY, f32::min)
}

// Bound how far a hem span leaves the plane of `outward` and `up`. A chain
// stands for one strip of a garment and its neighbours hold it sideways, but
// ordinary cones add up joint by joint and let the whole strip whip around.
// `lean` is the authored sideways angle in radians. Turning the span about
// `outward` x `up` later keeps its sideways part, so the bound survives it.
pub(super) fn rein(head: Vec3, lean: f32, [outward, up]: [Vec3; 2], point: &mut Vec3) -> bool {
    let Some(across) = outward.cross(up).try_normalize() else {
        return false;
    };
    let arm = *point - head;
    let length = arm.length();
    // Clamp the angle. Equal steps in sine grow to wide angles near 90 degrees.
    let side = (arm.dot(across) / length.max(1e-7)).clamp(-1., 1.).asin();
    let kept = side.clamp(
        (lean - HEM_SIDE_RAD).max(-FRAC_PI_2),
        (lean + HEM_SIDE_RAD).min(FRAC_PI_2),
    );
    if (side - kept).abs() < 1e-5 {
        return false;
    }
    let (kept, level) = kept.sin_cos();
    let flat = arm.reject_from_normalized(across).try_normalize();
    let flat = flat.unwrap_or(-up) * level;
    *point = head + length * (flat + across * kept);
    true
}

// Swing a rigid span about its head until all of it clears every capsule.
// A point test cannot see a thigh that passes between the two joints, and
// the nearest exit from a raised thigh can be inward. Search the plane of
// `outward` and `up` first, from hanging through outward. A span blown back
// against the body then returns the way it came instead of whipping sideways.
// Straight toward `outward` and along the contact normal are the fallbacks.
// Stateless and bounded, so solver steps and display frames agree.
pub(super) fn swing_clear(
    shapes: &[Shape],
    head: Vec3,
    hit: f32,
    [outward, up]: [Vec3; 2],
    point: &mut Vec3,
) -> bool {
    let arm = *point - head;
    let gap = |angle: f32, axis: Vec3| {
        let tail = head + Quat::from_axis_angle(axis, angle) * arm;
        (span_gap(shapes, head, tail, hit), tail)
    };
    let (start, _) = gap(0., Vec3::X);
    if start >= 0. {
        return false;
    }
    let deepest = shapes
        .iter()
        .min_by(|a, b| {
            a.span_gap(head, *point, hit)
                .total_cmp(&b.span_gap(head, *point, hit))
        })
        .map_or(Vec3::ZERO, |s| *point - s.closest(*point));
    let mut best = (start, *point);
    for axis in [
        outward.cross(up).try_normalize(),
        arm.cross(outward).try_normalize(),
        arm.cross(deepest).try_normalize(),
    ]
    .into_iter()
    .flatten()
    {
        let mut inside = 0.;
        for step in 1..=SWING_STEPS {
            let mut clear = SWING_MAX_RAD * step as f32 / SWING_STEPS as f32;
            let found = gap(clear, axis);
            if found.0 > best.0 {
                best = found;
            }
            if !span_clear(shapes, head, found.1, hit) {
                inside = clear;
                continue;
            }
            for _ in 0..16 {
                let mid = (inside + clear) * 0.5;
                if span_clear(shapes, head, gap(mid, axis).1, hit) {
                    clear = mid;
                } else {
                    inside = mid;
                }
            }
            *point = gap(clear, axis).1;
            return true;
        }
    }
    // No direction clears it. Keep the shallowest pose and report the rest.
    *point = best.1;
    true
}

// A pose the searches may stop at. The tail keeps the full slack, because the
// next span starts there and gives up half of it.
pub(super) fn span_clear(shapes: &[Shape], head: Vec3, tail: Vec3, hit: f32) -> bool {
    shapes
        .iter()
        .all(|s| s.span_gap(head, tail, hit) >= SPAN_ACCEPT_M && s.gap(tail, hit) >= SPAN_SLACK_M)
}

// Nearest pose of a rigid span that satisfies `ok`. Turn it both ways in the
// plane of `outward` and `up` at its own sideways angle first, then at the
// other angles within `freedom` of the authored `lean`. Bisect the edge so the pose follows a moving
// limit instead of stepping along the grid. Leaves `point` alone on failure.
pub(super) fn nearest_pose(
    head: Vec3,
    (lean, freedom): (f32, f32),
    [outward, up]: [Vec3; 2],
    ok: impl Fn(Vec3) -> bool,
    point: &mut Vec3,
) -> bool {
    if ok(*point) {
        return true;
    }
    let arm = *point - head;
    // A midline chain has no outward side. Use the plane it already hangs in.
    let outward = outward
        .try_normalize()
        .or_else(|| arm.reject_from_normalized(up).try_normalize())
        .unwrap_or_else(|| up.any_orthonormal_vector());
    let across = outward.cross(up);
    let length = arm.length();
    let side = (arm.dot(across) / length.max(1e-7)).clamp(-1., 1.).asin();
    let start = arm.dot(outward).atan2(-arm.dot(up));
    let pose = |side: f32, angle: f32| {
        let (across_k, level) = side.sin_cos();
        let (out, down) = angle.sin_cos();
        head + length * (across * across_k + (outward * out - up * down) * level)
    };
    let grid = SWING_MAX_RAD / SWING_STEPS as f32;
    let turns = (std::f32::consts::PI / grid).ceil() as i32;
    let sides = (2. * freedom / grid).ceil() as i32;
    for shift in (0..=sides).flat_map(|k| [k, -k]).skip(1) {
        let side = side + shift as f32 * grid;
        if shift != 0 && ((side - lean).abs() > freedom || side.abs() > FRAC_PI_2) {
            continue;
        }
        for turn in (0..=turns).flat_map(|k| [k, -k]).skip(1) {
            let mut good = start + turn as f32 * grid;
            if !ok(pose(side, good)) {
                continue;
            }
            let mut bad = good - turn.signum() as f32 * grid;
            for _ in 0..if turn == 0 { 0 } else { 16 } {
                let mid = (good + bad) * 0.5;
                if ok(pose(side, mid)) {
                    good = mid;
                } else {
                    bad = mid;
                }
            }
            *point = pose(side, good);
            return true;
        }
    }
    false
}

// Keep an outer hem span on the outward side of the chain spans it covers.
// Work in the plane of `outward` and `up`, where a span's angle runs from
// hanging through outward. The span may lift over an inner chain but never
// drop through it. `gap` is the clearance to keep, and an inner chain that
// already rose past the head limits the lift to SWING_MAX_RAD.
pub(super) fn cover(
    under: &[[Vec3; 2]],
    head: Vec3,
    gap: f32,
    [outward, up]: [Vec3; 2],
    point: &mut Vec3,
) -> bool {
    let Some(axis) = outward.cross(up).try_normalize() else {
        return false;
    };
    let flat = |p: Vec3| Vec2::new((p - head).dot(outward), (head - p).dot(up));
    let angle = |p: Vec2| p.x.atan2(p.y);
    let arm = flat(*point);
    let reach = arm.length() + gap;
    let mut wanted = f32::NEG_INFINITY;
    // `under` lists whole chains from root to tip, one after another.
    for chain in under.chunk_by(|a, b| a[1] == b[0]) {
        let near = |&[a, b]: &[Vec3; 2]| {
            let (a, d) = (flat(a), flat(b) - flat(a));
            let t = (-a.dot(d) / d.length_squared().max(1e-14)).clamp(0., 1.);
            (t, (a + d * t).length())
        };
        let Some((first, start)) = chain
            .iter()
            .map(near)
            .enumerate()
            .min_by(|a, b| a.1.1.total_cmp(&b.1.1))
            .map(|(i, (t, _))| (i, t))
        else {
            continue;
        };
        // The part above the closest point lies behind the head already.
        // Counting it would throw the span straight up.
        for (i, &[a, b]) in chain.iter().enumerate().skip(first) {
            let (a, b) = (flat(a), flat(b));
            let d = b - a;
            let (dd, ad) = (d.length_squared(), a.dot(d));
            if dd < 1e-14 {
                continue;
            }
            // Seen from the head the angle is monotone along a straight span,
            // so its clipped ends and nearest point bound it.
            let root = ad * ad - dd * (a.length_squared() - reach * reach);
            if root < 0. {
                continue;
            }
            let root = root.sqrt();
            let floor = if i == first { start } else { 0. };
            let (from, to) = (((-ad - root) / dd).max(floor), ((-ad + root) / dd).min(1.));
            if from > to {
                continue;
            }
            for t in [from, to, (-ad / dd).clamp(from, to)] {
                let p = a + d * t;
                let distance = p.length();
                if distance > 1e-5 {
                    wanted = wanted.max(angle(p) + (gap / distance).min(1.).asin());
                }
            }
        }
    }
    let lift = wanted.min(SWING_MAX_RAD) - angle(arm);
    if lift <= 1e-5 {
        return false;
    }
    // A positive turn about outward x up carries hanging toward outward.
    *point = head + Quat::from_axis_angle(axis, lift) * (*point - head);
    true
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
    fn sliding_along_a_tilting_shaft_stays_on_the_contact_side() {
        let old = Shape {
            a: Vec3::ZERO,
            b: Vec3::Y * 0.4,
            radius: 0.02,
            capsule: true,
        };
        let new = Shape {
            a: Vec3::new(-0.13, 0.09, 0.),
            b: Vec3::new(-0.02, 0.475, 0.),
            ..old
        };
        let tail = Vec3::new(-0.02, 0.13, 0.);
        let mut end = tail;
        assert!(new.sweep(old, tail, &mut end, 0., &mut Vec3::default()));
        check_path(old, new, tail, end, 0.);
    }

    #[test]
    fn randomized_rigid_capsule_sweeps_keep_the_path_clear() {
        // Repeatable planar and 3D motions, independent of simulation RNG.
        let mut state = 0x5eed_u32;
        let mut sample = || {
            state = state.wrapping_mul(1664525).wrapping_add(1013904223);
            (state >> 8) as f32 / 16777216.
        };
        for i in 0..20_000 {
            let z = if i % 2 == 0 { 0. } else { 1. };
            let old = Shape {
                a: Vec3::ZERO,
                b: Vec3::Y * (0.1 + 0.5 * sample()),
                radius: 0.005 + 0.05 * sample(),
                capsule: true,
            };
            let a = 0.3 * Vec3::new(sample() - 0.5, sample() - 0.5, z * (sample() - 0.5));
            let rotation = Quat::from_rotation_z(3. * (sample() - 0.5))
                * Quat::from_rotation_x(z * (sample() - 0.5));
            let new = Shape {
                a,
                b: a + rotation * old.b,
                ..old
            };
            let hit = sample() * 0.01;
            let gap = match i % 3 {
                0 => -2e-6,
                1 => 0.,
                _ => sample() * 0.1,
            };
            let from = old.b * sample() - Vec3::X * (old.radius + hit + gap);
            let mut end =
                from + Vec3::new(sample() - 0.5, sample() - 0.5, z * (sample() - 0.5)) * 0.2;
            new.sweep(old, from, &mut end, hit, &mut Vec3::default());
            check_path(old, new, from, end, hit);
        }
    }

    #[test]
    fn separating_endpoint_does_not_hide_a_rotating_shaft_crossing() {
        check_rotating_crossing(0., false);
    }

    #[test]
    fn exhausted_subdivision_keeps_a_safe_contact_plane() {
        check_rotating_crossing(0., true);
    }

    #[test]
    fn separating_micro_overlap_does_not_hide_a_rotating_shaft_crossing() {
        for overlap in [2e-6, 5e-6, 9.99e-6] {
            check_rotating_crossing(overlap, false);
        }
    }

    fn check_rotating_crossing(overlap: f32, exhaust_budget: bool) {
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
        let tail = Vec3::X * (0.05 - overlap);
        let mut end = tail;
        if exhaust_budget {
            // One visit checks the endpoints but cannot visit either half.
            end += old
                .relative(tail, 0.)
                .rotating_push(new.relative(tail, 0.), 1)
                .unwrap();
        } else {
            assert!(new.sweep(old, tail, &mut end, 0., &mut Vec3::default()));
        }
        check_path(old, new, tail, end, 0.);
    }

    fn check_path(old: Shape, new: Shape, tail: Vec3, end: Vec3, hit: f32) {
        for step in 0..=100 {
            let t = step as f32 / 100.;
            let shape = Shape {
                a: old.a.lerp(new.a, t),
                b: old.b.lerp(new.b, t),
                ..old
            };
            let gap = shape.gap(tail.lerp(end, t), hit);
            assert!(
                gap >= -1e-5,
                "gap {gap} at {t}: {old:?} -> {new:?}, {tail:?} -> {end:?}"
            );
        }
    }

    #[test]
    fn grazing_sphere_and_capsule_crossing_with_clear_endpoints() {
        let start = Vec3::new(-0.050, 0.039, 0.);
        for axis in [Vec3::ZERO, Vec3::Z * 0.1] {
            let shape = Shape::segment(-axis, axis, 0.040);
            let mut end = Vec3::new(0.050, 0.039, 0.);
            assert!(shape.gap(start, 0.001) > 0. && shape.gap(end, 0.001) > 0.);
            assert!(shape.sweep(shape, start, &mut end, 0.001, &mut Vec3::default()));
            check_path(shape, shape, start, end, 0.001);
            assert!(shape.relative(start, 0.001).path_clear(
                shape.relative(end, 0.001),
                22,
                &mut 128
            ));
        }
    }

    #[test]
    fn sphere_toi_handles_motion_growth_and_separation() {
        let old = Shape::segment(Vec3::ZERO, Vec3::ZERO, 0.01);
        let new = Shape::segment(Vec3::X * 0.02, Vec3::X * 0.02, 0.03);
        let mut p = Vec3::X * 0.04;
        assert!(new.sweep(old, p, &mut p, 0., &mut Vec3::default()));
        assert!(p.abs_diff_eq(Vec3::X * 0.05, 1e-6));
        let mut end = Vec3::X;
        assert!(!old.sweep(old, Vec3::X * 0.01, &mut end, 0., &mut Vec3::default()));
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

    #[test]
    fn clear_tips_do_not_certify_the_span() {
        let s = capsule();
        let hit = 0.0625;
        for (z, expected, clear) in [
            (0.25, -0.0625, false),
            (0.3125, 0.0, false),
            (0.375, 0.0625, true),
        ] {
            let a = Vec3::new(-1.0, 0.0, z);
            let b = Vec3::new(1.0, 0.0, z);
            for (head, tail) in [(a, b), (b, a)] {
                assert!(s.gap(head, hit) > 0.68);
                assert!(s.gap(tail, hit) > 0.68);
                assert!((s.axis_gap(head, tail) - z).abs() <= 1e-6);
                assert!((s.span_gap(head, tail, hit) - expected).abs() <= 1e-6);
                assert!((span_gap(&[s], head, tail, hit) - expected).abs() <= 1e-6);
                assert_eq!(span_clear(&[s], head, tail, hit), clear);
            }
        }
    }
}

// Regional surface samples are actual skinned peak vertices. They use the same
// bind matrices, weights and primitive-local morph targets as Silk.
use super::{clock::Anchor, corrective::*, region::Cage};
use bevy::mesh::{
    VertexAttributeValues,
    morph::{MeshMorphWeights, MorphWeights},
    skinning::{SkinnedMesh, SkinnedMeshInverseBindposes},
};

#[derive(bevy::ecs::system::SystemParam)]
pub(super) struct Morphs<'w, 's> {
    meshes: Query<'w, 's, &'static MeshMorphWeights>,
    sources: Query<'w, 's, &'static MorphWeights>,
}

impl Morphs<'_, '_> {
    fn weights(&self, part: Entity) -> &[f32] {
        match self.meshes.get(part) {
            Ok(MeshMorphWeights::Value { weights }) => weights,
            Ok(MeshMorphWeights::Reference(e)) => self
                .sources
                .get(*e)
                .map(MorphWeights::weights)
                .unwrap_or_default(),
            Err(_) => &[],
        }
    }
}

#[derive(Default)]
pub(super) struct Site {
    rest: Vec3,
    morph: Option<(Entity, Vec<Vec3>)>,
    joints: Vec<(Entity, Mat4, f32)>,
    pub weights: Vec<(Vec4, f32)>,
}

// Compact radial basis with a compensating ring. Its integral over the
// support disk vanishes: integral_0^1 (1-x)^2 (1-4x) dx = 0.
pub(super) fn kernel(distance_squared: f32) -> f32 {
    let x = (distance_squared / 0.06_f32.powi(2)).min(1.);
    (1. - x).powi(2) * (1. - 4. * x)
}

impl Site {
    pub fn bind(
        world: &World,
        part: Entity,
        index: usize,
        p: Vec3,
        weights: Vec<(Vec4, f32)>,
    ) -> Option<Self> {
        let skin = world.get::<SkinnedMesh>(part)?;
        let mesh = world
            .resource::<Assets<Mesh>>()
            .get(&world.get::<Mesh3d>(part)?.0)?;
        let VertexAttributeValues::Uint16x4(ids) =
            mesh.try_attribute(Mesh::ATTRIBUTE_JOINT_INDEX).ok()?
        else {
            return None;
        };
        let VertexAttributeValues::Float32x4(ws) =
            mesh.try_attribute(Mesh::ATTRIBUTE_JOINT_WEIGHT).ok()?
        else {
            return None;
        };
        let binds = world
            .get_resource::<Assets<SkinnedMeshInverseBindposes>>()?
            .get(&skin.inverse_bindposes)?;
        let mut joints = Vec::new();
        for (&id, &w) in ids.get(index)?.iter().zip(ws.get(index)?) {
            if w == 0. {
                continue;
            }
            let i = id as usize;
            joints.push((*skin.joints.get(i)?, *binds.get(i)?, w));
        }
        // Bevy stores one contiguous row of vertices per target. Keep only
        // this site's column, including zero entries to preserve weight indices.
        let morph = if let Ok(targets) = mesh.try_morph_targets() {
            if !targets.len().is_multiple_of(ids.len()) {
                return None;
            }
            Some((
                part,
                targets
                    .chunks_exact(ids.len())
                    .map(|row| row[index].position)
                    .collect(),
            ))
        } else {
            None
        };
        (!joints.is_empty()).then_some(Self {
            rest: p,
            morph,
            joints,
            weights,
        })
    }

    pub fn sample(
        &self,
        globals: &Query<&GlobalTransform>,
        morphs: &Morphs,
    ) -> Option<(Transform, Vec3)> {
        let mut shift = Vec3::ZERO;
        if let Some((part, targets)) = &self.morph {
            for (&delta, &weight) in targets.iter().zip(morphs.weights(*part)) {
                if weight != 0. {
                    shift += delta * weight;
                }
            }
        }
        let mut p = Vec3::ZERO;
        let mut world_shift = Vec3::ZERO;
        for &(id, bind, w) in &self.joints {
            let joint = globals.get(id).ok()?;
            p += joint.transform_point(bind.transform_point3(self.rest + shift)) * w;
            if shift != Vec3::ZERO {
                world_shift += joint
                    .affine()
                    .transform_vector3(bind.transform_vector3(shift))
                    * w;
            }
        }
        Some((Transform::from_translation(p), world_shift))
    }

    pub(super) fn delta(&self, cages: &[Cage], surface: &Surface) -> Vec3 {
        self.weights
            .iter()
            .map(|&(w, k)| {
                let i = w.x as usize;
                let x = cages[i].u;
                let blend = if surface.active[i] { 1. - k.abs() } else { 1. };
                w.y * (x[4].lerp(x[5], w.z).lerp(x[6].lerp(x[7], w.z), w.w) * blend
                    + surface.offsets[i] * k)
            })
            .sum()
    }
}

#[derive(Clone, Copy)]
pub(super) struct Body<const N: usize = 10> {
    pub hips: Transform,
    pub shapes: [Shape; N],
    pub active: usize,
}

impl Shape {
    pub(super) fn segment(a: Vec3, b: Vec3, radius: f32) -> Self {
        Self {
            a,
            b,
            radius,
            capsule: a != b,
        }
    }

    // Cheap rejection before invoking the rotating shaft sweep.
    pub(super) fn resolve(self, old: Self, from: Vec3, p: &mut Vec3, r: f32) -> bool {
        let lo = self.a.min(self.b).min(old.a).min(old.b);
        let hi = self.a.max(self.b).max(old.a).max(old.b);
        let pad = Vec3::splat(self.radius.max(old.radius) + r);
        if from.min(*p).cmpgt(hi + pad).any() || from.max(*p).cmplt(lo - pad).any() {
            return false;
        }
        let mut n = Vec3::ZERO;
        let swept = self.sweep(old, from, p, r, &mut n);
        self.push(p, r, &mut n, Vec3::Z) || swept
    }
}

impl Body {
    pub fn new(a: &[Anchor]) -> Self {
        let s = a[2].pose.scale.y;
        let mut shapes = [Shape::segment(Vec3::ZERO, Vec3::ZERO, 0.); 10];
        for side in 0..2 {
            let joint = |i: usize| a[9 + side * SIDE + i].pose;
            let hand = joint(HAND);
            let wrist = hand.translation;
            let palm =
                wrist + hand.rotation * Vec3::X * (if side == 0 { 0.052 } else { -0.052 }) * s;
            let elbow = joint(ELBOW).translation;
            let thigh = joint(THIGH).translation;
            let knee = joint(SHIN).translation;
            shapes[side * 4] = Shape::segment(wrist, palm, 0.034 * s);
            shapes[side * 4 + 1] = Shape::segment(elbow, wrist, 0.031 * s);
            shapes[side * 4 + 2] = Shape::segment(thigh.lerp(knee, 0.08), knee, 0.065 * s);
            shapes[side * 4 + 3] = Shape::segment(
                knee.lerp(joint(FOOT).translation, 0.16),
                joint(FOOT).translation,
                0.048 * s,
            );
        }
        shapes[8] = Shape::segment(a[2].pose.translation, a[8].pose.translation, 0.112 * s);
        shapes[9] = Shape::segment(a[8].pose.translation, a[0].pose.translation, 0.105 * s);
        Self {
            shapes,
            active: shapes.len(),
            hips: a[2].pose,
        }
    }

    // A finite patch extends beyond its centre toward the inner knee
    // and the underside of the abdomen. Chest tools touch the skin itself.
    fn site_radius(&self, i: usize) -> f32 {
        self.hips.scale.y
            * match i {
                4..=7 => 0.049,
                8 => 0.02,
                _ => 0.,
            }
    }

    fn inner_distance(&self) -> f32 {
        0.04 * self.hips.scale.y
    }

    pub fn gap(&self, points: &[Vec3; 9]) -> f32 {
        let mut gap = points[4].distance(points[5]) - self.inner_distance();
        for (i, &p) in points.iter().enumerate() {
            for &(j, _) in pairs(i) {
                gap = gap.min(self.shapes[j].gap(p, self.site_radius(i)));
            }
        }
        gap
    }
}

impl<const N: usize> Body<N> {
    pub fn transport(&mut self, to: Transform) -> impl Fn(Vec3) -> Vec3 + use<N> {
        let rotation = to.rotation * self.hips.rotation.inverse();
        let origin = self.hips.translation;
        let map = move |v| to.translation + rotation * (v - origin);
        for s in &mut self.shapes {
            s.a = map(s.a);
            s.b = map(s.b);
        }
        self.hips = to;
        map
    }
}

#[derive(Default, Clone, Copy, serde::Serialize)]
pub(super) struct Stats {
    // palm, forearm, crate, inner pair, thigh/abdomen, calf/thigh
    pub hits: [u32; 6],
    pub residual_mm: f32,
    pub over_limit: bool,
    pub unverified_sweeps: u32,
    pub controlled: Option<Shape>,
    #[serde(skip)]
    pub body: Option<Body>,
}

#[derive(Default)]
pub(super) struct Surface {
    pub offsets: [Vec3; 9],
    pub active: [bool; 9],
    pub stats: Stats,
    previous: Option<([Vec3; 9], Body, Option<Shape>)>,
}

fn pairs(i: usize) -> &'static [(usize, usize)] {
    match i {
        0 | 1 => &[(0, 0), (4, 0), (1, 1), (5, 1)],
        4 | 6 => &[(3, 5)],
        5 | 7 => &[(7, 5)],
        8 => &[(2, 4), (6, 4)],
        _ => &[],
    }
}

const CLEARANCE: f32 = 0.001;

impl Surface {
    pub fn step(
        &mut self,
        cages: &mut [Cage],
        a: &[Anchor],
        sites: &[Site],
        body: Body,
        frame: u64,
        enabled: bool,
    ) {
        self.offsets.fill(Vec3::ZERO);
        self.active.fill(false);
        let base: [Vec3; 9] = std::array::from_fn(|i| a[21 + i].pose.translation);
        let mut points = std::array::from_fn(|i| base[i] + sites[i].delta(cages, self));
        let initial = points;
        // Repeatable tracked kinematic probes, independent of skeleton length.
        // Their targets follow the animated surface, never the solved offset.
        let tool = match frame {
            660..=699 => Some((0, 660, 0.034, 0.)),
            700..=739 => Some((1, 700, 0.031, 0.045)),
            740..=779 => Some((2, 740, 0.05, 0.08)),
            _ => None,
        }
        .map(|(kind, start, radius, half)| {
            let n = a[0].pose.rotation * Vec3::Z;
            let scale = a[0].pose.scale.y;
            let radius = radius * scale;
            let axis = a[0].pose.rotation * Vec3::Y * (half * scale);
            let depth = (0.03 * crate::motion_qa::hold(frame, start, start + 40) - 0.02) * scale;
            let p = base[0] + n * (radius + CLEARANCE - depth);
            let shape = Shape::segment(p - axis, p + axis, radius);
            self.stats.controlled = Some(shape);
            (kind, shape)
        });
        let (mut prev, mut old, mut old_tool) = self.previous.unwrap_or((points, body, None));
        if self.previous.is_some() {
            let map = old.transport(body.hips);
            prev = prev.map(&map);
            if let Some(s) = &mut old_tool {
                s.a = map(s.a);
                s.b = map(s.b);
            }
        }
        let hit = |i| body.site_radius(i) + CLEARANCE;
        let sep = body.inner_distance() + CLEARANCE;
        // The calf and opposite thigh can both constrain one medial point.
        // Iterate the coupled pair until the remaining change is submicron.
        for _ in 0..10 {
            let before = points;
            for (i, p) in points.iter_mut().enumerate() {
                for &(j, kind) in pairs(i) {
                    if body.shapes[j].resolve(old.shapes[j], prev[i], p, hit(i)) {
                        self.stats.hits[kind] += 1;
                    }
                }
                if i == 0
                    && let Some((kind, shape)) = tool
                    && shape.resolve(old_tool.unwrap_or(shape), prev[i], p, CLEARANCE)
                {
                    self.stats.hits[kind] += 1;
                }
            }
            // Equal masses, so apply half the relative correction to each side.
            let sphere = |p| Shape::segment(p, p, sep);
            let mut p = points[4];
            if sphere(points[5]).resolve(sphere(prev[5]), prev[4], &mut p, 0.) {
                let change = (p - points[4]) * 0.5;
                points[4] += change;
                points[5] -= change;
                self.stats.hits[3] += 1;
            }
            if !enabled {
                points = initial;
                break;
            }
            for i in 0..9 {
                if points[i] == initial[i] {
                    continue;
                }
                let Some(&(w, _)) = sites[i].weights.iter().find(|(w, _)| w.x as usize == i) else {
                    continue;
                };
                let diff = points[i] - base[i] - sites[i].delta(cages, self);
                if diff.length_squared() < 1e-14 {
                    continue;
                }
                if !self.active[i] {
                    cages[i].indent(&a[i], diff * 0.125, w.z, w.w);
                    self.active[i] = true;
                }
                let actual = base[i] + sites[i].delta(cages, self);
                let requested = self.offsets[i] + (points[i] - actual) / w.y;
                self.offsets[i] = cages[i].clamp(&a[i], requested);
            }
            for i in 0..9 {
                points[i] = base[i] + sites[i].delta(cages, self);
            }
            if points
                .iter()
                .zip(before)
                .all(|(p, q)| p.distance_squared(q) < 1e-12)
            {
                break;
            }
        }
        // Independently certify the final path after blending, redistribution
        // and travel projection. Exclude the clearance margin in this check.
        let mut certify = |start: Shape, end: Shape| {
            let mut budget = 128;
            if !start.path_clear(end, 22, &mut budget) {
                self.stats.unverified_sweeps += 1;
            }
        };
        if self.previous.is_some() {
            for i in 0..9 {
                for &(j, _) in pairs(i) {
                    certify(
                        old.shapes[j].relative(prev[i], old.site_radius(i)),
                        body.shapes[j].relative(points[i], body.site_radius(i)),
                    );
                }
            }
            certify(
                Shape::segment(prev[5], prev[5], old.inner_distance()).relative(prev[4], 0.),
                Shape::segment(points[5], points[5], body.inner_distance()).relative(points[4], 0.),
            );
            if let (Some(before), Some((_, shape))) = (old_tool, tool) {
                certify(before.relative(prev[0], 0.), shape.relative(points[0], 0.));
            }
        }
        self.stats.body = Some(body);
        let mut gap = body.gap(&points) - CLEARANCE;
        if let Some((_, shape)) = tool {
            gap = gap.min(shape.gap(points[0], CLEARANCE));
        }
        self.stats.residual_mm = self.stats.residual_mm.max(-gap * 1000.);
        self.stats.over_limit |= gap < -0.00001;
        self.previous = Some((points, body, tool.map(|x| x.1)));
    }
}

#[cfg(test)]
mod surface_tests {
    use super::*;
    use crate::secondary::region::tests::sample;

    #[test]
    fn chest_site_morphs_before_skinning_and_tracks_live_weights() {
        use bevy::{
            asset::RenderAssetUsages,
            ecs::system::SystemState,
            mesh::{PrimitiveTopology, morph::MorphAttributes},
        };
        let mut world = World::new();
        world.init_resource::<Assets<Mesh>>();
        world.init_resource::<Assets<SkinnedMeshInverseBindposes>>();
        let rest = Vec3::new(0.1, 1.2, 0.15);
        let mut mesh = Mesh::new(
            PrimitiveTopology::TriangleList,
            RenderAssetUsages::default(),
        )
        .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, vec![rest.to_array(); 3])
        .with_inserted_attribute(
            Mesh::ATTRIBUTE_JOINT_INDEX,
            VertexAttributeValues::Uint16x4(vec![[0; 4]; 3]),
        )
        .with_inserted_attribute(Mesh::ATTRIBUTE_JOINT_WEIGHT, vec![[1_f32, 0., 0., 0.]; 3]);
        let mut targets = vec![MorphAttributes::default(); 6];
        // Vertex one, second target. The first target must keep its slot.
        targets[4].position = Vec3::Z * 0.020;
        mesh.set_morph_targets(targets);
        let handle = world.resource_mut::<Assets<Mesh>>().add(mesh);
        let rotation = Quat::from_rotation_y(0.8);
        let joint = world
            .spawn(GlobalTransform::from(
                Transform::from_xyz(4., 1., 2.).with_rotation(rotation),
            ))
            .id();
        let inverse = Mat4::from_translation(Vec3::NEG_Y);
        let skin = SkinnedMesh {
            joints: vec![joint],
            inverse_bindposes: world
                .resource_mut::<Assets<SkinnedMeshInverseBindposes>>()
                .add(SkinnedMeshInverseBindposes::from(vec![inverse])),
        };
        let source = world
            .spawn(MorphWeights::new(vec![0., 0.], Some(handle.clone())).unwrap())
            .id();
        let part = world
            .spawn((Mesh3d(handle), skin, MeshMorphWeights::Reference(source)))
            .id();
        let site = Site::bind(&world, part, 1, rest, vec![(Vec4::Y, 1.)]).unwrap();
        let mut state: SystemState<(Query<&GlobalTransform>, Morphs)> =
            SystemState::new(&mut world);
        let mut read = |world: &mut World| {
            let (globals, morphs) = state.get_mut(world).unwrap();
            site.sample(&globals, &morphs).unwrap()
        };
        let base = read(&mut world).0.translation;
        world.get_mut::<MorphWeights>(source).unwrap().weights_mut()[1] = 1.;
        let (posed, shift) = read(&mut world);
        let outward = rotation * Vec3::Z * 0.020;
        assert!((posed.translation - base).abs_diff_eq(outward, 1e-6));
        assert!(shift.abs_diff_eq(outward, 1e-6));
        world.entity_mut(part).insert(MeshMorphWeights::Value {
            weights: vec![1., 0.5],
        });
        assert!((read(&mut world).0.translation - base).abs_diff_eq(outward * 0.5, 1e-6));
    }

    #[test]
    fn controlled_press_moves_only_one_patch_and_flags_impossible_reach() {
        let mut anchors: Vec<Anchor> = (0..30).map(|_| Anchor::default()).collect();
        for i in 0..9 {
            anchors[21 + i].pose.translation.x = i as f32;
        }
        let sites: Vec<Site> = (0..9)
            .map(|i| Site {
                weights: vec![(Vec4::new(i as f32, 1., 0.3, 0.4), 1.)],
                ..default()
            })
            .collect();
        let mut cages: Vec<_> = (0..9)
            .map(|_| Cage::new(sample(), Entity::PLACEHOLDER))
            .collect();
        let far = Vec3::splat(10.);
        let mut body = Body {
            hips: default(),
            shapes: [Shape::segment(far, far, 0.01); 10],
            active: 10,
        };
        let mut surface = Surface::default();
        for scale in [0.8, 1.2] {
            anchors[0].pose.scale = Vec3::splat(scale);
            let mut trial = Surface::default();
            trial.step(&mut cages, &anchors, &sites, body, 720, false);
            let Shape { a, b, radius, .. } = trial.stats.controlled.unwrap();
            let center = (a + b) * 0.5;
            assert!((radius - 0.031 * scale).abs() < 1e-7);
            assert!((center.z - radius - CLEARANCE + 0.01 * scale).abs() < 1e-7);
        }
        anchors[0].pose.scale = Vec3::ONE;
        surface.step(&mut cages, &anchors, &sites, body, 680, false);
        assert!(surface.stats.residual_mm > 9.99 && surface.offsets == [Vec3::ZERO; 9]);
        surface = Surface::default();
        for f in 660..=680 {
            surface.step(&mut cages, &anchors, &sites, body, f, true);
        }
        assert!(surface.stats.residual_mm < 0.01);
        assert!(sites[0].delta(&cages, &surface).z < -0.00999);
        assert_eq!(sites[1].delta(&cages, &surface), Vec3::ZERO);
        body.shapes[0] = Shape::segment(Vec3::Z * 0.02, Vec3::Z * 0.02, 0.07);
        surface.step(&mut cages, &anchors, &sites, body, 0, true);
        assert!(surface.stats.over_limit);
    }

    #[test]
    fn squat_pairs_split_mass_and_clear_skin_probes() {
        let mut anchors: Vec<Anchor> = (0..30).map(|_| Anchor::default()).collect();
        let mut points: [Vec3; 9] = std::array::from_fn(|i| Vec3::X * i as f32);
        points[4] = Vec3::X * 0.018;
        points[5] = Vec3::NEG_X * 0.018;
        for (a, p) in anchors[21..].iter_mut().zip(points) {
            a.pose.translation = p;
        }
        let sites: Vec<_> = (0..9)
            .map(|i| Site {
                weights: vec![(Vec4::new(i as f32, 1., 0.5, 0.5), 1.)],
                ..default()
            })
            .collect();
        let mut cages: Vec<_> = (0..9)
            .map(|_| Cage::new(sample(), Entity::PLACEHOLDER))
            .collect();
        let far = Vec3::Y * 4.;
        let mut body = Body {
            hips: default(),
            shapes: [Shape::segment(far, far, 0.01); 10],
            active: 10,
        };
        for (id, site, d, radius) in [(2, 8, 0.081, 0.065), (3, 6, 0.095, 0.048)] {
            let p = points[site] + Vec3::Z * d;
            body.shapes[id] = Shape::segment(p, p, radius);
        }
        assert!(body.gap(&points) < 0.);
        let mut s = Surface::default();
        s.step(&mut cages, &anchors, &sites, body, 0, true);
        assert!(s.stats.hits[3..].iter().all(|k| *k > 0));
        assert_eq!(s.offsets[4], -s.offsets[5]);
        assert!(s.stats.residual_mm < 0.01);
        for i in 0..9 {
            points[i] += sites[i].delta(&cages, &s);
        }
        assert!(body.gap(&points) > 0.00099);
    }

    #[test]
    fn swept_surface_rejects_a_fast_crossing_with_clear_endpoints() {
        let limb = |x| Shape::segment(Vec3::new(x, -0.1, 0.), Vec3::new(x, 0.1, 0.), 0.02);
        let mut p = Vec3::ZERO;
        assert!(limb(0.06).resolve(limb(-0.06), p, &mut p, CLEARANCE));
        assert!(p.x >= 0.08099);
    }

    #[test]
    fn a_covering_span_ignores_the_inner_chain_above_its_head() {
        // The inner chain leans over the head, then hangs just behind it.
        let under = [
            [Vec3::new(0., 0.1, 0.004), Vec3::new(0., -0.003, -0.005)],
            [Vec3::new(0., -0.003, -0.005), Vec3::new(0., -0.1, -0.003)],
        ];
        let aim = [Vec3::Z, Vec3::Y];
        let mut p = Vec3::new(0., -0.1, -0.02);
        assert!(cover(&under, Vec3::ZERO, 0.004, aim, &mut p));
        assert!((p.length() - 0.02_f32.hypot(0.1)).abs() < 1e-6);
        assert!(p.angle_between(Vec3::NEG_Y) < 0.1, "{p}");
        assert!(p.z >= 0.);
        assert!(!cover(&under, Vec3::ZERO, 0.004, aim, &mut p));
    }

    #[test]
    fn a_hem_span_keeps_its_length_and_sideways_bound() {
        let aim = [Vec3::Z, Vec3::Y];
        for start in [Vec3::X, Vec3::NEG_X, Vec3::new(0.6, -0.6, 0.3)] {
            let mut p = start;
            assert!(rein(Vec3::ZERO, 0., aim, &mut p));
            assert!((p.length() - start.length()).abs() < 1e-6);
            assert!(p.x.abs() <= p.length() * HEM_SIDE_RAD.sin() + 1e-6);
            assert!(!rein(Vec3::ZERO, 0., aim, &mut p));
        }
    }

    #[test]
    fn a_40_degree_lean_swings_sideways_by_at_most_20_degrees() {
        let aim = [Vec3::Z, Vec3::Y];
        let across = aim[0].cross(aim[1]);
        for lean in [40_f32, -40.] {
            for step in -90..=90 {
                let (sin, cos) = (step as f32).to_radians().sin_cos();
                let mut p = across * sin + Vec3::new(0., -0.8, 0.6) * cos;
                rein(Vec3::ZERO, lean.to_radians(), aim, &mut p);
                let side = p.dot(across).clamp(-1., 1.).asin().to_degrees();
                assert!((p.length() - 1.).abs() < 1e-6);
                assert!((side - lean).abs() <= 20.001, "{step} from {lean}: {side}");
                let wanted = (step as f32).clamp(lean - 20., lean + 20.);
                assert!((side - wanted).abs() < 0.05, "{step} from {lean}: {side}");
            }
        }
    }

    // The head rides from just outside the surface to well inside it. The span
    // has to lie along the surface there, which a coarse grid only brackets.
    #[test]
    fn a_head_at_the_surface_swings_smoothly_between_grid_steps() {
        let thigh = [Shape::segment(
            Vec3::new(-0.3, 0., 0.),
            Vec3::new(0.3, 0., 0.),
            0.08,
        )];
        let (hit, grid) = (0.008, (SWING_MAX_RAD / SWING_STEPS as f32).to_degrees());
        let mut last: Option<f32> = None;
        let mut off_grid = 0;
        for step in 0..=400 {
            // Slide the head around the capsule and through its surface.
            let k = step as f32 / 400.;
            let radius = 0.0881 - 0.0004 * k;
            let around = (60. + 20. * k).to_radians();
            let head = radius * Vec3::new(0., around.cos(), around.sin());
            let mut p = head + Vec3::NEG_Y * 0.1;
            assert!(swing_clear(&thigh, head, hit, [Vec3::Z, Vec3::Y], &mut p));
            assert!((p.distance(head) - 0.1).abs() < 1e-6);
            assert!(span_gap(&thigh, head, p, hit) >= 0.);
            let angle = (p - head).angle_between(Vec3::NEG_Y).to_degrees();
            if let Some(last) = last {
                assert!((angle - last).abs() < 1., "{step}: {last} to {angle}");
            }
            let off = (angle / grid).fract();
            off_grid += usize::from((0.02..0.98).contains(&off));
            last = Some(angle);
        }
        assert!(off_grid > 300, "only {off_grid} poses left the grid");
    }
}
