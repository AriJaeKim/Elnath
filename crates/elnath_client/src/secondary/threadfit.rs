//! Capsule clearance for the actual triangle interiors, including sewn edges.
use super::{
    clock::Anchor,
    contact::{self, Shape},
    corrective::{SHIN, SIDE, THIGH},
};
use bevy::prelude::*;

// Garment envelope at unit hip scale, shared by the panels and spring chains.
const THIGH_M: f32 = 0.094;
const PELVIS_M: f32 = 0.126;
const PELVIS_HALF_M: f32 = 0.064;

pub(super) fn thigh(hip: Vec3, knee: Vec3, scale: f32) -> Shape {
    Shape::segment(hip, knee, THIGH_M * scale)
}

pub(super) fn pelvis(hips: Transform) -> Shape {
    let scale = hips.scale.y;
    let across = hips.rotation * Vec3::X * PELVIS_HALF_M * scale;
    Shape::segment(
        hips.translation - across,
        hips.translation + across,
        PELVIS_M * scale,
    )
}

// Keep stable indices for swept contact even when a shift returns to zero.
// One extra capsule per chest, glute and inner/outer thigh patch. The belly
// shares the lower endpoint of the two shifted chest capsules.
const BASE: [usize; 8] = [9, 9, 8, 8, 2, 6, 2, 6];
const ORIGINAL: usize = 10;
pub(super) const SHAPES: usize = ORIGINAL + BASE.len();
pub(super) type Body = contact::Body<SHAPES>;
pub(super) type Shifts = [Vec3; 9];
pub(super) const BREATH_MARGIN_M: f32 = 0.002;

// Garments enclose the limb. Tissue uses narrower, opposing contact patches.
pub(super) fn envelope(a: &[Anchor], shifts: &Shifts) -> Body {
    let mut body = contact::Body::new(a);
    let scale = body.hips.scale.y;
    for side in 0..2 {
        let base = 9 + SIDE * side;
        body.shapes[side * 4 + 2] = thigh(
            a[base + THIGH].pose.translation,
            a[base + SHIN].pose.translation,
            scale,
        );
    }
    body.shapes[8] = pelvis(body.hips);
    let chest = a[0].pose;
    body.shapes[9] = Shape::segment(
        a[8].pose.translation,
        chest.translation + chest.rotation * Vec3::Z * 0.042 * scale,
        (0.138 + BREATH_MARGIN_M) * scale,
    );
    let mut shapes = [body.shapes[0]; SHAPES];
    shapes[..ORIGINAL].copy_from_slice(&body.shapes);
    // Only test the original ten capsules at rest. Keep unused slots at
    // their bone poses so a newly active patch sweeps from the right place.
    let mut active = body.active;
    for (i, base) in BASE.into_iter().enumerate() {
        let s = body.shapes[base];
        let shifted = match base {
            9 => Shape::segment(s.a + shifts[8], s.b + shifts[i], s.radius),
            8 => Shape::segment(s.a + shifts[i], s.b + shifts[i], s.radius),
            _ => Shape::segment(s.a + shifts[i], s.b, s.radius),
        };
        shapes[ORIGINAL + i] = shifted;
        if shifted.a != s.a || shifted.b != s.b {
            active = ORIGINAL + i + 1;
        }
    }
    Body {
        hips: body.hips,
        shapes,
        active,
    }
}

// Carry the leading hem with a lifted knee. Weight by panel direction so
// the opposite side stays free to swing, even when one leg is horizontal.
// `lowest` bounds the height factor. A negative one pulls points above
// 0.05 m backward.
pub(super) fn drape(local: Vec3, a: &[Anchor], lowest: f32) -> Vec3 {
    let hips = a[2].pose;
    let radial = Vec3::new(local.x, 0., local.z).normalize_or_zero();
    let mut lift = Vec3::ZERO;
    for side in 0..2 {
        let base = 9 + SIDE * side;
        let leg = a[base + SHIN].pose.translation - a[base + THIGH].pose.translation;
        if let Some(direction) = leg.try_normalize() {
            let d = hips.rotation.inverse() * direction;
            let weight = radial
                .dot(Vec3::new(d.x, 0., d.z).normalize_or_zero())
                .max(0.);
            let offset = (d + Vec3::Y) * weight;
            if offset.length_squared() > lift.length_squared() {
                lift = offset;
            }
        }
    }
    let rise = (lift.y - 0.5).max(0.) * 0.15;
    local + lift * (0.05 - local.y).max(lowest) + Vec3::Y * rise
}

// The nearest features are face/endpoint, edge/edge, vertex/axis or
// edge/endpoint. Maximize signed separation on those axes. For disjoint
// primitives the winning axis gives Euclidean distance to the capsule.
fn separation(points: [Vec3; 3], s: Shape, limit: f32) -> (f32, Vec3) {
    let [a, b, c] = points;
    let mut best = (f32::NEG_INFINITY, Vec3::X);
    let mut test = |v: Vec3| {
        let Some(axis) = v.try_normalize() else {
            return false;
        };
        let dots = Vec3::new(
            (a - s.a).dot(axis),
            (b - s.a).dot(axis),
            (c - s.a).dot(axis),
        );
        let end = (s.b - s.a).dot(axis);
        let pos = dots.min_element() - end.max(0.);
        let neg = end.min(0.) - dots.max_element();
        if pos > best.0 {
            best = (pos, axis);
        }
        if neg > best.0 {
            best = (neg, -axis);
        }
        best.0 - s.radius >= limit
    };
    // Any separating axis can prune a pair. Only contacts or a new
    // minimum need the exact distance and a supporting normal.
    if test((b - a).cross(c - a)) {
        return (limit, Vec3::ZERO);
    }
    for (p, q) in [(a, b), (b, c), (c, a)] {
        let edge = Shape::segment(p, q, 0.);
        if test(p - s.closest(p))
            || test((q - p).cross(s.b - s.a))
            || test(edge.closest(s.a) - s.a)
            || test(edge.closest(s.b) - s.b)
        {
            return (limit, Vec3::ZERO);
        }
    }
    if !best.0.is_finite() {
        return (-s.radius, Vec3::X);
    }
    (best.0 - s.radius, best.1)
}

pub(super) fn closest(
    points: [Vec3; 3],
    body: &Body,
    mut limit: f32,
) -> Option<(f32, usize, Vec3)> {
    let [a, b, c] = points;
    let lo = a.min(b).min(c);
    let hi = a.max(b).max(c);
    let mut result = None;
    for (index, s) in body.shapes[..body.active].iter().copied().enumerate() {
        let pad = Vec3::splat(s.radius + limit.max(0.));
        if lo.cmpgt(s.a.max(s.b) + pad).any() || hi.cmplt(s.a.min(s.b) - pad).any() {
            continue;
        }
        let (gap, axis) = separation(points, s, limit);
        if gap < limit {
            limit = gap;
            result = Some((gap, index, axis));
        }
    }
    result
}

// Adjacent triangles must clear the same side of a raised thigh. For a
// wrist pressed against the hip, the closest normal can point back into
// the hip. Escape around the capsule barrel instead of over its far end.
pub(super) fn support(
    body: &Body,
    index: usize,
    normal: Vec3,
    outward: Vec3,
    skirt: bool,
    wrap: bool,
) -> Vec3 {
    let s = body.shapes[index];
    let index = if index < ORIGINAL {
        index
    } else {
        BASE[index - ORIGINAL]
    };
    let up = body.hips.rotation * Vec3::Y;
    let axis = (s.b - s.a).normalize_or_zero();
    let tangent = |v: Vec3| v - axis * v.dot(axis);
    if skirt && matches!(index, 2 | 6) && axis.dot(up) > -0.45 {
        return tangent(up).try_normalize().unwrap_or(normal);
    }
    if !wrap {
        return normal;
    }
    let outward = body.hips.rotation * outward;
    // The hip capsule runs across the waist. A lateral panel should
    // clear its rounded end rather than moving up to the belt.
    if index == 8 {
        return outward;
    }
    let side = tangent(outward);
    if side.length_squared() > 0.08 {
        side.normalize()
    } else {
        tangent(up).try_normalize().unwrap_or(outward)
    }
}

/// The unit normal a garment face is wound to. None when it has no area.
pub(super) fn outward([a, b, c]: [Vec3; 3]) -> Option<Vec3> {
    (b - a).cross(c - b).try_normalize()
}

/// The least and greatest extent of a face along an axis.
pub(super) fn span(t: [Vec3; 3], axis: Vec3) -> (f32, f32) {
    let d = Vec3::from(t.map(|p| p.dot(axis)));
    (d.min_element(), d.max_element())
}

// Signed clearance of an outer garment face over an inner one, with the axis
// that restores it. The inner winding faces away from the body, so it also
// tells a face hanging outside from one that already slipped behind. Returns
// None for pairs that are clear by `limit`, side by side, or more than
// `reach` behind, which is the far side of the garment.
pub(super) fn layer_gap(
    inner: [Vec3; 3],
    outer: [Vec3; 3],
    limit: f32,
    reach: f32,
) -> Option<(f32, Vec3)> {
    let edges = |t: [Vec3; 3]| [t[1] - t[0], t[2] - t[1], t[0] - t[2]];
    let (inner_edges, outer_edges) = (edges(inner), edges(outer));
    let out = outward(inner)?;
    let above = |axis: Vec3| span(outer, axis).0 - span(inner, axis).1;
    let depth = -above(out);
    if -depth >= limit || span(inner, out).0 - span(outer, out).1 > reach {
        return None;
    }
    // The best separation of either sign, and the best one that leaves the
    // outer face outside.
    let mut near = (f32::NEG_INFINITY, out);
    let mut lift = (-depth, out);
    let mut test = |v: Vec3| {
        let Some(axis) = v.try_normalize() else {
            return;
        };
        for axis in [axis, -axis] {
            let gap = above(axis);
            if gap > near.0 {
                near = (gap, axis);
            }
            if gap > lift.0 && axis.dot(out) > 0.1 {
                lift = (gap, axis);
            }
        }
    };
    let outer_normal = outer_edges[0].cross(outer_edges[1]);
    test(out);
    test(outer_normal);
    for a in inner_edges {
        test(a.cross(out));
        for b in outer_edges {
            test(a.cross(b));
        }
    }
    for b in outer_edges {
        test(b.cross(outer_normal));
    }
    let beside = inner_edges
        .into_iter()
        .chain(outer_edges)
        .filter_map(|e| e.cross(out).try_normalize())
        .any(|axis| above(axis) >= 0. || above(-axis) >= 0.);
    if near.0 >= 0. && (beside || near.1.dot(out) > 0.) {
        // On the right side already. Only the clearance can be short.
        let axis = if near.1.dot(out) > -0.1 {
            near.1
        } else {
            lift.1
        };
        return (near.0 < limit).then_some((near.0, axis));
    }
    Some((if near.0 >= 0. { -depth } else { near.0 }, lift.1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stride_crossing_a_face_is_detected_even_with_three_clear_corners() {
        let tri = [
            Vec3::new(-0.2, 0., -0.2),
            Vec3::new(0.2, 0., -0.2),
            Vec3::Z * 0.2,
        ];
        let leg = Shape::segment(Vec3::Y * 0.2, Vec3::NEG_Y * 0.2, 0.065);
        assert!(tri.iter().all(|p| leg.gap(*p, 0.) > 0.));
        assert!(separation(tri, leg, f32::INFINITY).0 < 0.);
        let above = tri.map(|p| p + Vec3::Y * 0.27);
        assert!((separation(above, leg, f32::INFINITY).0 - 0.005).abs() < 1e-6);
        let edge = Shape::segment(Vec3::new(-1., 0., -0.25), Vec3::new(1., 0., -0.25), 0.06);
        assert!((separation(tri, edge, f32::INFINITY).0 + 0.01).abs() < 1e-6);
    }

    #[test]
    fn layer_order_tells_outside_from_behind_and_crossing() {
        let inner = [Vec3::ZERO, Vec3::X, Vec3::Y].map(|p| p * 0.05);
        let at = |z: f32| inner.map(|p| p + Vec3::Z * z);
        let gap = |outer| layer_gap(inner, outer, 0.004, 0.06);
        assert!(gap(at(0.005)).is_none());
        let (thin, axis) = gap(at(0.001)).unwrap();
        assert!((thin - 0.001).abs() < 1e-6 && axis.dot(Vec3::Z) > 0.999);
        let (behind, axis) = gap(at(-0.02)).unwrap();
        assert!((behind + 0.02).abs() < 1e-6 && axis.dot(Vec3::Z) > 0.999);
        // The opposite panel of a closed skirt is not a crossing.
        assert!(gap(at(-0.07)).is_none());
        // Nor is a face beside the footprint, at any depth. A wide limit
        // reports how far apart the two are.
        let beside = at(-0.02).map(|p| p + Vec3::X * 0.08);
        let (apart, _) = layer_gap(inner, beside, 0.06, 0.06).unwrap();
        assert!(apart > 0.02, "{apart}");
        assert!(gap(at(-0.02).map(|p| p + Vec3::X * 0.08)).is_none());
        let through = [
            Vec3::new(0.01, 0.01, -0.01),
            Vec3::new(0.012, 0.01, 0.02),
            Vec3::new(0.01, 0.014, 0.02),
        ];
        let (crossed, axis) = gap(through).unwrap();
        assert!(crossed < 0. && axis.dot(Vec3::Z) > 0.1);
        // One support-plane push along the axis restores the clearance.
        let end = inner
            .map(|p| p.dot(axis))
            .into_iter()
            .fold(f32::MIN, f32::max)
            + 0.004;
        let fixed = through.map(|p| p + axis * (end - p.dot(axis)).max(0.));
        assert!(gap(fixed).is_none_or(|(g, _)| g > 0.0039));
    }

    #[test]
    fn shifted_support_keeps_the_parent_wrap_rule() {
        let body = Body {
            hips: Transform::IDENTITY,
            shapes: [Shape::segment(Vec3::ZERO, Vec3::X, 0.125); 18],
            active: 18,
        };
        let n = Vec3::NEG_Y;
        let o = Vec3::new(0.6, 0.0, 0.8);
        let check = |indices: &[usize], unwrapped: Vec3, wrapped: Vec3| {
            for &i in indices {
                for (wrap, expected) in [(false, unwrapped), (true, wrapped)] {
                    let got = support(&body, i, n, o, true, wrap);
                    assert!(
                        got.abs_diff_eq(expected, 1e-6),
                        "index {i}, wrap {wrap}: {got}"
                    );
                }
            }
        };
        check(&[2, 6, 14, 15, 16, 17], Vec3::Y, Vec3::Y);
        check(&[8, 12, 13], Vec3::NEG_Y, o);
        check(&[9, 10, 11], Vec3::NEG_Y, Vec3::Z);
    }
}
