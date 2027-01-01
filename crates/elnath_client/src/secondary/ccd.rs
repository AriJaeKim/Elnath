//! Tight-inclusion continuous collision detection for linear motion (MIT).
//!
//! `None` certifies separation over the closed step. `Some(t)` is a lower
//! bound on first contact, possibly a false positive. Stop before advancing
//! past it. Invalid data and exhausted budgets fail closed. `tol` bounds the
//! longest side of the relative-position enclosure in world units, not time.
//! Both Vec3 and DVec3 inputs are promoted before doing any arithmetic.

use bevy::math::DVec3;

/// Each pose is [vertex, a, b, c]. Interpolating a..b by u, then toward c
/// by v covers the closed triangle, including collapsed faces, on a square.
pub(crate) fn vertex_face_ccd<V: Into<DVec3>>(
    start: [V; 4],
    end: [V; 4],
    min_sep: f64,
    tol: f64,
    max_iters: usize,
    scratch: &mut Scratch,
) -> Option<f64> {
    search(
        start,
        end,
        min_sep,
        tol,
        max_iters,
        scratch,
        |[p, a, b, c]| [p - a, p - b, p - c, p - c],
    )
}

/// Each pose is [a, b, c, d] for segments ab and cd. The two interpolation
/// parameters are independent, even for parallel or zero-length segments.
pub(crate) fn edge_edge_ccd<V: Into<DVec3>>(
    start: [V; 4],
    end: [V; 4],
    min_sep: f64,
    tol: f64,
    max_iters: usize,
    scratch: &mut Scratch,
) -> Option<f64> {
    search(
        start,
        end,
        min_sep,
        tol,
        max_iters,
        scratch,
        |[a, b, c, d]| [a - c, b - c, a - d, b - d],
    )
}

#[derive(Clone, Copy)]
struct Bounds {
    lo: DVec3,
    hi: DVec3,
}

impl Bounds {
    // Enclose the exact difference of the input coordinates. On subdivision
    // round outwards after BOTH operations, including subnormal halving.
    fn difference(d: DVec3) -> Self {
        Self {
            lo: d.map(f64::next_down),
            hi: d.map(f64::next_up),
        }
    }

    fn midpoint(self, other: Self) -> Self {
        Self {
            lo: ((self.lo + other.lo).map(f64::next_down) * 0.5).map(f64::next_down),
            hi: ((self.hi + other.hi).map(f64::next_up) * 0.5).map(f64::next_up),
        }
    }

    fn union(self, other: Self) -> Self {
        Self {
            lo: self.lo.min(other.lo),
            hi: self.hi.max(other.hi),
        }
    }

    fn width(self) -> f64 {
        (self.hi - self.lo).max_element()
    }

    fn separated(self, min_sep: f64) -> bool {
        // Closest point of the enclosure to the origin, in absolute values.
        let gap = self.lo.max(-self.hi).max(DVec3::ZERO);
        if gap.max_element() > min_sep {
            return true;
        }
        if min_sep == 0.0 {
            return false;
        }
        let sq = (gap * gap).map(f64::next_down);
        let lower = ((sq.x + sq.y).next_down() + sq.z).next_down();
        lower > (min_sep * min_sep).next_up()
    }
}

// The relative displacement is affine in each of (u, v, time) separately.
// Hence its range on any sub-box lies in the convex hull of its eight
// corners. Bit masks index pairs of corners along each parameter.
const U: usize = 1;
const V: usize = 2;
const TIME: usize = 4;
const STACK_LEN: usize = 128;

#[derive(Clone, Copy)]
struct Cell {
    corners: [Bounds; 8],
    start: f64,
    end: f64,
}

impl Cell {
    fn enclosure(&self) -> Bounds {
        self.corners[1..]
            .iter()
            .copied()
            .fold(self.corners[0], Bounds::union)
    }

    fn split_axis(&self) -> usize {
        // Refine the parameter with the largest displacement. Prefer time
        // on ties to establish a safe prefix early in a fast sweep.
        let mut axis = TIME;
        let mut longest = 0.0;
        for bit in [TIME, U, V] {
            for i in 0..8 {
                if i & bit == 0 {
                    let span = self.corners[i].union(self.corners[i | bit]).width();
                    if span > longest {
                        longest = span;
                        axis = bit;
                    }
                }
            }
        }
        axis
    }

    /// Keep the low half in place and return its sibling.
    fn split(&mut self, axis: usize) -> Option<Self> {
        let mut high = *self;
        if axis == TIME {
            // Dyadic splits are exact until adjacent representable times.
            let mid = (self.start + self.end) * 0.5;
            if mid == self.start || mid == self.end {
                return None;
            }
            self.end = mid;
            high.start = mid;
        }
        for i in 0..8 {
            if i & axis == 0 {
                let mid = self.corners[i].midpoint(self.corners[i | axis]);
                self.corners[i | axis] = mid;
                high.corners[i] = mid;
            }
        }
        Some(high)
    }
}

/// What the queries cost.
#[cfg(test)]
#[derive(Default, Clone, Copy, Debug)]
pub(crate) struct Work {
    pub root_rejects: usize,
    pub iterations: usize,
    pub exhausted: usize,
}

/// Boxes waiting to be searched. The caller keeps them between queries, so a
/// query neither allocates nor clears the 50 KB they take.
#[derive(Default)]
pub(crate) struct Scratch {
    pending: Vec<Cell>,
    #[cfg(test)]
    pub work: Work,
}

impl Scratch {
    /// Make room for the deepest search.
    pub fn reserve(&mut self) {
        self.pending.reserve_exact(STACK_LEN);
    }
}

fn search<P: Into<DVec3>>(
    start: [P; 4],
    end: [P; 4],
    min_sep: f64,
    tol: f64,
    max_iters: usize,
    scratch: &mut Scratch,
    offsets: impl Fn([DVec3; 4]) -> [DVec3; 4],
) -> Option<f64> {
    let start = start.map(Into::into);
    let end = end.map(Into::into);
    // Reserve headroom for subtraction, midpoint sums and outward rounding.
    if !min_sep.is_finite()
        || min_sep < 0.0
        || !tol.is_finite()
        || tol <= 0.0
        || start
            .iter()
            .chain(&end)
            .any(|p| !p.is_finite() || p.abs().max_element() > f64::MAX / 8.0)
    {
        return Some(0.0);
    }
    let [a, b, c, d] = offsets(start);
    let [e, f, g, h] = offsets(end);
    let corners = [a, b, c, d, e, f, g, h];
    if max_iters == 0 {
        return Some(0.0);
    }
    // Most queries end on this box around the whole step. Rounding outwards
    // after the fold gives the same box as folding the rounded corners.
    let root = Bounds {
        lo: corners[1..].iter().copied().fold(a, DVec3::min),
        hi: corners[1..].iter().copied().fold(a, DVec3::max),
    };
    let root = Bounds {
        lo: root.lo.map(f64::next_down),
        hi: root.hi.map(f64::next_up),
    };
    if root.separated(min_sep) {
        #[cfg(test)]
        {
            scratch.work.root_rejects += 1;
            scratch.work.iterations += 1;
        }
        return None;
    }
    let mut cell = Cell {
        corners: corners.map(Bounds::difference),
        start: 0.0,
        end: 1.0,
    };
    // Visit time intervals in order. Entries [0, depth) are later time
    // intervals and [depth, len) are spatial siblings in the current one.
    // A time split must cover the *whole* spatial domain again. Otherwise
    // visiting just one spatial branch could return a later collision first.
    let mut interval = cell;
    let pending = &mut scratch.pending;
    pending.clear();
    let mut depth = 0;
    for _round in 0..max_iters {
        #[cfg(test)]
        {
            scratch.work.iterations += 1;
            scratch.work.exhausted += usize::from(_round + 1 == max_iters);
        }
        let bounds = cell.enclosure();
        if bounds.separated(min_sep) {
            cell = pending.pop()?;
            if pending.len() < depth {
                depth = pending.len();
                interval = cell;
            }
            continue;
        }
        if bounds.width() <= tol || pending.len() == STACK_LEN {
            break;
        }
        let axis = cell.split_axis();
        if axis == TIME {
            cell = interval;
            pending.truncate(depth);
        }
        let Some(high) = cell.split(axis) else {
            break;
        };
        pending.push(high);
        if axis == TIME {
            interval = cell;
            depth = pending.len();
        }
    }
    // All earlier intervals have been proved clear, even on exhaustion.
    Some(interval.start)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vertex_face_ccd<V: Into<DVec3>>(
        a: [V; 4],
        b: [V; 4],
        s: f64,
        t: f64,
        n: usize,
    ) -> Option<f64> {
        super::vertex_face_ccd(a, b, s, t, n, &mut Scratch::default())
    }
    fn edge_edge_ccd<V: Into<DVec3>>(
        a: [V; 4],
        b: [V; 4],
        s: f64,
        t: f64,
        n: usize,
    ) -> Option<f64> {
        super::edge_edge_ccd(a, b, s, t, n, &mut Scratch::default())
    }
    use bevy::math::Vec3;
    use std::hint::black_box;

    const O: DVec3 = DVec3::ZERO;
    const X: DVec3 = DVec3::X;
    const Y: DVec3 = DVec3::Y;
    const Z: DVec3 = DVec3::Z;
    const TOL: f64 = 1e-6;
    const LIMIT: usize = 4096;

    fn face(h: f64) -> [DVec3; 4] {
        [Z * h, -X - Y, X * 2.0 - Y, Y * 2.0 - X]
    }

    fn edges(h: f64) -> [DVec3; 4] {
        [Z * h - X, Z * h + X * 2.0, -Y, Y * 2.0]
    }

    fn check_time(result: Option<f64>, expected: f64, max_early: f64) {
        let lower = result.expect("missed known contact");
        assert!(
            (0.0..=expected).contains(&lower),
            "{lower} after {expected}"
        );
        assert!(
            expected - lower <= max_early,
            "{lower} too early for {expected}"
        );
    }

    #[test]
    fn first_impact_includes_layer_thickness_and_closed_endpoints() {
        for (from, to, sep, expected) in [
            (1.0, -2.0, 0.0, 1.0 / 3.0),
            (1.0, -1.0, 0.25, 0.375),
            (1.0, 0.25, 0.25, 1.0),
            (1.0, 0.0, 0.0, 1.0),
            (0.0, 1.0, 0.0, 0.0),
            (0.125, 1.0, 0.25, 0.0),
        ] {
            check_time(
                vertex_face_ccd(face(from), face(to), sep, TOL, LIMIT),
                expected,
                2.0 * TOL,
            );
            check_time(
                edge_edge_ccd(edges(from), edges(to), sep, TOL, LIMIT),
                expected,
                2.0 * TOL,
            );
        }
    }

    #[test]
    fn tangency_to_the_euclidean_separation_sphere_is_a_hit() {
        // The closest approach is exactly five, attained for an instant.
        let pose = |s| X * 3. + Y * 4. + Z * s;
        let vf = |s| [pose(s), O, O, O];
        let ee = |s| [pose(s), pose(s), O, O];
        check_time(
            vertex_face_ccd(vf(-1.), vf(2.), 5., TOL, LIMIT),
            1. / 3.,
            TOL,
        );
        check_time(edge_edge_ccd(ee(-1.), ee(2.), 5., TOL, LIMIT), 1. / 3., TOL);
        let smaller = 5. - 1e-10;
        assert_eq!(vertex_face_ccd(vf(-1.), vf(2.), smaller, TOL, LIMIT), None);
        assert_eq!(edge_edge_ccd(ee(-1.), ee(2.), smaller, TOL, LIMIT), None);
    }

    #[test]
    fn rejects_disjoint_sweeps_even_inside_the_coordinate_bounds() {
        // x+y > 1 is outside the triangle despite overlap on each axis.
        let outside = |h| [X * 0.75 + Y * 0.75 + Z * h, O, X, Y];
        assert_eq!(
            vertex_face_ccd(outside(1.), outside(-1.), 0.1, TOL, LIMIT),
            None
        );
        // Parallel, diagonally offset segments with overlapping projections.
        let skew = |h| [O, X + Y, Y * 0.25 + Z * h, X + Y * 1.25 + Z * h];
        assert_eq!(edge_edge_ccd(skew(1.), skew(-1.), 0.125, TOL, LIMIT), None);
        for h in [0.1250001, -0.1250001] {
            assert_eq!(vertex_face_ccd(face(h), face(h), 0.125, TOL, LIMIT), None);
            assert_eq!(edge_edge_ccd(edges(h), edges(h), 0.125, TOL, LIMIT), None);
        }
        let diagonal = [X + Y, O, O, O];
        assert_eq!(vertex_face_ccd(diagonal, diagonal, 1.25, TOL, 1), None);
    }

    #[test]
    fn earlier_spatial_sibling_survives_exhaustion_and_later_hits() {
        // At t=0 the edge spans 1.25 in x, more than either endpoint
        // travels along any axis. The first split therefore visits u=0
        // (contact at 7/8) before u=1 (the earlier contact at 3/8).
        let pose = |t: f64| [(X + Y) * (t - 0.875), -X * (t - 0.375), O, O];
        for budget in 0..150 {
            check_time(
                edge_edge_ccd(pose(0.), pose(1.), 0., TOL, budget),
                0.375,
                0.375,
            );
        }
        check_time(
            edge_edge_ccd(pose(0.), pose(1.), 0., TOL, LIMIT),
            0.375,
            TOL,
        );
        assert_eq!(vertex_face_ccd(face(4.), face(-1.), 0., TOL, 0), Some(0.));
        assert_eq!(vertex_face_ccd(face(4.), face(-1.), 0., TOL, 2), Some(0.5));
    }

    #[test]
    fn invalid_inputs_and_unresolvable_precision_fail_closed() {
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, f64::MAX] {
            let mut end = face(3.);
            end[3].x = bad;
            assert_eq!(vertex_face_ccd(face(2.), end, 0., TOL, LIMIT), Some(0.));
            assert_eq!(edge_edge_ccd(end, edges(2.), 0., TOL, LIMIT), Some(0.));
        }
        for bad in [f64::NAN, f64::INFINITY, -1.] {
            assert_eq!(
                vertex_face_ccd(face(2.), face(3.), bad, TOL, LIMIT),
                Some(0.)
            );
            assert_eq!(
                edge_edge_ccd(edges(2.), edges(3.), 0., bad, LIMIT),
                Some(0.)
            );
        }
        assert_eq!(edge_edge_ccd(edges(2.), edges(3.), 0., 0., LIMIT), Some(0.));
        // Subnormal tolerance forces the finite stack limit on this contact.
        let tiny = f64::from_bits(1);
        assert_eq!(vertex_face_ccd([O; 4], [O; 4], 0., tiny, LIMIT), Some(0.));
        check_time(
            edge_edge_ccd(edges(1.), edges(-2.), 0., tiny, LIMIT),
            1. / 3.,
            1. / 3.,
        );
    }

    #[test]
    fn widening_precedes_subtraction_and_handles_large_common_offsets() {
        let p = Vec3::X * f32::MAX;
        let z = Vec3::ZERO;
        check_time(
            vertex_face_ccd([p, -p, -p, -p], [-p, p, p, p], 0., TOL, LIMIT),
            0.5,
            TOL,
        );
        let shifted = |h| edges(h).map(|p| p + DVec3::splat(2.0_f64.powi(45)));
        check_time(
            edge_edge_ccd(shifted(1.), shifted(-1.), 0.125, TOL, LIMIT),
            0.4375,
            TOL,
        );
        check_time(
            edge_edge_ccd([p, p, z, z], [-p, -p, z, z], 0., TOL, LIMIT),
            0.5,
            TOL,
        );
    }

    #[test]
    fn seeded_adversarial_sweeps_have_no_misses_or_late_bounds() {
        // Each pair has an analytic witness at k/257, never a dyadic sample.
        // All source coordinates, translations and scales are exact dyadics.
        let mut seed = 0x6a09_e667_f3bc_c909_u64;
        let mut draw = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        for i in 0..10_000 {
            let k = (16 + draw() % 226) as f64;
            let scale = 2.0_f64.powi((draw() % 21) as i32 - 10);
            let axis = draw() % 3;
            let sign = if draw() & 1 == 0 { 1.0 } else { -1.0 };
            let mut translation = || {
                DVec3::new(
                    (draw() % 513) as f64 - 256.,
                    (draw() % 513) as f64 - 256.,
                    (draw() % 513) as f64 - 256.,
                )
            };
            let start = translation();
            let end = translation();
            let stretch = 2.0 + (draw() % 128) as f64 / 64.;
            let gap = if i % 5 == 4 { 0.125 } else { 0. };
            let pose = |s: f64, shift: DVec3, stretch: f64| {
                let (vf, ee) = match i % 5 {
                    // Clear endpoints and rapidly changing triangle and edge lengths.
                    0 => (
                        [Z * s, -X - Y, X * stretch - Y, Y * stretch - X],
                        [Z * s - X, Z * s + X * stretch, -Y, Y * stretch],
                    ),
                    // Coplanar, isolated vertex/endpoint graze.
                    1 => ([s * (X - Y), O, X, Y], [X * s, X * s - Y, O, Y]),
                    // Through a triangle boundary and overlapping parallel edges.
                    2 => ([Z * s, -X, X, Y], [Y * s - X, Y * s + X, O, X]),
                    // Collinear face and collapsed segments.
                    3 => ([Z * s, -X, X, X], [Z * s, Z * s, O, O]),
                    // Layer-only contact. No point ever crosses the opposing plane.
                    _ => {
                        let p = Z * gap - X * s;
                        ([p, O, X, Y], [p, p - X, O, X])
                    }
                };
                let transform = |p: DVec3| {
                    // An invertible shear and a quarter turn of the ending
                    // in-plane coordinates make the fast sweeps oblique.
                    let p = if i % 5 == 0 {
                        let (x, y) = if s < 0. { (-p.y, p.x) } else { (p.x, p.y) };
                        DVec3::new(x + p.z, y - p.z, p.z - x + y)
                    } else {
                        p
                    };
                    let p = match axis {
                        0 => p,
                        1 => DVec3::new(p.y, p.z, p.x),
                        _ => DVec3::new(p.z, p.x, p.y),
                    };
                    (shift + sign * p) * scale
                };
                (vf.map(transform), ee.map(transform))
            };
            let (v0, e0) = pose(k, start, stretch);
            let (v1, e1) = pose(k - 257., end, stretch);
            let tol = scale / 128.;
            let expected = k / 257.;
            // A small iteration cap also exercises conservative early exits.
            check_time(
                vertex_face_ccd(v0, v1, gap * scale, tol, 256),
                expected,
                0.02,
            );
            check_time(edge_edge_ccd(e0, e1, gap * scale, tol, 256), expected, 0.02);
        }
    }

    /// `search` with its own cleared stack and no early root test.
    fn fresh_search(
        corners: [[DVec3; 4]; 2],
        min_sep: f64,
        tol: f64,
        max_iters: usize,
    ) -> Option<f64> {
        let [[a, b, c, d], [e, f, g, h]] = corners;
        let mut cell = Cell {
            corners: [a, b, c, d, e, f, g, h].map(Bounds::difference),
            start: 0.0,
            end: 1.0,
        };
        let mut interval = cell;
        let mut pending = [cell; STACK_LEN];
        let (mut depth, mut len) = (0, 0);
        for _ in 0..max_iters {
            let bounds = cell.enclosure();
            if bounds.separated(min_sep) {
                if len == 0 {
                    return None;
                }
                len -= 1;
                cell = pending[len];
                if len < depth {
                    depth = len;
                    interval = cell;
                }
                continue;
            }
            if bounds.width() <= tol || len == STACK_LEN {
                break;
            }
            let axis = cell.split_axis();
            if axis == TIME {
                cell = interval;
                len = depth;
            }
            let Some(high) = cell.split(axis) else {
                break;
            };
            pending[len] = high;
            len += 1;
            if axis == TIME {
                interval = cell;
                depth = len;
            }
        }
        Some(interval.start)
    }

    #[test]
    fn a_reused_stack_and_early_root_test_change_no_bit() {
        let mut seed = 0x6a09_e667_f3bc_c909_u64;
        let mut unit = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed >> 11) as f64 / (1_u64 << 53) as f64 * 2.0 - 1.0
        };
        let mut scratch = Scratch::default();
        let (mut hits, mut clear) = (0, 0);
        for round in 0..24_000 {
            let origin = [0.0, 30.0, 5000.0][round % 3];
            let spread = [0.01, 0.1, 1.0][round / 3 % 3];
            let mut point =
                |size: f64| DVec3::splat(origin) + DVec3::new(unit(), unit(), unit()) * size;
            let start: [DVec3; 4] = std::array::from_fn(|_| point(spread));
            let end = start.map(|p| p + point(spread) - DVec3::splat(origin));
            let min_sep = [0.0, 0.0005, 0.004][round / 9 % 3];
            let max_iters = [0, 1, 2, 64, 256, LIMIT][round / 27 % 6];
            let faces = [start, end].map(|[p, a, b, c]| [p - a, p - b, p - c, p - c]);
            let lines = [start, end].map(|[a, b, c, d]| [a - c, b - c, a - d, b - d]);
            for (found, corners) in [
                (
                    super::vertex_face_ccd(start, end, min_sep, TOL, max_iters, &mut scratch),
                    faces,
                ),
                (
                    super::edge_edge_ccd(start, end, min_sep, TOL, max_iters, &mut scratch),
                    lines,
                ),
            ] {
                let expected = fresh_search(corners, min_sep, TOL, max_iters);
                assert_eq!(found.map(f64::to_bits), expected.map(f64::to_bits));
                if found.is_some() {
                    hits += 1;
                } else {
                    clear += 1;
                }
            }
        }
        assert!(hits > 1000 && clear > 1000, "{hits} hits, {clear} clear");
        assert!(scratch.work.root_rejects < clear, "some need the search");
    }

    #[test]
    fn ten_thousand_warm_queries_per_primitive_allocate_nothing() {
        let mut scratch = Scratch::default();
        let mut run = || {
            let (face, edges) = ([face(4.), face(-2.)], [edges(4.), edges(-2.)]);
            let [from, to] = black_box(face);
            let vf = super::vertex_face_ccd(from, to, 0.125, 0.01, 128, &mut scratch);
            let [from, to] = black_box(edges);
            let ee = super::edge_edge_ccd(from, to, 0.125, 0.01, 128, &mut scratch);
            assert!(black_box(vf).is_some() && black_box(ee).is_some());
        };
        run();
        let allocations = crate::heap::allocs(|| {
            for _ in 0..10_000 {
                run();
            }
        });
        assert_eq!(allocations, 0);
    }
}
