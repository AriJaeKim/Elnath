//! Interleaved interlayer penetration truncation. After the constraint passes
//! of one iteration, a near outer free node that went through an inner face has
//! only its inward normal excess removed, so it keeps sliding along the face.
//! Travel is measured against the moving face, from the positions that opened
//! the iteration. A node that only closed on the clearance, without crossing,
//! is left to the swept pass, which still runs afterwards.
//!
//! Design inspiration: the interleaved truncation idea in
//! `tuzuminami/symplect3d` v0.4.0 (MIT). This is original code.
use super::{BOX_SLACK_M, Cloth, FULL_YIELD, Face, MAX_TRAVEL_M, Node, ORDER, THICKNESS, apart};
use bevy::prelude::*;

/// Most face pairs that may need clipping before a pass is abandoned.
const MAX_PAIRS: usize = 64;
/// Projection passes over those pairs per iteration.
const MAX_PASSES: usize = 2;
/// Farthest an outer feature may have started from an inner face, at unit hip
/// scale, to count as near.
const NEAR_M: f32 = 0.02;
/// Excess left alone, so rounding cannot keep a pair busy.
const SLOP_M: f32 = 1e-5;
/// Squared doubled area below which a face has no usable normal.
const MIN_AREA_SQ: f32 = 1e-16;

/// A face or position that cannot be trusted.
#[derive(Debug)]
struct Degenerate;

#[derive(Default)]
pub(super) struct Truncation {
    /// Where each node was when the iteration opened. Empty means stale.
    prior: Vec<Vec3>,
    pairs: Vec<(u16, u16)>,
    #[cfg(test)]
    pub(super) off: bool,
    /// Corrections made and iterations abandoned.
    #[cfg(test)]
    pub(super) clips: usize,
    #[cfg(test)]
    pub(super) fallbacks: usize,
    #[cfg(test)]
    pub(super) took_s: f64,
}

impl Truncation {
    pub(super) fn reserve(&mut self, nodes: usize) {
        self.prior.reserve_exact(nodes);
        self.pairs.reserve_exact(MAX_PAIRS);
    }

    /// Keep the feasible positions the next projection measures travel from.
    pub(super) fn cache(&mut self, positions: impl Iterator<Item = Vec3>) {
        self.prior.clear();
        self.prior.extend(positions);
    }
}

/// Barycentric weights of `p` over a face, if it projects inside it.
fn inside(p: Vec3, [a, b, c]: [Vec3; 3], normal: Vec3) -> Option<[f32; 3]> {
    const EDGE: f32 = 0.02;
    let area = normal.length_squared();
    let wb = (p - a).cross(c - a).dot(normal) / area;
    let wc = (b - a).cross(p - a).dot(normal) / area;
    (wb >= -EDGE && wc >= -EDGE && wb + wc <= 1. + EDGE).then(|| {
        let wb = wb.clamp(0., 1.);
        let wc = wc.clamp(0., 1. - wb);
        [1. - wb - wc, wb, wc]
    })
}

/// The unit normal of a face.
fn unit_normal([a, b, c]: [Vec3; 3]) -> Result<Vec3, Degenerate> {
    let n = (b - a).cross(c - a);
    let area = n.length_squared();
    if area.is_finite() && area > MIN_AREA_SQ {
        Ok(n / area.sqrt())
    } else {
        Err(Degenerate)
    }
}

/// Where two edges are closest, as fractions strictly inside both.
fn closest_inside([a, b, c, d]: [Vec3; 4]) -> Option<(f32, f32)> {
    let (u, v, r) = (b - a, d - c, c - a);
    let n = u.cross(v);
    let denom = n.length_squared();
    // Parallel edges have no one closest pair. The vertex tests cover them.
    if denom.is_nan() || denom <= 1e-12 * u.length_squared() * v.length_squared() {
        return None;
    }
    let t = r.cross(v).dot(n) / denom;
    let s = r.cross(u).dot(n) / denom;
    let open = 0.001..=0.999;
    (open.contains(&t) && open.contains(&s)).then_some((t, s))
}

/// The positive-weight free nodes move until the pair is `depth` further apart
/// along `dir`. Pins never move. History is left alone, so only the inward
/// travel is taken back.
fn clip(
    nodes: &mut [Node],
    ids: [usize; 4],
    weights: [f32; 4],
    dir: Vec3,
    depth: f32,
    max_m: f32,
) -> bool {
    let yields: [f32; 4] =
        std::array::from_fn(|k| weights[k].max(0.) * f32::from(nodes[ids[k]].free));
    let denom: f32 = yields.iter().map(|w| w * w).sum();
    if !(denom >= 1e-6 && dir.is_finite() && depth.is_finite()) {
        return false;
    }
    for (i, w) in ids.into_iter().zip(yields) {
        if w > 0. {
            nodes[i].p += dir * (depth * w / denom.max(FULL_YIELD)).min(max_m);
        }
    }
    true
}

/// One (outer, inner) face pair against the cached positions. Reports whether
/// any feature has inward excess, and clips it when `apply` is set.
fn pair(
    nodes: &mut [Node],
    prior: &[Vec3],
    [outer, under]: [Face; 2],
    scale: f32,
    apply: bool,
) -> Result<bool, Degenerate> {
    let (near_m, max_m) = (NEAR_M * scale, MAX_TRAVEL_M * scale);
    let at = |nodes: &[Node], f: Face| f.map(|i| nodes[i].p);
    let inner_was = under.map(|i| prior[i]);
    let outer_was = outer.map(|i| prior[i]);
    let out_was = unit_normal(inner_was)?;
    let out = unit_normal(at(nodes, under))?;
    let face_was = unit_normal(outer_was)?;
    let face = unit_normal(at(nodes, outer))?;
    // A face that turned over within one iteration has no trustworthy side.
    if out.dot(out_was) <= 0. || face.dot(face_was) <= 0. {
        return Ok(false);
    }
    let mut excess = false;

    // Outer vertices closing on the inner face.
    for v in outer {
        if !nodes[v].free {
            continue;
        }
        let was = (prior[v] - inner_was[0]).dot(out_was);
        if !(0. ..=near_m).contains(&was) {
            continue;
        }
        let under_now = at(nodes, under);
        let height = (nodes[v].p - under_now[0]).dot(out);
        let depth = was.min(THICKNESS) - height;
        if height >= 0. || depth <= SLOP_M || inside(nodes[v].p, under_now, out).is_none() {
            continue;
        }
        excess = true;
        if apply {
            clip(
                nodes,
                [v, under[0], under[1], under[2]],
                [1., 0., 0., 0.],
                out,
                depth,
                max_m,
            );
        }
    }

    // Inner vertices closing on the outer face, which alone yields. Orient its
    // winding by the inner normal.
    let side = if face_was.dot(out_was) < 0. { -1. } else { 1. };
    for v in under {
        let was = (prior[v] - outer_was[0]).dot(face_was) * side;
        if !(-near_m..=0.).contains(&was) {
            continue;
        }
        let outer_now = at(nodes, outer);
        let normal = unit_normal(outer_now)?;
        let height = (nodes[v].p - outer_now[0]).dot(normal) * side;
        let depth = height - was.max(-THICKNESS);
        if height <= 0. || depth <= SLOP_M {
            continue;
        }
        let Some(w) = inside(nodes[v].p, outer_now, normal) else {
            continue;
        };
        excess = true;
        if apply {
            clip(
                nodes,
                [outer[0], outer[1], outer[2], v],
                [w[0], w[1], w[2], 0.],
                normal * side,
                depth,
                max_m,
            );
        }
    }

    // Outer edges passing through inner ones.
    for k in 0..3 {
        for j in 0..3 {
            let ids = [outer[k], outer[(k + 1) % 3], under[j], under[(j + 1) % 3]];
            let p0 = ids.map(|i| prior[i]);
            let p1 = ids.map(|i| nodes[i].p);
            let cross = |p: [Vec3; 4]| (p[1] - p[0]).cross(p[3] - p[2]);
            let n0 = cross(p0);
            let was = (p0[0] - p0[2]).dot(n0);
            // Started outside, and the two lines have changed sides.
            if !(n0.dot(out_was) * was > 0. && (p1[0] - p1[2]).dot(cross(p1)) * was < 0.) {
                continue;
            }
            let (Some((t0, s0)), Some((t, s))) = (closest_inside(p0), closest_inside(p1)) else {
                continue;
            };
            let height = |p: [Vec3; 4], t: f32, s: f32, up: Vec3| {
                (p[0].lerp(p[1], t) - p[2].lerp(p[3], s)).dot(up)
            };
            let before = height(p0, t0, s0, out_was);
            let now = height(p1, t, s, out);
            if !(0. ..=near_m).contains(&before) {
                continue;
            }
            let depth = before.min(THICKNESS) - now;
            if now >= 0. || depth.is_nan() || depth <= SLOP_M {
                continue;
            }
            excess = true;
            if apply {
                clip(nodes, ids, [1. - t, t, 0., 0.], out, depth, max_m);
            }
        }
    }
    Ok(excess)
}

impl Cloth {
    /// Clip inward travel of near outer nodes that crossed since the cached
    /// positions. A stale cache, a bad face or more than `MAX_PAIRS` pairs in need leaves
    /// every node where it was for the swept pass.
    pub(super) fn truncate_layers(&mut self, scale: f32) {
        #[cfg(test)]
        if self.truncation.off {
            return;
        }
        #[cfg(test)]
        let began = std::time::Instant::now();
        let done = self.truncate_pairs(scale);
        #[cfg(test)]
        {
            self.truncation.took_s += began.elapsed().as_secs_f64();
            self.truncation.fallbacks += usize::from(done.is_err());
        }
        let _ = done;
        // Spent: the next projection needs a fresh cache.
        self.truncation.prior.clear();
    }

    fn truncate_pairs(&mut self, scale: f32) -> Result<(), Degenerate> {
        if self.truncation.prior.len() != self.nodes.len() {
            return Err(Degenerate);
        }
        self.bounds.clear();
        for f in 0..self.faces.len() {
            let ids = self.faces[f];
            let now = super::around(ids.map(|i| self.nodes[i].p));
            let was = super::around(ids.map(|i| self.truncation.prior[i]));
            self.bounds.push(super::joined(was, now));
        }
        let none = (Vec3::INFINITY.into(), Vec3::NEG_INFINITY.into());
        let reach = THICKNESS + BOX_SLACK_M;
        self.truncation.pairs.clear();
        for (outer, inners) in ORDER {
            if self.clearance_m[outer as usize] <= 0. {
                continue;
            }
            let outers = self.sheets[outer as usize].clone();
            let outer_box = self.bounds[outers.clone()]
                .iter()
                .copied()
                .fold(none, super::joined);
            for &inner in inners {
                for i in self.sheets[inner as usize].clone() {
                    if apart(outer_box, self.bounds[i], reach) {
                        continue;
                    }
                    for o in outers.clone() {
                        if apart(self.bounds[o], self.bounds[i], reach) {
                            continue;
                        }
                        let faces = self.layer_faces((o as u16, i as u16));
                        if !pair(&mut self.nodes, &self.truncation.prior, faces, scale, false)? {
                            continue;
                        }
                        if self.truncation.pairs.len() == MAX_PAIRS {
                            return Err(Degenerate);
                        }
                        self.truncation.pairs.push((o as u16, i as u16));
                    }
                }
            }
        }
        for _ in 0..MAX_PASSES {
            let mut clipped = 0;
            for k in 0..self.truncation.pairs.len() {
                let faces = self.layer_faces(self.truncation.pairs[k]);
                // An earlier clip may have flattened a face. Leave that pair.
                let hit = pair(&mut self.nodes, &self.truncation.prior, faces, scale, true);
                clipped += usize::from(hit.unwrap_or(false));
            }
            #[cfg(test)]
            {
                self.truncation.clips += clipped;
            }
            if clipped == 0 {
                break;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{INNER, flap, two_faces};
    use super::*;

    fn run(c: &mut Cloth, prior: &[Vec3]) {
        c.truncation.cache(prior.iter().copied());
        c.truncate_layers(1.);
    }

    #[test]
    fn grazing_slide_keeps_tangential_travel_and_loses_only_inward_excess() {
        let from = flap(Vec3::new(-0.012, -0.01, 0.006));
        let to = flap(Vec3::new(0.012, -0.012, -0.004));
        let mut c = two_faces(from, to);
        run(&mut c, &from);
        let p = c.nodes[3].p;
        assert!((p.z - THICKNESS).abs() < 1e-6, "{p}");
        assert_eq!((p.x, p.y), (to[3].x, to[3].y));
        // History is untouched, and the inner face never yields.
        assert_eq!(c.nodes[3].prev, from[3]);
        assert!(c.nodes.iter().zip(INNER).all(|(n, p)| n.p == p));
        // Sliding at or above the clearance is not clipped.
        let to = flap(Vec3::new(0.012, -0.012, THICKNESS));
        let mut c = two_faces(from, to);
        run(&mut c, &from);
        assert_eq!(c.nodes[3].p, to[3]);
    }

    #[test]
    fn closing_on_the_clearance_without_crossing_is_left_to_the_sweep() {
        let from = flap(Vec3::Z * 0.008);
        let to = flap(Vec3::Z * 0.001);
        let mut c = two_faces(from, to);
        run(&mut c, &from);
        assert_eq!(c.nodes[3].p, to[3]);
        assert_eq!(c.truncation.clips, 0);
    }

    #[test]
    fn a_node_already_inside_the_clearance_is_not_pushed_out_further() {
        let from = flap(Vec3::Z * 0.001);
        let to = flap(Vec3::new(0.005, 0., 0.001));
        let mut c = two_faces(from, to);
        run(&mut c, &from);
        assert_eq!(c.nodes[3].p, to[3]);
    }

    #[test]
    fn a_moving_pin_is_never_moved_and_the_free_nodes_follow_only_their_share() {
        let from = flap(Vec3::Z * 0.008);
        let to = flap(Vec3::Z * -0.008);
        let mut c = two_faces(from, to);
        c.nodes[3].free = false;
        run(&mut c, &from);
        assert_eq!(c.nodes[3].p, to[3]);
        assert_eq!(c.nodes[3].prev, from[3]);
        assert!(c.nodes.iter().all(|n| n.p.is_finite()));
        // A pin on the inner face moving out pushes the free outer node ahead.
        let mut moved = INNER.map(|p| p + Vec3::Z * 0.01);
        let [d, e, f] = [from[3], from[4], from[5]];
        let to = [moved[0], moved[1], moved[2], d, e, f];
        let mut c = two_faces(from, to);
        for n in &mut c.nodes[..3] {
            n.free = false;
        }
        run(&mut c, &from);
        moved = [c.nodes[0].p, c.nodes[1].p, c.nodes[2].p];
        assert_eq!(moved, [to[0], to[1], to[2]]);
        assert!((c.nodes[3].p.z - 0.013).abs() < 1e-6, "{}", c.nodes[3].p);
    }

    #[test]
    fn crossing_toward_a_moving_inner_face_is_intercepted_before_rollback() {
        // Face and node close on each other; neither alone would cross.
        let from = flap(Vec3::Z * 0.008);
        let mut to = flap(Vec3::Z * 0.001);
        for p in &mut to[..3] {
            p.z = 0.006;
        }
        let mut c = two_faces(from, to);
        run(&mut c, &from);
        assert!(
            (c.nodes[3].p.z - 0.006 - THICKNESS).abs() < 1e-6,
            "{}",
            c.nodes[3].p
        );
        c.sweep_layers(1.);
        assert_eq!(c.put_backs, [0, 0]);
        assert_eq!(c.ccd_hits, [0, 0]);
    }

    #[test]
    fn an_edge_crossing_a_moving_inner_edge_is_intercepted() {
        // Only the jacket edge passes the skirt's lower edge; its ends miss
        // the face.
        let at = |z: f32| {
            let [a, b, c] = INNER;
            let [d, e] = [Vec3::new(0., -0.08, z), Vec3::new(0., -0.02, z)];
            [a, b, c, d, e, Vec3::new(0.02, -0.08, z + 0.02)]
        };
        let (from, to) = (at(0.008), at(-0.006));
        let mut c = two_faces(from, to);
        run(&mut c, &from);
        assert!(c.truncation.clips > 0);
        c.sweep_layers(1.);
        assert_eq!(c.ccd_hits[1], 0);
    }

    // The sweep alone, against the sweep after an abandoned truncation.
    fn falls_back(c: impl Fn() -> Cloth, prior: &[Vec3]) {
        let mut plain = c();
        plain.sweep_layers(1.);
        let mut cut = c();
        let before: Vec<Vec3> = cut.nodes.iter().map(|n| n.p).collect();
        run(&mut cut, prior);
        assert_eq!((cut.truncation.fallbacks, cut.truncation.clips), (1, 0));
        let same = |a: &[Vec3], b: &Cloth| {
            a.iter()
                .zip(&b.nodes)
                .all(|(a, n)| a.to_array().map(f32::to_bits) == n.p.to_array().map(f32::to_bits))
        };
        assert!(same(&before, &cut));
        cut.sweep_layers(1.);
        let after: Vec<Vec3> = cut.nodes.iter().map(|n| n.p).collect();
        assert!(same(&after, &plain));
    }

    #[test]
    fn more_than_64_pairs_degenerate_faces_and_bad_values_leave_the_sweep_alone() {
        let from = flap(Vec3::Z * 0.008);
        let to = flap(Vec3::Z * -0.008);
        // One inner face under 65 copies of the outer one.
        let crowd = |copies: usize| {
            let mut c = two_faces(from, to);
            c.faces.extend(std::iter::repeat_n([3, 4, 5], copies - 1));
            c.sheets = [0..1, 0..0, 0..0, 1..1 + copies];
            c
        };
        let mut full = crowd(MAX_PAIRS);
        run(&mut full, &from);
        assert_eq!(full.truncation.fallbacks, 0);
        assert!(full.truncation.clips > 0);
        falls_back(|| crowd(MAX_PAIRS + 1), &from);
        // A collapsed inner face.
        let flat = || {
            let mut to = to;
            to[2] = to[1];
            two_faces(from, to)
        };
        falls_back(flat, &from);
        for bad in [f32::NAN, f32::INFINITY] {
            falls_back(
                || {
                    let mut to = to;
                    to[1] = Vec3::splat(bad);
                    two_faces(from, to)
                },
                &from,
            );
        }
        // A stale cache.
        falls_back(|| two_faces(from, to), &from[..5]);
    }
}
