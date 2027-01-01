//! Humanoit cloth-sheet.js (MIT, see NOTICE). Pelvis-carried Verlet particles,
//! pinned roots, warp / weft / cross bias, two-edge links and signed folds.
//! XPBD takes small substeps inside each 120 Hz step (Macklin et al. 2019) and
//! welds sewn panel boundaries by index. Long range attachments (Kim et al.
//! 2012) stop a chain of links from stretching away from its pin.
use super::{
    ccd,
    clock::Anchor,
    corrective::{ARM, ELBOW, HAND, SIDE},
    threadfit::{self, Body, Shifts},
};
use crate::{
    customizer::Studio,
    fitting,
    scenery::RimLight,
    silk::{self, CLOTH, Silk},
};
use bevy::{
    asset::RenderAssetUsages,
    camera::visibility::NoFrustumCulling,
    gltf::GltfMaterialName,
    math::{Affine3A, Vec3A},
    mesh::{Indices, PrimitiveTopology, VertexAttributeValues, skinning::SkinnedMesh},
    prelude::*,
};
#[cfg(test)]
use std::sync::atomic::{AtomicU64, Ordering};
use std::{
    cmp::Reverse,
    collections::{BTreeMap, BTreeSet, BinaryHeap},
    ops::Range,
    sync::Mutex,
};

const H: f32 = 1. / 120.;
const THICKNESS: f32 = 0.003;
// Bounds of one swept layer query. An exhausted search reports contact, and
// the response then only returns a node to the side it started on.
const CCD_TOL_M: f64 = 1e-4;
const CCD_ITERS: usize = 128;
// Sum of squared yielding weights below which a swept push and its velocity
// match fade out. Contacts with every node free stay above it. A contact next
// to a pin would otherwise move its free node by depth over weight.
const FULL_YIELD: f32 = 0.01;
// Put-back bounds. A held pin trails its anchor path by at most this far, m at
// hip scale 1, and for at most this many substeps in a row. Each substep makes
// one put-back pass over free nodes, then one that may also hold pins.
const MAX_PIN_LAG_M: f32 = 0.05;
const MAX_PIN_HOLD_SUBSTEPS: u32 = 8;
const MAX_PUT_BACK_PASSES: usize = 2;
// Farthest a particle moves in one 120 Hz step at unit hip scale.
const MAX_TRAVEL_M: f32 = 0.035;
// A particle may hang this much past its cut length from the pin above it.
const TETHER_STRETCH: f32 = 1.02;
// Overrun of that limit left alone, so rounding cannot keep a pass busy.
const TETHER_SLACK: f32 = 1e-3;
// Most times a pass may trade a tether against a body contact.
const CONTACT_ROUNDS: usize = 4;
// Longest a fitted link may stay over its cut length, seams included.
const MAX_SHOWN_RATIO: f32 = 1.3;
const ROWS: usize = 8;
const SEATS: usize = 8;
const PANELS: usize = 8;
// How far behind an inner face an outer one still counts as slipped through.
// The far side of the skirt is about 0.3 m away.
const LAYER_REACH_M: f32 = 0.06;
const LAYER_ROUNDS: usize = 8;
// Extra reach of a listed layer pair, and how far along any axis a node may
// move before the list is made again. Two boxes can close by twice the drift,
// so a fifth of the margin is left to cover rounding, out to `LISTED_MAX_M`
// from the origin, where a coordinate is good to 0.25 mm.
const PAIR_MARGIN_M: f32 = 0.02;
const PAIR_DRIFT_M: f32 = 0.4 * PAIR_MARGIN_M;
const LISTED_MAX_M: f32 = 4096.;
// An anchor within this much of where the quiet window opened has not moved.
pub(super) const STILL_SHIFT_M: f32 = 0.0005;
pub(super) const STILL_TURN_RAD: f32 = 0.002;
// Wind drift since then that wakes the cloth, so gusts keep moving a standing
// character. The lightest gust cycle spans about 0.3 m/s^2.
pub(super) const STILL_WIND_MPS2: f32 = 0.05;
// Half a second for the weave to settle by itself, then bleed the rest off
// and freeze once no particle moves more than 2.4 mm/s for 12 steps.
const SETTLE_STEPS: u32 = 60;
const SETTLE_KEEP: f32 = 0.8;
const CALM_STEPS: u32 = 12;
const CALM_TRAVEL_M: f32 = 2e-5;
// Camera distance past which the panels hold their fitted rest drape, and the
// nearer one that resumes the solver.
const HOLD_FAR_M: f32 = 11.;
const HOLD_NEAR_M: f32 = 10.;
const COLS: usize = PANELS * 3;

/// Whether the nearest camera is far enough to hold still. None never is.
pub(super) fn holds(far: bool, distance_m: Option<f32>) -> bool {
    distance_m.is_some_and(|d| d > if far { HOLD_NEAR_M } else { HOLD_FAR_M })
}

/// How one 120 Hz step is split. Both cadences make four constraint passes.
#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
enum Cadence {
    /// Two passes in each of two substeps, at 240 Hz.
    #[default]
    Steady,
    /// One pass in each of four substeps, at 480 Hz.
    Fast,
}

impl Cadence {
    // Between a 4.5 m/s run and a 9 m/s dodge, apart so it cannot flicker.
    const ENTER_MPS: f32 = 6.;
    const LEAVE_MPS: f32 = 5.;
    // How far cloth hangs from the anchor that turns it, at unit hip scale.
    const LEVER_M: f32 = 0.4;

    const fn substeps(self) -> usize {
        match self {
            Self::Steady => 2,
            Self::Fast => 4,
        }
    }

    const fn iterations(self) -> usize {
        match self {
            Self::Steady => 2,
            Self::Fast => 1,
        }
    }

    /// The cadence for anchors moving at `speed_mps`, at unit hip scale.
    fn at(self, speed_mps: f32) -> Self {
        let limit = match self {
            Self::Steady => Self::ENTER_MPS,
            Self::Fast => Self::LEAVE_MPS,
        };
        if speed_mps > limit {
            Self::Fast
        } else {
            Self::Steady
        }
    }

    /// Fastest a hanging particle is carried between two sets of layer seats
    /// one fixed step apart.
    fn speed_mps(from: &[Transform], to: &[Transform], scale: f32) -> f32 {
        from.iter()
            .zip(to)
            .map(|(a, b)| {
                let moved = a.translation.distance(b.translation) / scale;
                (moved + a.rotation.angle_between(b.rotation) * Self::LEVER_M) / H
            })
            .fold(0., f32::max)
    }
}

impl Node {
    // An authored pin follows its anchor bone exactly. No contact or strain
    // repair may move it.
    fn rigid(&self) -> bool {
        self.authored && !self.free
    }
}

#[derive(Clone, Copy, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Layer {
    Skirt,
    Scarf,
    Sleeve,
    Jacket,
}
const LAYERS: [Layer; 4] = [Layer::Skirt, Layer::Scarf, Layer::Sleeve, Layer::Jacket];

// How one layer drapes and follows. Every particle has the same unit mass,
// so weight reads through these rather than through gravity.
#[derive(Default, Clone, Copy)]
struct Weave {
    // Pull toward the fitted guide, in s^-2.
    guide_k: f32,
    // Fraction of the velocity kept after each fixed step.
    damping: f32,
    // Rayleigh damping of the links and folds: seconds of their own stiffness
    // that resist how fast they change.
    rayleigh_s: f32,
    // XPBD compliance of the two-edge bend links, in m/N.
    bend_alpha: f32,
    // Angular compliance before weighting by the cut triangles (rad / N m).
    angular_compliance: Option<f32>,
    // Free particle travel from its guide at unit hip scale.
    max_offset_m: f32,
}

// Coat, pleated skirt and outerwear.
const TAILORED: Weave = Weave {
    guide_k: 120.,
    // Bleed off the extra recoil from restoring the signed folds.
    damping: 0.86,
    rayleigh_s: 2e-4,
    bend_alpha: 1.5e-4,
    angular_compliance: Some(1.0),
    max_offset_m: 0.09,
};
// Scarf, ribbon and trim.
const LIGHT: Weave = Weave {
    guide_k: 196.,
    damping: 0.96,
    rayleigh_s: 1e-4,
    bend_alpha: 1.2e-3,
    angular_compliance: None,
    max_offset_m: 0.105,
};

impl Layer {
    fn weave(self) -> Weave {
        match self {
            Self::Skirt | Self::Sleeve | Self::Jacket => TAILORED,
            Self::Scarf => LIGHT,
        }
    }

    // Clearance kept outside every layer below. Zero leaves a layer
    // unordered, as for the skirt, which is the innermost.
    fn clearance_m(self) -> f32 {
        match self {
            Self::Skirt => 0.,
            Self::Jacket => 0.004,
            Self::Scarf | Self::Sleeve => 0.003,
        }
    }

    fn outward(self, local: Vec3) -> Vec3 {
        match self {
            Self::Skirt => Vec3::new(local.x, 0., local.z).normalize_or_zero(),
            Self::Sleeve => Vec3::X,
            Self::Jacket => Vec3::Z,
            Self::Scarf => Vec3::NEG_Z,
        }
    }
}

// Each outer layer with those it hangs outside of. An inner layer never
// yields to a push, so its own body contact stands. Only the swept pass's
// put-back moves inner nodes. The sleeve is outermost and last.
const ORDER: [(Layer, &[Layer]); 3] = [
    (Layer::Scarf, &[Layer::Skirt]),
    (Layer::Jacket, &[Layer::Skirt]),
    (Layer::Sleeve, &[Layer::Skirt, Layer::Scarf, Layer::Jacket]),
];

type Face = [usize; 3];
type Bounds = (Vec3A, Vec3A);

fn joined(a: Bounds, b: Bounds) -> Bounds {
    (a.0.min(b.0), a.1.max(b.1))
}

fn around(points: [Vec3; 3]) -> Bounds {
    let [a, b, c] = points.map(Vec3A::from);
    (a.min(b).min(c), a.max(b).max(c))
}

fn apart(a: Bounds, b: Bounds, reach: f32) -> bool {
    ((a.0 - reach).cmpgt(b.1) | (a.1 + reach).cmplt(b.0)).any()
}

/// Added to every box that skips an exact test, to cover rounding.
const BOX_SLACK_M: f32 = 1e-5;

/// A box around each body capsule and its contact margin, from where it was to
/// where it is. Anything outside one cannot touch that capsule.
struct Reach {
    boxes: [Bounds; threadfit::SHAPES],
    // The x, y and z sides of the same boxes, four to a lane, for the walks
    // that visit every capsule. A walk that can stop at a hit, or that moves
    // the point, costs less one box at a time.
    lo: [[Vec4; 3]; Self::LANES],
    hi: [[Vec4; 3]; Self::LANES],
    // Which boxes of each lane hold a capsule, one bit each, and the lanes that
    // hold any.
    used: [u32; Self::LANES],
    lanes: usize,
}

impl Reach {
    const LANES: usize = threadfit::SHAPES.div_ceil(4);

    fn new(old: &Body, now: &Body) -> Self {
        Self::padded(old, now, BOX_SLACK_M)
    }

    /// Boxes that `Shape::push` cannot reach past at any distance from the
    /// origin. Its closest point and the box sides each round by about one unit
    /// in the last place of the largest coordinate.
    fn rounded(body: &Body) -> Self {
        const ULPS: f32 = 8.;
        let far = body.shapes.iter().fold(0_f32, |far, s| {
            far.max(s.a.abs().max(s.b.abs()).max_element() + s.radius)
        });
        Self::padded(body, body, BOX_SLACK_M + ULPS * f32::EPSILON * far)
    }

    fn padded(old: &Body, now: &Body, slack_m: f32) -> Self {
        let mut reach = Self {
            lo: [[Vec4::INFINITY; 3]; Self::LANES],
            hi: [[Vec4::NEG_INFINITY; 3]; Self::LANES],
            used: [0; Self::LANES],
            lanes: 0,
            boxes: [(Vec3A::INFINITY, Vec3A::NEG_INFINITY); threadfit::SHAPES],
        };
        let active = old.active.max(now.active);
        for (i, (from, to)) in old.shapes.iter().zip(&now.shapes).enumerate().take(active) {
            reach.used[i / 4] |= 1 << (i % 4);
            reach.lanes = i / 4 + 1;
            let pad = Vec3::splat(from.radius.max(to.radius) + THICKNESS + slack_m);
            let lo = from.a.min(from.b).min(to.a).min(to.b) - pad;
            let hi = from.a.max(from.b).max(to.a).max(to.b) + pad;
            reach.boxes[i] = (lo.into(), hi.into());
            for axis in 0..3 {
                reach.lo[i / 4][axis][i % 4] = lo[axis];
                reach.hi[i / 4][axis][i % 4] = hi[axis];
            }
        }
        reach
    }

    fn misses(&self, shape: usize, bounds: Bounds) -> bool {
        apart(bounds, self.boxes[shape], 0.)
    }

    /// The capsules whose box holds `p`, in index order.
    #[inline]
    fn near(&self, p: Vec3) -> Near<'_> {
        let p = p.to_array().map(Vec4::splat);
        Near {
            reach: self,
            p,
            lane: 0,
            left: self.holding(0, &p),
        }
    }

    /// Which boxes of one lane hold the point, a bit each. Like `apart`, a NaN
    /// never rules one out.
    #[inline]
    fn holding(&self, lane: usize, p: &[Vec4; 3]) -> u32 {
        let (lo, hi) = (&self.lo[lane], &self.hi[lane]);
        let missed = p[0].cmpgt(hi[0])
            | p[0].cmplt(lo[0])
            | p[1].cmpgt(hi[1])
            | p[1].cmplt(lo[1])
            | p[2].cmpgt(hi[2])
            | p[2].cmplt(lo[2]);
        !missed.bitmask() & self.used[lane]
    }
}

/// Walks the capsules near a point, a lane at a time.
struct Near<'a> {
    reach: &'a Reach,
    p: [Vec4; 3],
    lane: usize,
    // Capsules of this lane still to visit, one bit each.
    left: u32,
}

impl Iterator for Near<'_> {
    type Item = usize;

    #[inline]
    fn next(&mut self) -> Option<usize> {
        while self.left == 0 {
            if self.lane + 1 >= self.reach.lanes {
                return None;
            }
            self.lane += 1;
            self.left = self.reach.holding(self.lane, &self.p);
        }
        let slot = self.left.trailing_zeros() as usize;
        self.left &= self.left - 1;
        Some(self.lane * 4 + slot)
    }
}

struct Node {
    layer: Layer,
    // Which entry of `Cloth::seat` carries the node, and the way it faces in
    // that frame.
    slot: u8,
    outward: Vec3,
    local: Vec3,
    target: Vec3,
    free: bool,
    // Cut from an avatar's own mesh rather than the generated pattern.
    authored: bool,
    p: Vec3,
    prev: Vec3,
}

/// Longest a free node may sit from the pin at the top of its own column.
struct Tether {
    node: usize,
    pin: usize,
    length: f32,
}

struct Link {
    a: usize,
    b: usize,
    length: f32,
    in_plane: bool,
    alpha: f32,
    lambda: f32,
}

/// An in-plane `Link` without what only the solver needs, so the fit walks a
/// fifth of the memory.
struct Yarn {
    a: u32,
    b: u32,
    length: f32,
}

impl Yarn {
    fn ends(&self) -> [usize; 2] {
        [self.a as usize, self.b as usize]
    }
}

// Unit inverse masses except for pins. Bound the largest free particle's
// displacement with one multiplier so the correction keeps its direction.
fn projection_bounds<const N: usize>(
    nodes: &[Node],
    ids: [usize; N],
    gradients: &mut [Vec3; N],
    max_move_m: f32,
) -> Option<(f32, f32)> {
    let mut denom = 0.;
    let mut peak_sq = 0_f32;
    for (i, g) in ids.into_iter().zip(gradients) {
        if !nodes[i].free {
            *g = Vec3::ZERO;
        }
        let sq = g.length_squared();
        denom += sq;
        peak_sq = peak_sq.max(sq);
    }
    if !(denom > 0. && denom.is_finite() && max_move_m > 0. && max_move_m.is_finite()) {
        return None;
    }
    Some((denom, max_move_m / peak_sq.sqrt()))
}

// The row edge is the weft on both halves of a cell. In that orthonormal
// tangent frame the cut matrix is upper triangular, so Q needs three scalars.
struct Shear {
    ids: Face,
    q00: f32,
    q01: f32,
    q11: f32,
    lambda: f32,
}

impl Shear {
    // A near-parallel pair has very little cosine gradient. Cap the
    // correction below half the tailored guide radius, leaving room for
    // in-plane strain relief before layer and body contacts are resolved.
    const MAX_MOVE_M: f32 = 0.040;

    fn cut(ids: Face, nodes: &[Node]) -> Option<Self> {
        let [a, b, c] = ids.map(|i| nodes[i].local);
        let (u, v) = (b - a, c - a);
        let width = u.length();
        let height = u.cross(v).length() / width;
        const MIN_M: f32 = 1e-6;
        if !(width > MIN_M && height > MIN_M && (width + height).is_finite()) {
            return None;
        }
        Some(Self {
            ids,
            q00: width.recip(),
            q01: -u.dot(v) / (width * width * height),
            q11: height.recip(),
            lambda: 0.,
        })
    }

    fn axes(&self, [a, b, c]: [Vec3; 3]) -> [Vec3; 2] {
        let edge = b - a;
        [edge * self.q00, edge * self.q01 + (c - a) * self.q11]
    }

    /// The cosine between the weft and warp, and its gradient at each corner.
    fn slope(&self, p: [Vec3; 3]) -> Option<(f32, [Vec3; 3])> {
        let [u, v] = self.axes(p);
        let (lu, lv) = (u.length(), v.length());
        if !(lu > 1e-6 && lv > 1e-6 && (lu + lv).is_finite()) {
            return None;
        }
        let (u, v) = (u / lu, v / lv);
        let cos = u.dot(v);
        if cos.abs() >= 0.999999 {
            return None;
        }
        // Differentiate the normalized dot product, then multiply by Q^T.
        let du = (v - u * cos) / lu;
        let dv = (u - v * cos) / lv;
        let gb = du * self.q00 + dv * self.q01;
        let gc = dv * self.q11;
        Some((cos, [-gb - gc, gb, gc]))
    }

    /// `stiffen` is n² for n substeps.
    fn project(&mut self, nodes: &mut [Node], scale: f32, stiffen: f32) {
        let Some((cos, mut g)) = self.slope(self.ids.map(|i| nodes[i].p)) else {
            return;
        };
        let Some((denom, limit)) =
            projection_bounds(nodes, self.ids, &mut g, Self::MAX_MOVE_M * scale)
        else {
            return;
        };
        // Compliance of the dimensionless cosine in inverse joules.
        const SHEAR_COMPLIANCE: f32 = 0.001;
        const ALPHA: f32 = SHEAR_COMPLIANCE / (H * H);
        let alpha = ALPHA * stiffen;
        let dl = (-cos - alpha * self.lambda) / (denom + alpha);
        if !dl.is_finite() {
            return;
        }
        let dl = dl.clamp(-limit, limit);
        self.lambda += dl;
        for (i, gradient) in self.ids.into_iter().zip(g) {
            nodes[i].p += gradient * dl;
        }
    }
}

struct Bend {
    // Shared edge a -> b, then opposite corners c and d in (a,b,c) and (b,a,d).
    ids: [usize; 4],
    rest_rad: f32,
    alpha: f32,
    lambda: f32,
}

// Signed rotation from the second normal to the first about the shared edge.
// Unnormalized normals scale both atan2 arguments equally. Unlike acos, this
// keeps a well-defined gradient even when the cut is perfectly flat.
fn dihedral([a, b, c, d]: [Vec3; 4]) -> Option<(f32, [Vec3; 4])> {
    let (edge, u, v) = (b - a, c - a, d - a);
    let (n1, n2) = (edge.cross(u), v.cross(edge));
    let l2 = edge.length_squared();
    let (s1, s2) = (n1.length_squared(), n2.length_squared());
    // Require an edge and two altitudes longer than a micrometre.
    const MIN_LENGTH_SQ_M2: f32 = 1e-12;
    if !((l2 + s1 + s2).is_finite()
        && l2 > MIN_LENGTH_SQ_M2
        && s1 > l2 * MIN_LENGTH_SQ_M2
        && s2 > l2 * MIN_LENGTH_SQ_M2)
    {
        return None;
    }
    let length = l2.sqrt();
    let angle = (edge / length).dot(n2.cross(n1)).atan2(n1.dot(n2));
    let gc = n1 * (length / s1);
    let gd = n2 * (length / s2);
    let gb = -(gc * edge.dot(u) + gd * edge.dot(v)) / l2;
    Some((angle, [-gb - gc - gd, gb, gc, gd]))
}

fn fold_error(angle: f32, rest: f32) -> f32 {
    use std::f32::consts::{PI, TAU};
    let delta = angle - rest;
    if delta > PI {
        delta - TAU
    } else if delta < -PI {
        delta + TAU
    } else {
        delta
    }
}

impl Bend {
    /// `stiffen` is n² for n substeps and `gamma` the Rayleigh time over one.
    fn project(&mut self, nodes: &mut [Node], scale: f32, stiffen: f32, gamma: f32) {
        let Some((angle, mut gradients)) = dihedral(self.ids.map(|i| nodes[i].p)) else {
            return;
        };
        const MAX_TURN_RAD: f32 = 0.10;
        const MAX_MOVE_M: f32 = 0.0005;
        // Every corner counts here, pins included, so a hinge carried along
        // with its pins reads as still.
        let turned: f32 = self
            .ids
            .into_iter()
            .zip(&gradients)
            .map(|(i, g)| g.dot(nodes[i].p - nodes[i].prev))
            .sum();
        let Some((denom, max_dl)) =
            projection_bounds(nodes, self.ids, &mut gradients, MAX_MOVE_M * scale)
        else {
            return;
        };
        let limit = (MAX_TURN_RAD / denom).min(max_dl);
        let alpha = self.alpha * stiffen;
        let dl = (-fold_error(angle, self.rest_rad) - alpha * self.lambda - gamma * turned)
            / ((1. + gamma) * denom + alpha);
        if !dl.is_finite() || limit <= 0. {
            return;
        }
        let dl = dl.clamp(-limit, limit);
        self.lambda += dl;
        for (i, g) in self.ids.into_iter().zip(gradients) {
            nodes[i].p += g * dl;
        }
    }
}

#[derive(Default, Clone, Copy, serde::Serialize)]
pub(super) struct Stats {
    pub steps: u32,
    pub min_cloth_body_gap_mm: Option<f32>,
    pub body_hits: u32,
    pub self_hits: u32,
    // Outer faces moved back outside the skirt, and the closest they came.
    pub layer_hits: u32,
    pub min_layer_gap_mm: Option<f32>,
    pub asleep: bool,
    pub peak_mm: [f32; 4],
    pub residual_mm: f32,
    pub pinned_mm: [f32; 4],
    pub free_mm: [f32; 4],
}

#[derive(Clone, Copy)]
struct Presented {
    display_gen: u64,
    inv: Affine3A,
    panels: usize,
}

// What a swept pass does with a pair that crossed.
#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum Response {
    #[default]
    Push,
    PutBackFree,
    PutBackAll,
}

// Sweep and prune along x over the outer faces of one sheet, so a layer query
// boxes only the faces that can be in reach.
#[derive(Default)]
struct Prune {
    faces: Range<usize>,
    // (low x, highest x up to here, face), ordered by low x.
    sorted: Vec<(f32, f32, u16)>,
    // The last query's faces, in index order.
    near: Vec<u16>,
    // Box pairs compared.
    #[cfg(test)]
    checks: usize,
    #[cfg(test)]
    sorts: usize,
    // Test every face, as the solver did before pruning.
    #[cfg(test)]
    brute: bool,
}

impl Prune {
    fn reserve(&mut self, faces: usize) {
        self.sorted.reserve_exact(faces);
        self.near.reserve_exact(faces);
    }

    // One index serves every inner sheet until the outer bounds change.
    // Build it lazily so a sheet rejected by the coarse box costs no sort.
    fn invalidate(&mut self, faces: Range<usize>) {
        self.faces = faces;
        self.sorted.clear();
    }

    fn sort(&mut self, bounds: &[Bounds]) {
        #[cfg(test)]
        {
            self.sorts += 1;
        }
        // `apart` never rejects a NaN side, so neither may the prune.
        self.sorted.extend(self.faces.clone().map(|f| {
            let (lo, hi) = bounds[f];
            let lo = if lo.x.is_nan() {
                f32::NEG_INFINITY
            } else {
                lo.x
            };
            let hi = if hi.x.is_nan() { f32::INFINITY } else { hi.x };
            (lo, hi, f as u16)
        }));
        self.sorted.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
        let mut highest = f32::NEG_INFINITY;
        for entry in &mut self.sorted {
            highest = highest.max(entry.1);
            entry.1 = highest;
        }
    }

    /// The sorted faces numbered `first` or higher whose box is within `reach`
    /// of `under`, left in `near` in index order.
    fn query(&mut self, bounds: &[Bounds], under: Bounds, reach: f32, first: usize) {
        self.near.clear();
        #[cfg(test)]
        if self.brute {
            self.checks += self.faces.end - first;
            self.near.extend(
                (first..self.faces.end)
                    .filter(|&f| !apart(bounds[f], under, reach))
                    .map(|f| f as u16),
            );
            return;
        }
        if self.sorted.is_empty() {
            self.sort(bounds);
        }
        // Both cuts use the same x comparisons as `apart`, so they only drop
        // faces it would reject.
        let start = self
            .sorted
            .partition_point(|&(_, highest, _)| highest + reach < under.0.x);
        #[allow(clippy::neg_cmp_op_on_partial_ord)]
        let end = self
            .sorted
            .partition_point(|&(low, ..)| !(low - reach > under.1.x));
        for &(.., face) in self.sorted.get(start..end).unwrap_or_default() {
            if usize::from(face) < first {
                continue;
            }
            #[cfg(test)]
            {
                self.checks += 1;
            }
            if !apart(bounds[usize::from(face)], under, reach) {
                self.near.push(face);
            }
        }
        self.near.sort_unstable();
    }
}

// Faces around each node, in compressed sparse rows.
#[derive(Default)]
struct Incident {
    // Node `i` owns `faces[start[i]..start[i + 1]]`.
    start: Vec<u32>,
    faces: Vec<u16>,
    // The face count these rows were built from.
    of: usize,
}

impl Incident {
    fn new(faces: &[Face], nodes: usize) -> Self {
        let mut start = vec![0_u32; nodes + 1];
        for &i in faces.iter().flatten() {
            start[i + 1] += 1;
        }
        for i in 0..nodes {
            start[i + 1] += start[i];
        }
        let mut next = start.clone();
        let mut rows = vec![0; start[nodes] as usize];
        for (f, ids) in faces.iter().enumerate() {
            for &i in ids {
                rows[next[i] as usize] = f as u16;
                next[i] += 1;
            }
        }
        Self {
            start,
            faces: rows,
            of: faces.len(),
        }
    }

    fn fits(&self, faces: usize, nodes: usize) -> bool {
        self.of == faces && self.start.len() == nodes + 1
    }

    fn of_node(&self, i: usize) -> &[u16] {
        &self.faces[self.start[i] as usize..self.start[i + 1] as usize]
    }
}

/// The inner face of a run of layer pairs, facing out of the body.
#[derive(Default)]
struct Under {
    face: Option<u16>,
    points: [Vec3; 3],
    // A corner moved since the last layer pass.
    moved: bool,
    // Its normal, and how far along it the face reaches.
    out: Option<(Vec3, f32, f32)>,
}

impl Under {
    fn new(face: u16, points: [Vec3; 3]) -> Self {
        Self {
            face: Some(face),
            points,
            moved: false,
            out: threadfit::outward(points).map(|out| {
                let (low, high) = threadfit::span(points, out);
                (out, low, high)
            }),
        }
    }

    /// Whether `threadfit::layer_gap` stops at its first test for this pair:
    /// the outer face is already in front by `limit`, or too far behind.
    fn clears(&self, over: [Vec3; 3], limit: f32, reach: f32) -> bool {
        self.out.is_none_or(|(out, low, high)| {
            let (near, far) = threadfit::span(over, out);
            near - high >= limit || low - far > reach
        })
    }
}

// A face's unit normal as wound, and as `layer_faces` turns it when the face is
// the inner one of a pair.
type Normals = Option<[Vec3; 2]>;

#[cfg(test)]
#[derive(Debug, PartialEq)]
enum SweepEvent {
    Pair {
        pass: u32,
        outer: usize,
        inner: usize,
    },
    Query {
        kind: usize,
        ids: [usize; 4],
        hit: bool,
    },
}

/// Parts of a step that the benchmark times. A phase also counts toward every
/// phase it runs inside.
#[derive(Clone, Copy, Debug)]
enum Phase {
    Substeps,
    Sweep,
    NodeFit,
    ProjectFaces,
    Retry,
    OrderLayers,
    LimitStrain,
    Mend,
}

/// What a step spent and did.
#[cfg(test)]
#[derive(Default, Clone, Copy, Debug)]
struct Probe {
    phase_s: [f64; Phase::Mend as usize + 1],
    mend_sweeps: usize,
    retries: usize,
    strain_rounds: usize,
    // Ordered pairs boxed within the layer reach, and whether to count them.
    near_pairs: usize,
    // Layer pair lists made with a margin.
    listings: usize,
    count_pairs: bool,
}

#[derive(Default)]
pub(super) struct Cloth {
    nodes: Vec<Node>,
    display: Vec<Vec3>,
    links: Vec<Link>,
    // The in-plane links in the same order, and the link count they came from.
    yarns: Vec<Yarn>,
    yarns_of: usize,
    shears: Vec<Shear>,
    bends: Vec<Bend>,
    tethers: Vec<Tether>,
    cadence: Cadence,
    #[cfg(test)]
    bend_evals: usize,
    #[cfg(test)]
    layer_scans: usize,
    #[cfg(test)]
    probe: Probe,
    // Skip nothing that only saves time, for comparison.
    #[cfg(test)]
    exhaustive: bool,
    faces: Vec<Face>,
    // Face range of each layer, indexed by Layer.
    sheets: [Range<usize>; LAYERS.len()],
    // Reused every step so the solver never allocates once warm.
    bounds: Vec<Bounds>,
    // Layer pairs that can come within reach, and the display positions they
    // were listed at. Empty positions mean the list is out of date.
    pairs: Vec<(u16, u16)>,
    listed_at: Vec<Vec3>,
    // Display positions before one `mend` sweep.
    unmended: Vec<Vec3>,
    prune: Prune,
    incident: Incident,
    // Face normals where the substep started, and where the nodes are now.
    from_normals: Vec<Normals>,
    to_normals: Vec<Normals>,
    // Nodes moved since the swept boxes of their faces were last all current.
    stale: Vec<bool>,
    boxes: Vec<(Bounds, Face)>,
    lanes: Vec<[Vec4; 5]>,
    before: Vec<Vec3>,
    // Where each node started the current substep, for swept layer contact,
    // and the last inner face that queried it.
    from: Vec<Vec3>,
    queried: Vec<u32>,
    // Whether the current swept pass found a crossing, and whether it puts
    // crossing pairs back instead of pushing them.
    crossing: bool,
    response: Response,
    ccd: ccd::Scratch,
    // The swept pass running now, and the last pass in which each node crossed
    // or was moved. A later pass skips a pair with no such node since the pass
    // before it: its answer cannot have changed.
    pass: u32,
    touched: Vec<u32>,
    // Swept substeps, and each pin's last held one with its run of them.
    swept_substeps: u32,
    pin_holds: Vec<(u32, u32)>,
    // The last substep in which each node's pin, or a pin of its pair, was not
    // held where it started.
    carried: Vec<u32>,
    // Where each pin was aimed last step. Empty from a reseed to the next step.
    anchors: Vec<Vec3>,
    // A put-back carried a node out of the swept face boxes.
    escaped: bool,
    // One node, and where each substep left it.
    #[cfg(test)]
    traced: Option<(usize, Vec<Vec3>)>,
    // Query and count, but leave the nodes where they are.
    #[cfg(test)]
    sweep_dry: bool,
    // Crossings still there at the end of a substep.
    #[cfg(test)]
    ccd_left: usize,
    // Free nodes and pins put back at the start of their substep.
    #[cfg(test)]
    put_backs: [usize; 2],
    // Farthest the swept pass left a pin behind its anchor path, and the
    // farthest one of those bounds let a pin jump in one substep, m.
    #[cfg(test)]
    pin_lag_m: f32,
    #[cfg(test)]
    pin_jump_m: f32,
    // The longest pin hold in substeps, the most rollback passes in one
    // substep and the slowest swept pass, s.
    #[cfg(test)]
    longest_hold: u32,
    #[cfg(test)]
    most_rollbacks: usize,
    #[cfg(test)]
    slowest_sweep_s: f64,
    // The benchmark times only what a player's build runs.
    #[cfg(test)]
    unaudited: bool,
    #[cfg(test)]
    sweep_s: f64,
    #[cfg(test)]
    ccd_calls: [usize; 2],
    #[cfg(test)]
    ccd_hits: [usize; 2],
    #[cfg(test)]
    sweep_trace: Option<Vec<SweepEvent>>,
    // Where each node's target, or a pin's anchor, starts and ends this step.
    paths: Vec<(Vec3, Vec3)>,
    // Where the solver left each node and its travel, before the last fit.
    solved: Vec<(Vec3, Vec3, Vec3)>,
    // How far body clearance has pushed each vertex in this fit.
    pushed: Vec<Vec3>,
    // Nodes the last tether pass pulled back.
    held: Vec<bool>,
    // When each display node last moved and each face was last found clear of
    // the body, counted in moves. A clear face nobody moved needs no test.
    moves: u32,
    moved: Vec<u32>,
    cleared: Vec<u32>,
    // Moves made when the last layer pass began. It settled every pair that
    // has not moved since.
    ordered: u32,
    // Indexed by Layer.
    weaves: [Weave; LAYERS.len()],
    clearance_m: [f32; LAYERS.len()],
    // Anchor poses at the start of the current quiet window, or at the last
    // far-hold reseed.
    still: Vec<Anchor>,
    still_shifts: Shifts,
    // World-space patch motion never changes a layer seat or pelvis transport.
    pub shifts: Shifts,
    // Wind when that window opened, in m/s^2.
    still_wind: Vec3,
    quiet: u32,
    calm: u32,
    far: bool,
    far_fitted: bool,
    far_measured: bool,
    display_settled: bool,
    asleep_measured: bool,
    display_gen: u64,
    presented: Mutex<Option<Presented>>,
    #[cfg(test)]
    reseeds: u64,
    #[cfg(test)]
    mesh_uploads: AtomicU64,
    #[cfg(test)]
    normal_rebuilds: AtomicU64,
    old: Option<Body>,
    // Anchors at the last fixed step, by slot. The generated pattern uses one
    // slot per layer. Authored garments may also hang from an arm.
    seats: [Transform; SEATS],
    slots: usize,
    // Authored garments keep their cut: a welded shell would push itself apart.
    no_self: bool,
    surfaces: Vec<Surface>,
    pub stats: Stats,
    pub gap_mm: Option<f32>,
    /// World acceleration in m/s^2, on top of gravity.
    pub wind: Vec3,
    panels: Vec<(Handle<Mesh>, Range<usize>)>,
    pub entity: Option<Entity>,
}

impl Cloth {
    pub fn install(world: &mut World, owner: Entity) -> Self {
        let mut c = Self::pattern();
        // The solver owns the gate. Studio owns the individual layers below
        // it, so recovering from a bad pose never undoes a wardrobe edit.
        let group = world
            .spawn((ChildOf(owner), Transform::default(), Visibility::Hidden))
            .id();
        c.entity = Some(group);
        let profile = world.resource::<Studio>().profile.clone();
        let rim = world.resource::<RimLight>();
        let (rim_fill, rim_key) = (rim.fill, rim.key);
        let style = *world.resource::<silk::RenderStyleMode>() as u32;
        for (layer, group_name, paint, visible) in [
            (Layer::Skirt, "outerwear", "primary", profile.layers.jacket),
            (Layer::Scarf, "scarf", "secondary", profile.layers.scarf),
            (Layer::Sleeve, "jacket", "secondary", profile.layers.jacket),
            (Layer::Jacket, "jacket", "primary", profile.layers.jacket),
        ] {
            // Each layer is contiguous in the pattern and has no triangles
            // crossing into another layer. Keep the physics topology shared.
            let start = c.nodes.iter().position(|n| n.layer == layer).unwrap();
            let count = c.nodes[start..]
                .iter()
                .take_while(|n| n.layer == layer)
                .count();
            let range = start..start + count;
            let mut mesh = Mesh::new(
                PrimitiveTopology::TriangleList,
                RenderAssetUsages::default(),
            );
            mesh.insert_indices(Indices::U32(
                c.faces
                    .iter()
                    .filter(|ids| range.contains(&ids[0]))
                    .flatten()
                    .map(|&i| (i - start) as u32)
                    .collect(),
            ));
            mesh.insert_attribute(Mesh::ATTRIBUTE_POSITION, vec![[0.; 3]; count]);
            mesh.insert_attribute(Mesh::ATTRIBUTE_NORMAL, vec![[0., 1., 0.]; count]);
            mesh.insert_attribute(Mesh::ATTRIBUTE_UV_0, Self::uvs(layer, count));
            let handle = world.resource_mut::<Assets<Mesh>>().add(mesh);
            let (color, shade, highlight) = fitting::colors(paint, profile.palette).unwrap();
            let weave = if matches!(layer, Layer::Scarf | Layer::Jacket) {
                "wool"
            } else {
                "cotton"
            };
            let mat = world.resource_mut::<Assets<Silk>>().add(Silk {
                fabric: silk::fabric(weave, CLOTH),
                under: fitting::under(profile.palette.skin, None),
                color,
                shade,
                highlight,
                rim_fill,
                rim_key,
                kind: CLOTH,
                style,
                ..default()
            });
            world.spawn((
                ChildOf(group),
                Mesh3d(handle.clone()),
                MeshMaterial3d(mat),
                GltfMaterialName(format!("{group_name}.{paint}")),
                if visible {
                    Visibility::Inherited
                } else {
                    Visibility::Hidden
                },
                NoFrustumCulling,
            ));
            c.panels.push((handle, range));
        }
        c
    }

    // The closed skirt mirrors U at half way, so its seam quad never sweeps
    // the whole sheet backwards.
    fn uvs(layer: Layer, count: usize) -> Vec<[f32; 2]> {
        let cols = if layer == Layer::Skirt { COLS } else { 4 };
        (0..count)
            .map(|i| {
                let x = (i % cols) as f32;
                let u = if layer == Layer::Skirt {
                    1. - (2. * x / cols as f32 - 1.).abs()
                } else {
                    x / (cols - 1) as f32
                };
                [u, (i / cols) as f32 / (ROWS - 1) as f32]
            })
            .collect()
    }

    fn pattern() -> Self {
        Self::woven(LAYERS.map(Layer::weave))
    }

    fn woven(weaves: [Weave; LAYERS.len()]) -> Self {
        let mut c = Self {
            weaves,
            clearance_m: LAYERS.map(Layer::clearance_m),
            still: Vec::with_capacity(21),
            slots: LAYERS.len(),
            ..default()
        };
        for layer in LAYERS {
            let bend_alpha = weaves[layer as usize].bend_alpha;
            let closed = layer == Layer::Skirt;
            let cols = if closed { COLS } else { 4 };
            let start = c.nodes.len();
            let sheet = c.faces.len();
            let at = |x: usize, y: usize| start + y * cols + x % cols;
            for y in 0..ROWS {
                let v = y as f32 / (ROWS - 1) as f32;
                for x in 0..cols {
                    let u = x as f32 / (cols - 1) as f32 - 0.5;
                    let theta = std::f32::consts::TAU * x as f32 / COLS as f32;
                    let local = match layer {
                        Layer::Skirt => Vec3::new(
                            theta.sin() * (0.201 + 0.079 * v),
                            0.05 - 0.38 * v,
                            theta.cos() * (0.154 + 0.088 * v),
                        ),
                        Layer::Scarf => Vec3::new(0.065 * u, 0.075 - 0.31 * v, -0.136 - 0.045 * v),
                        Layer::Sleeve => Vec3::new(0.065 * u, -0.115 * v, -0.047),
                        Layer::Jacket => Vec3::new(0.272 * u, 0.055 - 0.244 * v, 0.221 - 0.057 * v),
                    };
                    let i = c.nodes.len();
                    c.nodes.push(Node {
                        layer,
                        slot: layer as u8,
                        outward: layer.outward(local),
                        local,
                        target: Vec3::ZERO,
                        free: y != 0,
                        authored: false,
                        p: Vec3::ZERO,
                        prev: Vec3::ZERO,
                    });
                    if y > 0 && (closed || x + 1 < cols) {
                        let j = at(x + 1, y);
                        let k = at(x, y - 1);
                        let l = at(x + 1, y - 1);
                        c.faces.extend([[i, j, k], [k, j, l]]);
                    }
                }
            }
            c.sheets[layer as usize] = sheet..c.faces.len();
            // Cyclically rotate the second face to start on its row edge.
            // This also works at the welded seam and the mirrored UV fold.
            for &[first, [k, j, l]] in c.faces[sheet..].as_chunks::<2>().0 {
                for ids in [first, [l, k, j]] {
                    if let Some(shear) = Shear::cut(ids, &c.nodes) {
                        c.shears.push(shear);
                    }
                }
            }
            if let Some(compliance) = weaves[layer as usize].angular_compliance {
                // Match reversed half-edges in face order, including the welded
                // skirt seam. Unmatched edges are the open boundaries.
                let mut pending = BTreeMap::new();
                for &[i, j, k] in &c.faces[sheet..] {
                    for [a, b, opposite] in [[i, j, k], [j, k, i], [k, i, j]] {
                        let Some(other) = pending.remove(&(b, a)) else {
                            pending.insert((a, b), opposite);
                            continue;
                        };
                        let ids = [a, b, opposite, other];
                        let cut = ids.map(|id| c.nodes[id].local);
                        let Some((rest_rad, _)) = dihedral(cut) else {
                            continue;
                        };
                        // Discrete Shells uses the sum of the two triangle areas.
                        let [p, q, r, s] = cut;
                        let edge = q - p;
                        let area = 0.5 * (edge.cross(r - p).length() + edge.cross(s - p).length());
                        let weight = 3. * edge.length_squared() / area;
                        c.bends.push(Bend {
                            ids,
                            rest_rad,
                            alpha: compliance / (weight * H * H),
                            lambda: 0.,
                        });
                    }
                }
            }
            for x in 0..cols {
                let mut length = 0.;
                for y in 1..ROWS {
                    let (node, above) = (at(x, y), at(x, y - 1));
                    length += c.nodes[node].local.distance(c.nodes[above].local);
                    c.tethers.push(Tether {
                        node,
                        pin: at(x, 0),
                        length,
                    });
                }
            }
            let mut link = |a: usize, b: usize, compliance: f32, in_plane: bool| {
                let length = c.nodes[a].local.distance(c.nodes[b].local);
                c.links.push(Link {
                    a,
                    b,
                    length,
                    in_plane,
                    alpha: compliance / (H * H),
                    lambda: 0.,
                });
            };
            for y in 0..ROWS {
                for x in 0..cols {
                    let i = at(x, y);
                    if y > 0 {
                        link(i, at(x, y - 1), 0.000001, true);
                    }
                    if y > 1 {
                        link(i, at(x, y - 2), bend_alpha, false);
                    }
                    if closed || x + 1 < cols {
                        link(i, at(x + 1, y), 0.000003, true);
                        if y > 0 {
                            link(i, at(x + 1, y - 1), 0.000012, true);
                            link(at(x + 1, y), at(x, y - 1), 0.000012, true);
                        }
                    }
                    if closed || x + 2 < cols {
                        link(i, at(x + 2, y), bend_alpha, false);
                    }
                }
            }
        }
        // The active set can change completely on a kick. Reserve all scratch
        // once, including the worst case where every ordered pair is near.
        let vertices = c.nodes.len();
        let faces = c.faces.len();
        assert!(u16::try_from(faces).is_ok());
        let count = |layer: Layer| c.sheets[layer as usize].len();
        let pairs = ORDER
            .into_iter()
            .map(|(outer, inners)| count(outer) * inners.iter().copied().map(count).sum::<usize>())
            .sum();
        c.pairs.reserve_exact(pairs);
        c.ccd.reserve();
        c.before.reserve_exact(vertices);
        c.from.reserve_exact(vertices);
        c.queried.reserve_exact(vertices);
        c.touched.reserve_exact(vertices);
        c.pin_holds.reserve_exact(vertices);
        c.carried.reserve_exact(vertices);
        c.anchors.reserve_exact(vertices);
        c.paths.reserve_exact(vertices);
        c.solved.reserve_exact(vertices);
        c.pushed.reserve_exact(vertices);
        c.held.reserve_exact(vertices);
        c.display.reserve_exact(vertices);
        c.moved.reserve_exact(vertices);
        c.cleared.reserve_exact(faces);
        c.bounds.reserve_exact(faces);
        c.boxes.reserve_exact(faces);
        c.lanes.reserve_exact(faces.div_ceil(4));
        c.reserve_sweep();
        c
    }

    fn reserve_sweep(&mut self) {
        let (nodes, faces) = (self.nodes.len(), self.faces.len());
        self.prune.reserve(faces);
        self.incident = Incident::new(&self.faces, nodes);
        self.from_normals.reserve_exact(faces);
        self.to_normals.reserve_exact(faces);
        self.stale.reserve_exact(nodes);
        self.listed_at.reserve_exact(nodes);
        self.unmended.reserve_exact(nodes);
        self.index_yarns();
    }

    // Built at startup. Only a test changes the links afterwards.
    fn index_yarns(&mut self) {
        if self.yarns_of == self.links.len() {
            return;
        }
        self.yarns_of = self.links.len();
        self.yarns.clear();
        let in_plane = self.links.iter().filter(|l| l.in_plane);
        self.yarns.extend(in_plane.map(|l| Yarn {
            a: l.a as u32,
            b: l.b as u32,
            length: l.length,
        }));
    }

    #[cfg(not(test))]
    const fn exhaustive(&self) -> bool {
        false
    }

    #[cfg(test)]
    const fn exhaustive(&self) -> bool {
        self.exhaustive
    }

    // Slots 0 to 3 are the layer seats. 4 to 7 are left and right upper arm,
    // then left and right forearm.
    fn seat(slot: u8, a: &[Anchor]) -> Transform {
        let joint = match slot {
            0 => 2,
            1 | 3 => 0,
            2 | 6 => 9 + ELBOW,
            4 => 9 + ARM,
            5 => 9 + SIDE + ARM,
            _ => 9 + SIDE + ELBOW,
        };
        let mut anchor = a[joint].pose;
        if slot == 2 {
            anchor.translation = anchor.translation.lerp(a[9 + HAND].pose.translation, 0.85);
        }
        anchor
    }

    fn seats_at(&self, a: &[Anchor]) -> [Transform; SEATS] {
        std::array::from_fn(|slot| {
            if slot < self.slots {
                Self::seat(slot as u8, a)
            } else {
                default()
            }
        })
    }

    fn guide(n: &Node, anchor: Transform, a: &[Anchor], shifts: &Shifts) -> Vec3 {
        if n.rigid() {
            return anchor.translation + anchor.rotation * n.local * anchor.scale.y;
        }
        // The knee lift is measured in the pelvis frame.
        let local = if n.layer == Layer::Skirt && n.slot == 0 {
            // A garment's own waist may stand above the pattern's.
            let lowest = if n.authored { 0. } else { f32::NEG_INFINITY };
            threadfit::drape(n.local, a, lowest)
        } else {
            n.local
        };
        let mut guide = anchor.translation + anchor.rotation * local * anchor.scale.y;
        if !n.free {
            // Only outward movement on the affected face moves a seam.
            let side = usize::from(local.x < 0.);
            let forward = anchor.rotation * Vec3::Z;
            match n.layer {
                Layer::Jacket if n.outward.z > 0. => {
                    guide += forward * shifts[side].dot(forward).max(0.)
                }
                Layer::Skirt if local.z < 0. => {
                    // Taper to zero at the side seam. A full step there
                    // stretches the cross links and pulls the front row back.
                    let rear = -n.layer.outward(local).z;
                    guide += forward * shifts[2 + side].dot(forward).min(0.) * rear;
                }
                _ => {}
            }
        }
        guide
    }

    pub fn reset(&mut self) {
        self.old = None;
        self.far_fitted = false;
        self.far_measured = false;
        self.cadence = Cadence::default();
        self.display_gen = self.display_gen.wrapping_add(1);
        *self.presented.lock().unwrap() = None;
        self.wake();
    }

    fn wake(&mut self) {
        self.still.clear();
        self.quiet = 0;
        self.calm = 0;
        self.stats.asleep = false;
        self.display_settled = false;
        self.asleep_measured = false;
    }

    fn anchors_still(&self, to: &[Anchor]) -> bool {
        let from = &self.still;
        if from.len() != to.len() || to.len() <= 2 {
            return false;
        }
        let shift = STILL_SHIFT_M * to[2].pose.scale.y;
        if self
            .shifts
            .iter()
            .zip(self.still_shifts)
            .any(|(a, b)| a.distance(b) > shift)
        {
            return false;
        }
        // 1 - |cos(angle / 2)| for a small angle.
        let turn = STILL_TURN_RAD * STILL_TURN_RAD / 8.;
        from.iter().zip(to).all(|(from, to)| {
            from.pose.translation.distance(to.pose.translation) <= shift
                && 1. - from.pose.rotation.dot(to.pose.rotation).abs() <= turn
                && (from.pose.scale - to.pose.scale).abs().max_element() <= 1e-4
        })
    }

    // Count steps since the anchors or the wind last left the quiet window. Comparing
    // with where the window opened means a slow creep still wakes the cloth.
    fn watch(&mut self, a: &[Anchor]) {
        let still = self.still_wind.distance(self.wind) <= STILL_WIND_MPS2 && self.anchors_still(a);
        if still {
            self.quiet = self.quiet.saturating_add(1);
        } else {
            self.wake();
            self.still.extend_from_slice(a);
            self.still_shifts = self.shifts;
            self.still_wind = self.wind;
        }
    }

    // Distance to the nearest camera, or None to always solve in full.
    pub fn set_camera_distance(&mut self, distance_m: Option<f32>) {
        let was_far = self.far;
        self.far = holds(self.far, distance_m);
        if self.far != was_far {
            self.far_fitted = false;
            self.far_measured = false;
            self.display_settled = false;
            self.asleep_measured = false;
            if !self.far {
                self.still.clear();
            }
        }
    }

    pub fn reseed(&mut self, a: &[Anchor]) {
        self.wake();
        self.cadence = Cadence::default();
        #[cfg(test)]
        {
            self.reseeds += 1;
        }
        let body = threadfit::envelope(a, &self.shifts);
        let reach = Reach::new(&body, &body);
        for n in &mut self.nodes {
            n.target = Self::guide(n, Self::seat(n.slot, a), a, &self.shifts);
            n.p = if n.rigid() {
                n.target
            } else {
                Self::fit(&body, &reach, n.target)
            };
        }
        // Fit positions only. The pattern's cut lengths survive every reset.
        self.fit_solver(&body, &reach);
        for n in &mut self.nodes {
            n.prev = n.p;
        }
        self.pin_holds.clear();
        self.anchors.clear();
        self.old = Some(body);
        self.seats = self.seats_at(a);
        self.display_gen = self.display_gen.wrapping_add(1);
    }

    #[cfg(not(test))]
    fn timed<R>(&mut self, _: Phase, work: impl FnOnce(&mut Self) -> R) -> R {
        work(self)
    }

    #[cfg(test)]
    fn timed<R>(&mut self, phase: Phase, work: impl FnOnce(&mut Self) -> R) -> R {
        let began = std::time::Instant::now();
        let done = work(self);
        self.probe.phase_s[phase as usize] += began.elapsed().as_secs_f64();
        done
    }

    fn fit_solver(&mut self, body: &Body, reach: &Reach) {
        self.display.clear();
        self.display.extend(self.nodes.iter().map(|n| n.p));
        let material = !self.shears.is_empty() && !self.far;
        let layer_hits = self.stats.layer_hits;
        let mut hits = self.timed(Phase::ProjectFaces, |c| {
            c.project_faces(body, reach, true, material)
        });
        // A trapped face can flip and drive an outer layer through a seam.
        // Retry from the unrelaxed positions with the original contact cap.
        if material && self.overlong(body.hips.scale.y) {
            self.display.clear();
            self.display.extend(self.nodes.iter().map(|n| n.p));
            self.stats.layer_hits = layer_hits;
            #[cfg(test)]
            {
                self.probe.retries += 1;
            }
            hits = self.timed(Phase::Retry, |c| c.project_faces(body, reach, true, false));
        }
        self.stats.body_hits += hits;
        self.timed(Phase::NodeFit, |c| c.fit_shown(body, reach));
        self.timed(Phase::Mend, |c| c.mend(body, reach));
        if material {
            self.timed(Phase::LimitStrain, |c| c.limit_strain(body, reach));
        }
        for (n, &p) in self.nodes.iter_mut().zip(&self.display) {
            n.p = p;
        }
    }

    // Faces stop at three quarters of the margin. Finish corners that a second
    // capsule left a few hundredths short.
    fn fit_shown(&mut self, body: &Body, reach: &Reach) {
        self.moves += 1;
        for (i, p) in self.display.iter_mut().enumerate() {
            if self.nodes[i].rigid() {
                continue;
            }
            let fitted = Self::fit(body, reach, *p);
            if fitted != *p {
                self.pushed[i] += fitted - *p;
                *p = fitted;
                self.moved[i] = self.moves;
            }
        }
    }

    // Contacts push after the last weave pass, and `mend` only closes links at
    // the tear cap, so swinging arms left the sleeve and skirt drawn out.
    // Shorten them again, pins included, and let contact answer each round. A
    // weave that was never pulled far keeps its fit.
    fn limit_strain(&mut self, body: &Body, reach: &Reach) {
        // Rest-length ratios: what starts the pass, what a sweep aims for and
        // what ends it early.
        const TRIGGER: f32 = 1.08;
        const CAP: f32 = 1.025;
        const DONE: f32 = 1.08;
        const ROUNDS: usize = 16;
        const SWEEPS: usize = 2;
        const RELAXATION: f32 = 0.8;
        // Rounds between layer scans. The last round always scans, and an
        // early exit after unscanned moves runs one more round that does.
        const ORDER_EVERY: usize = 4;
        let scale = body.hips.scale.y;
        self.index_yarns();
        if !self.stretched(scale * TRIGGER) {
            return;
        }
        let contact = if self.exhaustive() {
            Reach::padded(body, body, f32::INFINITY)
        } else {
            Reach::rounded(body)
        };
        let mut dirty_layers = false;
        let mut finishing = false;
        for round in 1..=ROUNDS {
            #[cfg(test)]
            {
                self.probe.strain_rounds += 1;
            }
            let mut changed = false;
            for _ in 0..SWEEPS {
                for l in &self.yarns {
                    let [a, b] = l.ends();
                    let d = self.display[a] - self.display[b];
                    let cap = l.length * scale * CAP;
                    if d.length_squared() > cap * cap {
                        let len = d.length();
                        let correction = d * (RELAXATION * (1. - cap / len));
                        // A broken endpoint must not drag the other with it.
                        if !len.is_finite() || !correction.is_finite() {
                            continue;
                        }
                        let share = pin_shares(&self.nodes, [a, b]);
                        self.display[a] -= correction * share[0];
                        self.display[b] += correction * share[1];
                        self.moves += 1;
                        self.moved[a] = self.moves;
                        self.moved[b] = self.moves;
                        changed = true;
                    }
                }
            }
            changed |= self.hold_shown(scale);
            for face in 0..self.faces.len() {
                changed |= self.clear_face(face, body, reach, false);
            }
            let scan = finishing || round % ORDER_EVERY == 0 || round == ROUNDS;
            if scan {
                changed |= self.timed(Phase::OrderLayers, |c| c.order_layers(scale, false));
                finishing = false;
            }
            // As in `fit_solver`, finish corners the faces left short.
            self.moves += 1;
            for (i, p) in self.display.iter_mut().enumerate() {
                if self.nodes.get(i).is_some_and(Node::rigid) {
                    continue;
                }
                let mut q = *p;
                Self::push_out(body, &contact, &mut q);
                if q != *p {
                    self.pushed[i] += q - *p;
                    *p = q;
                    self.moved[i] = self.moves;
                    changed = true;
                }
            }
            dirty_layers = !scan && (dirty_layers || changed);
            if !changed || !self.stretched(scale * DONE) {
                // Contacts and links answer the last scan in its own round.
                if !dirty_layers {
                    break;
                }
                finishing = true;
            }
        }
        // A contact can leave a node past its tether again.
        self.timed(Phase::Mend, |c| c.mend(body, reach));
    }

    // Whether an in-plane link is drawn past `ratio` of its cut length.
    fn stretched(&self, ratio: f32) -> bool {
        self.yarns.iter().any(|l| {
            let [a, b] = l.ends().map(|i| self.display[i]);
            a.distance_squared(b) > (l.length * ratio).powi(2)
        })
    }

    // Contact can throw neighbouring nodes to opposite sides of a limb, or push
    // one past its tether. Close such a tear and clear the body again. A thigh
    // raised into the jacket leaves no room for both, so there the body shows
    // through instead. A sound fit is left alone.
    fn mend(&mut self, body: &Body, reach: &Reach) {
        const ROUNDS: usize = 4;
        const MAX_SWEEPS: usize = 256;
        let scale = body.hips.scale.y;
        if !self.hold_shown(scale) && !self.overlong(scale) {
            return;
        }
        for round in 0..=ROUNDS {
            // Tethers go last, so no repair ends past its limit.
            for _ in 0..MAX_SWEEPS {
                if !self.overlong(scale) {
                    break;
                }
                #[cfg(test)]
                {
                    self.probe.mend_sweeps += 1;
                }
                self.unmended.clear();
                self.unmended.extend_from_slice(&self.display);
                self.hold_links(scale);
                self.hold_shown(scale);
                // A sweep that changed nothing would repeat until the limit.
                let bits = |p: &Vec3| p.to_array().map(f32::to_bits);
                let same = self.unmended.iter().map(bits);
                if !self.exhaustive() && same.eq(self.display.iter().map(bits)) {
                    break;
                }
            }
            if round == ROUNDS {
                break;
            }
            let mut clear = true;
            for face in 0..self.faces.len() {
                clear &= !self.clear_face(face, body, reach, false);
            }
            clear &= !self.timed(Phase::OrderLayers, |c| c.order_layers(scale, false));
            clear &= !self.hold_shown(scale);
            if clear {
                break;
            }
        }
    }

    // Whether contact has torn the fitted weave open somewhere.
    fn overlong(&self, scale: f32) -> bool {
        const MAX_FIT_RATIO: f32 = 1.4;
        self.links.iter().any(|l| {
            self.display[l.a].distance_squared(self.display[l.b])
                > (l.length * scale * MAX_FIT_RATIO).powi(2)
        })
    }

    // The source pose runs up to one fixed step ahead of the solver. Carry
    // every node rigidly with its layer anchor, then refit pins to the current
    // guide so strain relief cannot drag a displayed seam off its anchor.
    // Only the fixed solver copies projected positions back to its history.
    pub fn prepare_display(&mut self, a: &[Anchor], measure: bool) {
        if self.far {
            if self.far_fitted
                && self.old.is_some()
                && !self.display.is_empty()
                && self.anchors_still(a)
            {
                if measure && !self.far_measured {
                    let body = threadfit::envelope(a, &self.shifts);
                    self.measure(&body);
                    self.far_measured = true;
                }
                return;
            }
            // One static fit on pose change instead of up to four solver steps.
            // It also leaves the history at rest for when the camera returns.
            self.reseed(a);
            self.still.clear();
            self.still.extend_from_slice(a);
            self.still_shifts = self.shifts;
            self.far_fitted = true;
            if measure {
                let body = threadfit::envelope(a, &self.shifts);
                self.measure(&body);
                self.far_measured = true;
            } else {
                self.far_measured = false;
            }
            return;
        }
        if self.stats.asleep
            && self.display_settled
            && !self.display.is_empty()
            && self.anchors_still(a)
        {
            if measure && !self.asleep_measured {
                let body = threadfit::envelope(a, &self.shifts);
                self.measure(&body);
                self.asleep_measured = true;
            }
            return;
        }
        let body = threadfit::envelope(a, &self.shifts);
        let reach = Reach::new(&body, &body);
        let to = self.seats_at(a);
        let carry: [_; SEATS] = std::array::from_fn(|slot| {
            let (from, to) = (self.seats[slot], to[slot]);
            let rotation = to.rotation * from.rotation.inverse();
            let scale = to.scale.y / from.scale.y;
            move |p: Vec3| to.translation + rotation * (p - from.translation) * scale
        });
        self.display.clear();
        self.display.extend(self.nodes.iter().map(|n| {
            if n.free {
                carry[usize::from(n.slot)](n.p)
            } else {
                let seat = to[usize::from(n.slot)];
                let guide = Self::guide(n, seat, a, &self.shifts);
                if n.rigid() {
                    guide
                } else {
                    Self::fit(&body, &reach, guide)
                }
            }
        }));
        self.project_faces(&body, &reach, false, false);
        self.mend(&body, &reach);
        self.display_gen = self.display_gen.wrapping_add(1);
        if measure {
            self.measure(&body);
        }
        if self.stats.asleep && self.anchors_still(a) {
            self.display_settled = true;
            self.asleep_measured = measure;
        } else {
            self.display_settled = false;
            self.asleep_measured = false;
        }
    }

    // During fitting even a pin may yield to a contact. Distribute that
    // displacement over the weave before clearance gets the final say.
    // Two-edge bend links describe curvature, not yarn length.
    fn relax_weave(&mut self, scale: f32, unfold: bool) -> bool {
        const STRETCH: f32 = 1.003;
        const COMPRESSION: f32 = 0.98;
        const RELAXATION: f32 = 1.6;
        const MAX_SWEEPS: usize = 8;
        // The skirt spans both thighs, so a stride leaves it skewed. Undo a
        // share of that before the links, which take back the strain it adds.
        const SHEAR_RELAXATION: f32 = 0.15;
        const MAX_SHEAR_MOVE_M: f32 = 0.01;
        // A weave this close to square, as a cosine, is left alone.
        const SQUARE: f32 = 0.02;
        let mut changed = false;
        for s in &self.shears {
            if self.nodes[s.ids[0]].layer != Layer::Skirt {
                continue;
            }
            let Some((cos, g)) = s.slope(s.ids.map(|i| self.display[i])) else {
                continue;
            };
            if cos.abs() < SQUARE {
                continue;
            }
            let sq: f32 = g.iter().map(|g| g.length_squared()).sum();
            let limit = MAX_SHEAR_MOVE_M * scale / g.iter().map(|g| g.length()).fold(0., f32::max);
            let dl = (-SHEAR_RELAXATION * cos / sq).clamp(-limit, limit);
            if !dl.is_finite() {
                continue;
            }
            self.moves += 1;
            for (i, g) in s.ids.into_iter().zip(g) {
                self.display[i] += g * dl;
                self.moved[i] = self.moves;
            }
            changed = true;
        }
        for _ in 0..MAX_SWEEPS {
            let mut strained = false;
            for l in &self.yarns {
                let [a, b] = l.ends();
                let d = self.display[a] - self.display[b];
                let sq = d.length_squared();
                let cap = l.length * scale * STRETCH;
                let goal = if sq > cap * cap {
                    // Another sweep only if a link still exceeds about 2%.
                    strained |= sq > cap * cap * 1.035;
                    cap
                } else if unfold
                    // The arm squeezes its sleeve against the torso. Forcing
                    // it open there flips it to the far side of the arm.
                    && self.nodes[a].layer != Layer::Sleeve
                    && sq > 1e-12 && sq < cap * cap * 0.96
                {
                    cap * COMPRESSION
                } else {
                    continue;
                };
                let correction = d * (0.5 * RELAXATION * (1. - goal / sq.sqrt()));
                self.display[a] -= correction;
                self.display[b] += correction;
                self.moves += 1;
                self.moved[a] = self.moves;
                self.moved[b] = self.moves;
                changed = true;
            }
            if !strained {
                break;
            }
        }
        changed
    }

    // Move corners behind the supporting plane. Pins are fixed for XPBD
    // but can yield here to avoid tearing at the seam during a high kick.
    // The caller seeds the display positions.
    fn project_faces(&mut self, body: &Body, reach: &Reach, relax: bool, material: bool) -> u32 {
        let mut hits = 0;
        const MATERIAL_PASSES: usize = 13;
        const UNFOLD_PASSES: usize = 5;
        const FIRST_LAYER_PASS: usize = 15;
        let fit_weave = relax && !self.shears.is_empty() && !self.far;
        let relax_passes = if fit_weave { MATERIAL_PASSES + 9 } else { 14 };
        self.index_yarns();
        self.listed_at.clear();
        self.moves = 1;
        self.ordered = 0;
        self.moved.clear();
        self.moved.resize(self.nodes.len(), 1);
        self.cleared.clear();
        self.cleared.resize(self.faces.len(), 0);
        self.pushed.clear();
        self.pushed.resize(self.nodes.len(), Vec3::ZERO);
        for pass in 0..relax_passes + 5 {
            let scale = body.hips.scale.y;
            let mut clear = if material && pass < MATERIAL_PASSES {
                !self.relax_weave(scale, pass < UNFOLD_PASSES)
            } else {
                !((relax || pass > 0) && self.hold_links(scale))
            };
            clear &= !self.hold_shown(scale);
            // Try the nearest surface twice, then escape trapped contacts
            // once before relaxing. Contact still ends every pass, so a
            // link or tether cannot leave a face inside the body.
            let wrap = pass == 2 || pass > relax_passes;
            for face in 0..self.faces.len() {
                if self.clear_face(face, body, reach, wrap) {
                    clear = false;
                    hits += 1;
                }
            }
            // Intermediate positions are still sliding over the body. Test
            // layers on entry, convergence and every late clearance pass.
            if !fit_weave || clear || pass == 0 || pass >= FIRST_LAYER_PASS {
                clear &= !self.timed(Phase::OrderLayers, |c| c.order_layers(scale, false));
            }
            if clear {
                return hits;
            }
            // The caller retries a torn fit, so spend no more scans on it.
            if material && pass + 1 >= relax_passes && self.overlong(scale) {
                return hits;
            }
        }
        // The skirt is final now. Move only the outer layers until they clear
        // both it and the body.
        for round in 0..LAYER_ROUNDS {
            let straight = round >= LAYER_ROUNDS / 2;
            let mut clear = !self.timed(Phase::OrderLayers, |c| {
                c.order_layers(body.hips.scale.y, straight)
            });
            for face in 0..self.faces.len() {
                let layer = self.nodes[self.faces[face][0]].layer;
                if self.clearance_m[layer as usize] > 0.
                    && self.clear_face(face, body, reach, false)
                {
                    clear = false;
                    hits += 1;
                }
            }
            if clear {
                break;
            }
        }
        hits
    }

    // Bring links longer than the cap back to it, shared between both ends.
    fn hold_links(&mut self, scale: f32) -> bool {
        let mut changed = false;
        for l in &self.links {
            let d = self.display[l.a] - self.display[l.b];
            let cap = l.length * scale * MAX_SHOWN_RATIO;
            if d.length_squared() > cap * cap {
                let len = d.length();
                let correction = d * (0.5 * (1. - cap / len));
                if !len.is_finite() || !correction.is_finite() {
                    continue;
                }
                let [a, b] = pin_shares(&self.nodes, [l.a, l.b]);
                self.display[l.a] -= correction * a;
                self.display[l.b] += correction * b;
                self.moves += 1;
                self.moved[l.a] = self.moves;
                self.moved[l.b] = self.moves;
                changed = true;
            }
        }
        changed
    }

    // The tethers of `hold_tethers`, over the fitted positions.
    fn hold_shown(&mut self, scale: f32) -> bool {
        let mut changed = false;
        for t in &self.tethers {
            let pin = self.display[t.pin];
            let d = self.display[t.node] - pin;
            let reach = t.length * scale * TETHER_STRETCH;
            if d.length_squared() > (reach * (1. + TETHER_SLACK)).powi(2) && d.length().is_finite()
            {
                self.display[t.node] = pin + d * (reach / d.length());
                self.moves += 1;
                self.moved[t.node] = self.moves;
                changed = true;
            }
        }
        changed
    }

    fn clear_face(&mut self, face: usize, body: &Body, reach: &Reach, wrap: bool) -> bool {
        let ids = self.faces[face];
        if ids.iter().all(|&i| self.moved[i] <= self.cleared[face]) {
            return false;
        }
        let points = ids.map(|i| self.display[i]);
        let bounds = around(points);
        // During strain relief many faces slide inside a capsule's box
        // without touching it. A separating plane along the centroid's
        // radial direction can rule them out before the full feature test.
        let center = (points[0] + points[1] + points[2]) / 3.;
        let near = body.shapes[..body.active].iter().enumerate().any(|(i, s)| {
            if reach.misses(i, bounds) {
                return false;
            }
            let axis = center - s.closest(center);
            let gap = Vec3::from(points.map(|p| (p - s.a).dot(axis))).min_element()
                - (s.b - s.a).dot(axis).max(0.);
            let margin = s.radius + THICKNESS * 0.75 + BOX_SLACK_M;
            gap <= 0. || gap * gap <= axis.length_squared() * margin * margin
        });
        let hit = near.then(|| threadfit::closest(points, body, THICKNESS * 0.75));
        let Some((_, index, normal)) = hit.flatten() else {
            self.cleared[face] = self.moves;
            return false;
        };
        let s = body.shapes[index];
        let n = &self.nodes[ids[0]];
        let normal = threadfit::support(
            body,
            index,
            normal,
            n.outward,
            n.layer == Layer::Skirt,
            wrap,
        );
        let end = (s.b - s.a).dot(normal).max(0.) + s.radius + THICKNESS;
        self.moves += 1;
        let (mut pushed, mut held) = (false, false);
        for i in ids {
            let p = &mut self.display[i];
            let push = end - (*p - s.a).dot(normal);
            if push > 0. {
                if self.nodes[i].rigid() {
                    held = true;
                    continue;
                }
                *p += normal * push;
                self.pushed[i] += normal * push;
                self.moved[i] = self.moves;
                pushed = true;
            }
        }
        // Only pins left inside is as far as this face can go.
        if held && !pushed {
            self.cleared[face] = self.moves;
            return false;
        }
        true
    }

    // Box every display face where it is now.
    fn box_faces(&mut self) {
        self.bounds.clear();
        self.bounds.extend(
            self.faces
                .iter()
                .map(|ids| around(ids.map(|i| self.display[i]))),
        );
    }

    // List the pairs in reach of the boxed faces. The list keeps a margin, so
    // it stays complete until a node drifts out of it. The caller still tests
    // the boxes of each pair, which leaves the same pairs in the same order as
    // a new list would.
    fn list_pairs(&mut self, reach: f32) {
        let held = |(p, was): (&Vec3, &Vec3)| {
            let drift = (*p - *was).abs();
            drift.cmple(Vec3::splat(PAIR_DRIFT_M)).all()
        };
        if self.listed_at.len() == self.display.len()
            && self.display.iter().zip(&self.listed_at).all(held)
        {
            return;
        }
        self.listed_at.clear();
        // Rounding could outgrow the margin out here, and a NaN has no box.
        let bounded = |p: &Vec3| p.abs().cmplt(Vec3::splat(LISTED_MAX_M)).all();
        if self.exhaustive() || !self.display.iter().all(bounded) {
            self.pair_layers(reach);
            return;
        }
        #[cfg(test)]
        {
            self.probe.listings += 1;
        }
        self.pair_layers(reach + PAIR_MARGIN_M);
        self.listed_at.extend_from_slice(&self.display);
    }

    // Face indices for nearby (outer, inner) pairs. Bounds reject almost all
    // pairs while the layers hang apart.
    fn pair_layers(&mut self, reach: f32) {
        let none = (Vec3A::INFINITY, Vec3A::NEG_INFINITY);
        let sheet = |layer: Layer| {
            let faces = self.sheets[layer as usize].clone();
            self.bounds[faces].iter().copied().fold(none, joined)
        };
        self.pairs.clear();
        for (outer, inners) in ORDER {
            if self.clearance_m[outer as usize] <= 0. {
                continue;
            }
            let outer_box = sheet(outer);
            let outers = self.sheets[outer as usize].clone();
            self.prune.invalidate(outers.clone());
            for &inner in inners {
                if apart(outer_box, sheet(inner), reach) {
                    continue;
                }
                for i in self.sheets[inner as usize].clone() {
                    if apart(outer_box, self.bounds[i], reach) {
                        continue;
                    }
                    self.prune
                        .query(&self.bounds, self.bounds[i], reach, outers.start);
                    let near = self.prune.near.iter();
                    self.pairs.extend(near.map(|&o| (o, i as u16)));
                }
            }
        }
    }

    fn layer_faces(&self, (outer, inner): (u16, u16)) -> [Face; 2] {
        let mut under = self.faces[usize::from(inner)];
        // The scarf hangs behind the body and is wound forward.
        if self.nodes[under[0]].layer == Layer::Scarf {
            under.swap(1, 2);
        }
        [self.faces[usize::from(outer)], under]
    }

    // Move an outer face outward over the inner ones. The shortest way out can
    // differ between neighbours that share corners, and they then undo each
    // other. `straight` lifts every crossing along the inner face's normal.
    fn order_layers(&mut self, scale: f32, straight: bool) -> bool {
        #[cfg(test)]
        {
            self.layer_scans += 1;
        }
        let reach = LAYER_REACH_M * scale;
        let mut hits = 0;
        let settled = std::mem::replace(&mut self.ordered, self.moves);
        // Every pair would be skipped below.
        if !self.exhaustive() && self.moved.iter().all(|&m| m <= settled) {
            return false;
        }
        self.box_faces();
        self.list_pairs(reach);
        #[cfg(test)]
        if self.probe.count_pairs {
            let near = |&&(o, i): &&(u16, u16)| {
                !apart(
                    self.bounds[usize::from(o)],
                    self.bounds[usize::from(i)],
                    reach,
                )
            };
            self.probe.near_pairs += self.pairs.iter().filter(near).count();
        }
        // Pairs come sorted by inner face, and no layer is outer and inner at
        // once, so what this pass needs of an inner face holds for its run.
        let mut under = Under::default();
        for &pair in &self.pairs {
            let [outer, inner] = self.layer_faces(pair);
            if under.face != Some(pair.1) {
                under = Under::new(pair.1, inner.map(|i| self.display[i]));
                under.moved = inner.iter().any(|&i| self.moved[i] > settled);
            }
            if !under.moved && outer.iter().all(|&i| self.moved[i] <= settled) {
                continue;
            }
            // The boxes are from the start of the pass, as the list is.
            let [o, i] = [pair.0, pair.1].map(|f| self.bounds[usize::from(f)]);
            if apart(o, i, reach) {
                continue;
            }
            let limit = self.clearance_m[self.nodes[outer[0]].layer as usize];
            // Accept half the clearance. Aiming for all of it keeps contacts
            // from flickering at the threshold.
            let over = outer.map(|i| self.display[i]);
            if !self.exhaustive() && under.clears(over, limit * 0.5, reach) {
                continue;
            }
            // A separating edge in the inner tangent plane makes the
            // triangles side by side and already beyond the clearance.
            let under = under.points;
            let normal = (under[1] - under[0]).cross(under[2] - under[0]);
            let beside = |t: [Vec3; 3]| {
                [(0, 1), (1, 2), (2, 0)].iter().any(|&(i, j)| {
                    let axis = (t[j] - t[i]).cross(normal);
                    let a = Vec3::from(under.map(|p| p.dot(axis)));
                    let b = Vec3::from(over.map(|p| p.dot(axis)));
                    let sep =
                        (a.min_element() - b.max_element()).max(b.min_element() - a.max_element());
                    sep > 0.
                        && sep * sep > (limit * 0.5 + BOX_SLACK_M).powi(2) * axis.length_squared()
                })
            };
            if beside(under) || beside(over) {
                continue;
            }
            let Some((gap, axis)) = threadfit::layer_gap(under, over, limit * 0.5, reach) else {
                continue;
            };
            let axis = if straight && gap < 0. {
                let [a, b, c] = under;
                (b - a).cross(c - a).try_normalize().unwrap_or(axis)
            } else {
                axis
            };
            let end = under
                .iter()
                .map(|p| p.dot(axis))
                .fold(f32::NEG_INFINITY, f32::max)
                + limit;
            self.moves += 1;
            for i in outer {
                let p = &mut self.display[i];
                let push = end - p.dot(axis);
                if push > 0. {
                    *p += axis * push;
                    self.moved[i] = self.moves;
                }
            }
            hits += 1;
        }
        self.stats.layer_hits += hits;
        hits > 0
    }

    // None while no ordered pair is within reach.
    fn layer_gap_mm(&mut self, scale: f32) -> Option<f32> {
        let reach = LAYER_REACH_M * scale;
        self.listed_at.clear();
        self.box_faces();
        self.pair_layers(reach);
        self.pairs
            .iter()
            .filter_map(|&pair| {
                let [outer, inner] = self.layer_faces(pair).map(|f| f.map(|i| self.display[i]));
                Some(threadfit::layer_gap(inner, outer, reach, reach)?.0 * 1000.)
            })
            .min_by(f32::total_cmp)
    }

    fn measure(&mut self, body: &Body) {
        let mut min = f32::INFINITY;
        for &ids in &self.faces {
            if let Some((gap, _, _)) = threadfit::closest(ids.map(|i| self.display[i]), body, min) {
                min = gap;
            }
        }
        let mm = min * 1000.;
        self.gap_mm = Some(mm);
        self.stats.min_cloth_body_gap_mm = Some(
            self.stats
                .min_cloth_body_gap_mm
                .map_or(mm, |old| old.min(mm)),
        );
        if let Some(gap) = self.layer_gap_mm(body.hips.scale.y) {
            let least = self.stats.min_layer_gap_mm.map_or(gap, |old| old.min(gap));
            self.stats.min_layer_gap_mm = Some(least);
        }
    }

    // Push a point out of each capsule in turn.
    #[inline]
    fn push_out(body: &Body, reach: &Reach, p: &mut Vec3) -> bool {
        let mut pushed = false;
        let mut normal = Vec3::ZERO;
        for (i, s) in body.shapes[..body.active].iter().enumerate() {
            pushed |= !reach.misses(i, ((*p).into(), (*p).into()))
                && s.push(p, THICKNESS, &mut normal, Vec3::Z);
        }
        pushed
    }

    // Fit the garment guides to the current body before pinning. Overlapping
    // capsules can alternate projections, so try escape directions only when
    // the ordinary static passes leave a measurable deficit.
    fn fit(body: &Body, reach: &Reach, mut p: Vec3) -> Vec3 {
        let clear = |q: Vec3| {
            reach
                .near(q)
                .all(|i| body.shapes[i].gap(q, THICKNESS) >= -0.00001)
        };
        for _ in 0..6 {
            if !Self::push_out(body, reach, &mut p) || clear(p) {
                return p;
            }
        }
        let mut best = None;
        for dir in [
            Vec3::X,
            Vec3::Y,
            Vec3::Z,
            Vec3::NEG_X,
            Vec3::NEG_Y,
            Vec3::NEG_Z,
        ] {
            let axis = body.hips.rotation * dir;
            let mut hi = 0.001;
            while hi < 0.25 && !clear(p + axis * hi) {
                hi *= 2.;
            }
            if !clear(p + axis * hi) {
                continue;
            }
            let mut lo = 0.;
            for _ in 0..10 {
                let mid = (lo + hi) * 0.5;
                if clear(p + axis * mid) {
                    hi = mid;
                } else {
                    lo = mid;
                }
            }
            if best.is_none_or(|(distance, _)| hi < distance) {
                best = Some((hi, p + axis * hi));
            }
        }
        best.map_or(p, |(_, v)| v)
    }

    // The body part way through a step, `t` of the way from `old` to `new`.
    fn between(old: &Body, new: &Body, t: f32) -> Body {
        let mut body = *new;
        body.active = old.active.max(new.active);
        for (shape, from) in body.shapes.iter_mut().zip(&old.shapes) {
            shape.a = from.a.lerp(shape.a, t);
            shape.b = from.b.lerp(shape.b, t);
            shape.radius = from.radius.lerp(shape.radius, t);
        }
        body
    }

    // Predict, then project every constraint, over share `index` of a fixed
    // step, counted from one. `keep` is the velocity each layer keeps.
    fn substep(
        &mut self,
        index: usize,
        [old, body]: [&Body; 2],
        swept: &Reach,
        keep: &[f32; LAYERS.len()],
        scale: f32,
    ) {
        let count = self.cadence.substeps() as f32;
        let h = H / count;
        // Compliance is stored over H squared.
        let stiffen = count * count;
        let t = index as f32 / count;
        let travel_m = MAX_TRAVEL_M * scale / count;
        self.from.clear();
        self.from.extend(self.nodes.iter().map(|n| n.p));
        for (n, &(from, to)) in self.nodes.iter_mut().zip(&self.paths) {
            let v = (n.p - n.prev).clamp_length_max(travel_m) * keep[n.layer as usize];
            let goal = from.lerp(to, t);
            n.prev = n.p;
            n.p = if n.free {
                let guide_k = self.weaves[n.layer as usize].guide_k;
                let force = Vec3::NEG_Y * 9.81 + self.wind + (goal - n.p) * guide_k;
                n.p + v + force * (h * h)
            } else {
                goal
            };
        }
        for l in &mut self.links {
            l.lambda = 0.;
        }
        for bend in &mut self.bends {
            bend.lambda = 0.;
        }
        for shear in &mut self.shears {
            shear.lambda = 0.;
        }
        let iterations = self.cadence.iterations();
        for pass in 1..=iterations {
            self.solve_links(scale, stiffen, h);
            self.solve_bends(scale, stiffen, h);
            for shear in &mut self.shears {
                shear.project(&mut self.nodes, scale, stiffen);
            }
            for (n, &(from, to)) in self.nodes.iter_mut().zip(&self.paths) {
                if n.free {
                    let goal = from.lerp(to, t);
                    let reach = self.weaves[n.layer as usize].max_offset_m * scale;
                    n.p = goal + (n.p - goal).clamp_length_max(reach);
                }
            }
            self.hold_tethers(scale);
            if !self.no_self && index == self.cadence.substeps() && pass == iterations {
                self.separate();
            }
            // The body has the last word, but its push can overrun a tether.
            self.meet_body([old, body], swept, false);
            for _ in 0..CONTACT_ROUNDS {
                if !self.hold_tethers(scale) {
                    break;
                }
                self.meet_body([old, body], swept, true);
            }
        }
        // Every substep, or an outer layer could cross between two. It runs
        // after the body and tether passes, which can pull a node back through.
        #[cfg(test)]
        let began = std::time::Instant::now();
        self.timed(Phase::Sweep, |c| c.sweep_layers(scale));
        #[cfg(test)]
        {
            let took = began.elapsed().as_secs_f64();
            self.sweep_s += took;
            self.slowest_sweep_s = self.slowest_sweep_s.max(took);
        }
        #[cfg(test)]
        for (n, &(from, to)) in self.nodes.iter().zip(&self.paths) {
            if !n.free {
                self.pin_lag_m = self.pin_lag_m.max(n.p.distance(from.lerp(to, t)));
            }
        }
        #[cfg(test)]
        if let Some((i, trace)) = &mut self.traced {
            trace.push(self.nodes[*i].p);
        }
        #[cfg(test)]
        if !self.unaudited {
            self.audit_sweep(scale);
        }
    }

    // Push free nodes out of the body. `held` limits it to those a tether has
    // just pulled back.
    fn meet_body(&mut self, [old, body]: [&Body; 2], swept: &Reach, held: bool) {
        for (n, &held_back) in self.nodes.iter_mut().zip(&self.held) {
            if !n.free || held && !held_back {
                continue;
            }
            let from = Vec3A::from(n.prev);
            let path = |p: Vec3| (from.min(p.into()), from.max(p.into()));
            let mut v = n.p - n.prev;
            let mut hit = false;
            let mut bounds = path(n.p);
            for (i, (s, before)) in body.shapes[..body.active.max(old.active)]
                .iter()
                .zip(old.shapes.iter().copied())
                .enumerate()
            {
                let start = n.p;
                if !swept.misses(i, bounds) && s.resolve(before, n.prev, &mut n.p, THICKNESS) {
                    self.stats.body_hits += 1;
                    bounds = path(n.p);
                    // Contact stops the fall into the body. The push out
                    // adds no speed of its own, or the hem bounces.
                    let out = (n.p - start).normalize_or_zero();
                    v -= out * v.dot(out).min(0.);
                    hit = true;
                }
            }
            if hit {
                n.prev = n.p - v;
            }
        }
    }

    fn solve_links(&mut self, scale: f32, stiffen: f32, h: f32) {
        for l in &mut self.links {
            let [a, b] = [&self.nodes[l.a], &self.nodes[l.b]];
            let (wa, wb) = (f32::from(a.free), f32::from(b.free));
            let d = a.p - b.p;
            let length = d.length();
            if length < 1e-8 {
                continue;
            }
            let along = d / length;
            let alpha = l.alpha * stiffen;
            let gamma = self.weaves[a.layer as usize].rayleigh_s / h;
            let stretched = along.dot((a.p - a.prev) - (b.p - b.prev));
            let dl = (l.length * scale - length - alpha * l.lambda - gamma * stretched)
                / ((1. + gamma) * (wa + wb) + alpha);
            l.lambda += dl;
            self.nodes[l.a].p += along * (wa * dl);
            self.nodes[l.b].p -= along * (wb * dl);
        }
    }

    // Pull a node straight back to its longest reach from its pin. Links alone
    // pass a pull down one row per pass and stretch when the pin moves fast.
    // Marks and reports the nodes it moved.
    fn hold_tethers(&mut self, scale: f32) -> bool {
        self.held.clear();
        self.held.resize(self.nodes.len(), false);
        let mut any = false;
        for t in &self.tethers {
            let pin = self.nodes[t.pin].p;
            let d = self.nodes[t.node].p - pin;
            let reach = t.length * scale * TETHER_STRETCH;
            if d.length_squared() > (reach * (1. + TETHER_SLACK)).powi(2) {
                self.nodes[t.node].p = pin + d * (reach / d.length());
                self.held[t.node] = true;
                any = true;
            }
        }
        any
    }

    fn solve_bends(&mut self, scale: f32, stiffen: f32, h: f32) {
        for bend in &mut self.bends {
            #[cfg(test)]
            {
                self.bend_evals += 1;
            }
            let layer = self.nodes[bend.ids[0]].layer;
            let gamma = self.weaves[layer as usize].rayleigh_s / h;
            bend.project(&mut self.nodes, scale, stiffen, gamma);
        }
    }

    // How far the body surface nearest `p` moved between two bodies.
    fn surface_travel(old: &Body, now: &Body, p: Vec3) -> Vec3 {
        let shapes = now.shapes[..now.active].iter().zip(&old.shapes);
        shapes
            .min_by(|(s, _), (t, _)| s.gap(p, 0.).total_cmp(&t.gap(p, 0.)))
            .map_or(Vec3::ZERO, |(s, was)| {
                let axis = s.b - s.a;
                let along = (s.closest(p) - s.a).dot(axis) / axis.length_squared().max(1e-12);
                (s.a - was.a).lerp(s.b - was.b, along)
            })
    }

    pub fn step(&mut self, a: &[Anchor]) -> bool {
        if self.far {
            return true;
        }
        if self.old.is_none() {
            self.reseed(a);
        }
        self.watch(a);
        if self.stats.asleep {
            self.stats.steps += 1;
            return true;
        }
        // Settle against the pose that opened the quiet window, so jitter
        // below the threshold cannot keep feeding the weave. The display
        // still carries every node to the exact source pose.
        let settling = self.quiet > SETTLE_STEPS;
        let still = std::mem::take(&mut self.still);
        let a = if settling { &still[..] } else { a };
        let shifts = if settling {
            &self.still_shifts
        } else {
            &self.shifts
        };
        let body = threadfit::envelope(a, shifts);
        let scale = a[2].pose.scale.y;
        let mut old = self.old.unwrap_or(body);
        let carry = old.transport(body.hips);
        let reach = Reach::new(&body, &body);
        self.stats.steps += 1;
        let settle = if settling { SETTLE_KEEP } else { 1. };
        self.before.clear();
        self.before.extend(self.nodes.iter().map(|n| n.p));
        let seats = self.seats_at(a);
        let speed_mps = Cadence::speed_mps(&self.seats[..self.slots], &seats[..self.slots], scale);
        self.cadence = self.cadence.at(speed_mps);
        self.seats = seats;
        let substeps = self.cadence.substeps();
        let count = substeps as f32;
        let travel_m = MAX_TRAVEL_M * scale;
        self.paths.clear();
        self.anchors.resize(self.nodes.len(), Vec3::ZERO);
        for (i, (n, anchor)) in self.nodes.iter_mut().zip(&mut self.anchors).enumerate() {
            let last = carry(n.target);
            n.target = Self::guide(n, seats[usize::from(n.slot)], a, shifts);
            n.p = carry(n.p);
            // History holds the travel of a whole step. Solve in shares of it.
            let travel = (n.p - carry(n.prev)).clamp_length_max(travel_m);
            n.prev = n.p - travel / count;
            // A pin still held when the last step ended follows its anchor, not
            // the place it was held, so its lag is measured against the anchor
            // in every substep. Any other pin starts where contact left it.
            self.paths.push(if n.free {
                (last, n.target)
            } else {
                let held = matches!(self.pin_holds.get(i), Some(&(last, _)) if last == self.swept_substeps);
                let from = if held { carry(*anchor) } else { n.p };
                *anchor = if n.rigid() {
                    n.target
                } else {
                    Self::fit(&body, &reach, n.target)
                };
                (from, *anchor)
            });
        }
        self.old = Some(body);
        self.still = still;
        let swept = Reach::new(&old, &body);
        let keep = self.weaves.map(|w| (w.damping * settle).powf(1. / count));
        let mut from = old;
        for substep in 1..=substeps {
            let to = if substep == substeps {
                body
            } else {
                Self::between(&old, &body, substep as f32 / count)
            };
            self.timed(Phase::Substeps, |c| {
                c.substep(substep, [&from, &to], &swept, &keep, scale);
            });
            from = to;
        }
        // Back to the travel of a whole step at the final pace.
        self.timed(Phase::NodeFit, |c| {
            c.solved.clear();
            c.solved.extend(c.nodes.iter_mut().map(|n| {
                let p = n.p;
                if n.free {
                    n.p = Self::fit(&body, &reach, p);
                }
                (p, (p - n.prev) * count, n.p - p)
            }));
        });
        self.fit_solver(&body, &reach);
        for ((n, &(p, travel, first)), &pushed) in
            self.nodes.iter_mut().zip(&self.solved).zip(&self.pushed)
        {
            // The weave, layers and tethers correct travel. A push out of the
            // body stops travel against it and adds only the speed of the
            // surface that made it.
            let mut v = travel + (n.p - p);
            let push = first + pushed;
            let out = push.normalize_or_zero();
            let gain = (n.p - p).dot(out).clamp(0., push.length());
            if push != Vec3::ZERO {
                let surface = Self::surface_travel(&old, &body, n.p).dot(out);
                v -= out * gain;
                v += out * (surface.clamp(0., gain) - v.dot(out)).max(0.);
            }
            n.prev = n.p - v.clamp_length_max(travel_m);
            if !n.p.is_finite() {
                return false;
            }
            let peak = &mut self.stats.peak_mm[n.layer as usize];
            *peak = peak.max(n.p.distance(n.target) * 1000.);
            for i in reach.near(n.p) {
                let deficit = -body.shapes[i].gap(n.p, THICKNESS) * 1000.;
                self.stats.residual_mm = self.stats.residual_mm.max(deficit);
                let layer = if n.free {
                    &mut self.stats.free_mm
                } else {
                    &mut self.stats.pinned_mm
                };
                layer[n.layer as usize] = layer[n.layer as usize].max(deficit);
            }
        }
        let travel = self
            .nodes
            .iter()
            .zip(&self.before)
            .map(|(n, &p)| n.p.distance(p))
            .fold(0., f32::max);
        self.calm = if settling && travel <= CALM_TRAVEL_M * scale {
            self.calm + 1
        } else {
            0
        };
        if self.calm >= CALM_STEPS {
            for n in &mut self.nodes {
                n.prev = n.p;
            }
            self.stats.asleep = true;
        }
        self.display_settled = false;
        self.asleep_measured = false;
        true
    }

    // Whether the plane of one face, or a wall standing on one of its edges,
    // keeps the other more than the contact thickness away.
    fn split(&self, face: Face, other: Face) -> bool {
        const GAP_M: f32 = THICKNESS + BOX_SLACK_M;
        let [a, b, c] = face.map(|i| self.nodes[i].p);
        let others = other.map(|i| self.nodes[i].p);
        let normal = (b - a).cross(c - a);
        let height = Vec3::from(others.map(|p| (p - a).dot(normal)));
        let limit = GAP_M * normal.length();
        if height.min_element() > limit || height.max_element() < -limit {
            return true;
        }
        [(a, b), (b, c), (c, a)].into_iter().any(|(s, e)| {
            let wall = (e - s).cross(normal);
            let out = Vec3::from(others.map(|p| (p - s).dot(wall)));
            out.min_element() > GAP_M * wall.length()
        })
    }

    // Continuous layer contact over one substep. `separate` and `order_layers`
    // only see where nodes are now, so a fast node can pass clean through a
    // face. Only a pair that changed sides reaches the tight-inclusion query.
    // One pass pushes, and only the outer layer of `ORDER` yields to it. A push
    // can fall short or carry a node through another face, so the free nodes of
    // pairs that still cross are then put back where the substep started, at
    // rest. Where that leaves a crossing the pins carried in, they are held
    // there too.
    //
    // A held pin heads for its anchor again on the next substep. It trails it by
    // at most `MAX_PIN_LAG_M`: past that it advances by the excess, and after
    // `MAX_PIN_HOLD_SUBSTEPS` it returns to the anchor. The free nodes of its
    // pair then move with it rather than staying behind. There is one put-back
    // pass per response, so a substep can end with a crossing that began in it.
    // All of this is solver state: `prepare_display` starts each drawn pin from
    // its current guide whatever the solver lag, though its `project_faces` and
    // `mend` may then still move a non-rigid pin.
    fn sweep_layers(&mut self, scale: f32) {
        self.swept_substeps = self.swept_substeps.wrapping_add(1);
        // Across response passes only node_moved can change an end normal.
        // At a new substep both endpoints may have changed.
        self.from_normals.clear();
        self.to_normals.clear();
        self.response = Response::Push;
        self.sweep_pass(scale);
        #[cfg(test)]
        if self.sweep_dry {
            return;
        }
        #[cfg(test)]
        let mut rollbacks = 0;
        let passes: [Response; MAX_PUT_BACK_PASSES] = [Response::PutBackFree, Response::PutBackAll];
        for response in passes {
            if !self.crossing {
                break;
            }
            self.response = response;
            #[cfg(test)]
            {
                rollbacks += 1;
                self.most_rollbacks = self.most_rollbacks.max(rollbacks);
            }
            self.sweep_pass(scale);
        }
        self.response = Response::Push;
    }

    fn sweep_pass(&mut self, scale: f32) {
        self.crossing = false;
        // A pushing pass and the audit test every pair.
        let all = self.response == Response::Push;
        #[cfg(test)]
        let all = all || self.sweep_dry;
        self.pass = self.pass.wrapping_add(1);
        self.touched.resize(self.nodes.len(), 0);
        let max_push_m = MAX_TRAVEL_M * scale;
        self.bounds.clear();
        for i in 0..self.faces.len() {
            let bounds = self.swept_bounds(self.faces[i]);
            self.bounds.push(bounds);
        }
        self.queried.clear();
        self.queried.resize(self.nodes.len(), 0);
        let (nodes, faces) = (self.nodes.len(), self.faces.len());
        // Built at startup. Only a test reshapes the sheets afterwards.
        if !self.incident.fits(faces, nodes) {
            self.incident = Incident::new(&self.faces, nodes);
        }
        self.from_normals.resize(faces, None);
        self.to_normals.resize(faces, None);
        self.stale.clear();
        self.stale.resize(nodes, false);
        let none = (Vec3A::INFINITY, Vec3A::NEG_INFINITY);
        for (outer, inners) in ORDER {
            if self.clearance_m[outer as usize] <= 0. {
                continue;
            }
            let outers = self.sheets[outer as usize].clone();
            self.prune.invalidate(outers.clone());
            for &inner in inners {
                let mut outer_box = self.bounds[outers.clone()]
                    .iter()
                    .copied()
                    .fold(none, joined);
                let hits = self.stats.self_hits;
                for i in self.sheets[inner as usize].clone() {
                    let mut under_box = self.bounds[i];
                    if apart(outer_box, under_box, BOX_SLACK_M) {
                        continue;
                    }
                    // The outer faces still to visit start here.
                    let mut first = outers.start;
                    while first < outers.end {
                        self.prune
                            .query(&self.bounds, under_box, BOX_SLACK_M, first);
                        first = outers.end;
                        for k in 0..self.prune.near.len() {
                            let o = usize::from(self.prune.near[k]);
                            if !(all || self.touched_since_last(o) || self.touched_since_last(i)) {
                                continue;
                            }
                            self.sweep_pair(o, i, max_push_m);
                            // Later pairs cull against these boxes, so look
                            // again for the faces after this one.
                            if std::mem::take(&mut self.escaped) {
                                self.rebound_moved();
                                under_box = self.bounds[i];
                                outer_box = self.bounds[outers.clone()]
                                    .iter()
                                    .copied()
                                    .fold(none, joined);
                                self.prune.invalidate(outers.clone());
                                first = o + 1;
                                break;
                            }
                        }
                    }
                }
                // A push can carry outer faces out of their boxes, and the
                // next sheet, or the next layer, culls against them.
                if self.stats.self_hits != hits {
                    self.prune.invalidate(outers.clone());
                    for o in outers.clone() {
                        self.bounds[o] = self.swept_bounds(self.faces[o]);
                    }
                }
            }
        }
    }

    // Whether a node of this face crossed or moved in this pass or the last.
    fn touched_since_last(&self, face: usize) -> bool {
        self.faces[face]
            .iter()
            .any(|&i| self.pass.wrapping_sub(self.touched[i]) <= 1)
    }

    // A box around a face at both ends of the substep.
    fn swept_bounds(&self, ids: Face) -> Bounds {
        joined(
            around(ids.map(|i| self.from[i])),
            around(ids.map(|i| self.nodes[i].p)),
        )
    }

    #[cfg(test)]
    fn audit_sweep(&mut self, scale: f32) {
        let kept = (self.ccd_calls, self.ccd_hits);
        let dry = std::mem::replace(&mut self.sweep_dry, true);
        self.sweep_pass(scale);
        self.sweep_dry = dry;
        self.ccd_left += self.ccd_hits.iter().sum::<usize>() - kept.1.iter().sum::<usize>();
        (self.ccd_calls, self.ccd_hits) = kept;
    }

    // Refresh the swept box of every face on a node moved since it was boxed.
    fn rebound_moved(&mut self) {
        #[cfg(test)]
        if self.prune.brute {
            for f in 0..self.faces.len() {
                self.bounds[f] = self.swept_bounds(self.faces[f]);
            }
            return;
        }
        for i in 0..self.nodes.len() {
            if !std::mem::take(&mut self.stale[i]) {
                continue;
            }
            for k in 0..self.incident.of_node(i).len() {
                let f = usize::from(self.incident.of_node(i)[k]);
                self.bounds[f] = self.swept_bounds(self.faces[f]);
            }
        }
    }

    // A swept pass moved node `i`: its faces' boxes and end normals are old.
    fn node_moved(&mut self, i: usize) {
        // Outside a pass there are no flags and nothing cached.
        let Some(stale) = self.stale.get_mut(i) else {
            return;
        };
        *stale = true;
        for &f in self.incident.of_node(i) {
            self.to_normals[usize::from(f)] = None;
        }
    }

    fn face_normals(&self, ids: Face, at: impl Fn(usize) -> Vec3) -> [Vec3; 2] {
        let [a, b, c] = ids.map(at);
        let wound = (b - a).cross(c - a).normalize_or_zero();
        // Computed, not negated, to match the swapped winding to the bit.
        let under = if self.nodes[ids[0]].layer == Layer::Scarf {
            (c - a).cross(b - a).normalize_or_zero()
        } else {
            wound
        };
        [wound, under]
    }

    // The normal of face `f` at the start and end of the substep, as `side` 0
    // wound or 1 turned for the inner face of a pair.
    fn normals(&mut self, f: usize, side: usize) -> [Vec3; 2] {
        let ids = self.faces[f];
        #[cfg(test)]
        if self.prune.brute {
            let from = self.face_normals(ids, |i| self.from[i]);
            let to = self.face_normals(ids, |i| self.nodes[i].p);
            return [from[side], to[side]];
        }
        let from = match self.from_normals[f] {
            Some(n) => n,
            None => {
                let n = self.face_normals(ids, |i| self.from[i]);
                self.from_normals[f] = Some(n);
                n
            }
        };
        let to = match self.to_normals[f] {
            Some(n) => n,
            None => {
                let n = self.face_normals(ids, |i| self.nodes[i].p);
                self.to_normals[f] = Some(n);
                n
            }
        };
        [from[side], to[side]]
    }

    fn sweep_pair(&mut self, o: usize, i: usize, max_push_m: f32) {
        #[cfg(test)]
        if let Some(trace) = &mut self.sweep_trace {
            trace.push(SweepEvent::Pair {
                pass: self.pass,
                outer: o,
                inner: i,
            });
        }
        let [outer, under] = self.layer_faces((o as u16, i as u16));
        // Both ends of the substep, facing out of the inner layer.
        let out = self.normals(i, 1);
        // Outer vertices that went behind the inner face.
        // Pins too: no push moves one, but its crossing has to be seen for the
        // put-back and the audit.
        for v in outer {
            if self.queried[v] == i as u32 + 1 {
                continue;
            }
            let height = [
                (self.from[v] - self.from[under[0]]).dot(out[0]),
                (self.nodes[v].p - self.nodes[under[0]].p).dot(out[1]),
            ];
            if !(height[0] >= 0. && height[1] < 0.) {
                continue;
            }
            self.queried[v] = i as u32 + 1;
            if self.crossed(0, [v, under[0], under[1], under[2]]) {
                let w = self.weights(v, under);
                self.lift(
                    [v, under[0], under[1], under[2]],
                    [1., -w[0], -w[1], -w[2]],
                    out[1],
                    THICKNESS - height[1],
                    max_push_m,
                );
            }
        }
        // Inner vertices that came out through the outer face. Its winding
        // can face either way, so orient it by the inner normal.
        let facing = self.normals(o, 0);
        let side = if facing[0].dot(out[0]) < 0. { -1. } else { 1. };
        for v in under {
            let height = [
                (self.from[v] - self.from[outer[0]]).dot(facing[0]) * side,
                (self.nodes[v].p - self.nodes[outer[0]].p).dot(facing[1]) * side,
            ];
            if !(height[0] <= 0. && height[1] > 0.) {
                continue;
            }
            if self.crossed(0, [v, outer[0], outer[1], outer[2]]) {
                let w = self.weights(v, outer);
                self.lift(
                    [outer[0], outer[1], outer[2], v],
                    [w[0], w[1], w[2], -1.],
                    facing[1] * side,
                    THICKNESS + height[1],
                    max_push_m,
                );
            }
        }
        // Edges that passed through each other.
        for k in 0..3 {
            for j in 0..3 {
                let [a, b] = [outer[k], outer[(k + 1) % 3]];
                let [c, d] = [under[j], under[(j + 1) % 3]];
                let ids = [a, b, c, d];
                let p0 = ids.map(|i| self.from[i]);
                let p1 = ids.map(|i| self.nodes[i].p);
                let cross = |p: [Vec3; 4]| (p[1] - p[0]).cross(p[3] - p[2]);
                let n0 = cross(p0);
                let was = (p0[0] - p0[2]).dot(n0);
                // The outer edge has to have started outside, and the two
                // lines have to have changed sides.
                // A zero or non-finite product fails both.
                if !(n0.dot(out[0]) * was > 0. && (p1[0] - p1[2]).dot(cross(p1)) * was < 0.) {
                    continue;
                }
                let swept = |x: usize, y: usize| {
                    joined(around([p0[x], p0[y], p1[x]]), around([p1[x], p1[y], p0[y]]))
                };
                if apart(swept(0, 1), swept(2, 3), BOX_SLACK_M) {
                    continue;
                }
                // Closest points of the two lines where they ended.
                let (u, v, r) = (p1[1] - p1[0], p1[3] - p1[2], p1[2] - p1[0]);
                let n = u.cross(v);
                let denom = n.length_squared().max(1e-20);
                let t = (r.cross(v).dot(n) / denom).clamp(0., 1.);
                let s = (r.cross(u).dot(n) / denom).clamp(0., 1.);
                let height = (p1[0] + u * t - (p1[2] + v * s)).dot(out[1]);
                if !height.is_finite() || height >= 0. {
                    continue;
                }
                if self.crossed(1, ids) {
                    let weights = [1. - t, t, s - 1., -s];
                    self.lift(ids, weights, out[1], THICKNESS - height, max_push_m);
                }
            }
        }
    }

    // Whether a vertex and face (`kind` 0), or two edges (`kind` 1), touched
    // on their way through the substep.
    fn crossed(&mut self, kind: usize, ids: [usize; 4]) -> bool {
        let from = ids.map(|i| self.from[i]);
        let to = ids.map(|i| self.nodes[i].p);
        // The query reports a hit for bad data, which would push good nodes.
        if !from.iter().chain(&to).all(|p| p.is_finite()) {
            return false;
        }
        let query = if kind == 0 {
            ccd::vertex_face_ccd
        } else {
            ccd::edge_edge_ccd
        };
        let hit = query(from, to, 0., CCD_TOL_M, CCD_ITERS, &mut self.ccd).is_some();
        self.crossing |= hit;
        if hit {
            ids.into_iter().for_each(|i| self.mark(i));
        }
        #[cfg(test)]
        {
            self.ccd_calls[kind] += 1;
            self.ccd_hits[kind] += usize::from(hit);
            if let Some(trace) = &mut self.sweep_trace {
                trace.push(SweepEvent::Query { kind, ids, hit });
            }
        }
        hit
    }

    // This pass saw node `i` cross, or moved it.
    fn mark(&mut self, i: usize) {
        self.touched.resize(self.nodes.len(), 0);
        self.touched[i] = self.pass;
    }

    // Put a crossing pair back where the substep started, at rest. Pins stay
    // unless the response holds them too. Where a pin of the pair cannot be
    // held, the pair's free nodes travel with it instead.
    fn put_back_pair(&mut self, ids: [usize; 4], max_push_m: f32) {
        let pins = self.response == Response::PutBackAll;
        self.pin_holds.resize(self.nodes.len(), (0, 0));
        self.carried.resize(self.nodes.len(), u32::MAX);
        let substep = self.swept_substeps;
        let mut carry = None;
        if pins {
            // `max_push_m` carries the hip scale.
            let max_lag_m = MAX_PIN_LAG_M * max_push_m / MAX_TRAVEL_M;
            for i in ids {
                if !self.nodes[i].free {
                    carry = self.give_way(i, max_lag_m).or(carry);
                }
            }
        }
        let carry = carry.map(|travel: Vec3| travel.clamp_length_max(max_push_m));
        for i in ids {
            let n = &self.nodes[i];
            if self.carried[i] == substep || !(n.free || pins) {
                continue;
            }
            let (free, start) = (n.free, self.from[i]);
            let to = match carry {
                Some(travel) if free => {
                    self.carried[i] = substep;
                    self.escaped = true;
                    start + travel
                }
                _ if n.p == start => continue,
                _ => start,
            };
            if !free {
                let run = self.held_run(i) + 1;
                self.pin_holds[i] = (substep, run);
                #[cfg(test)]
                {
                    self.longest_hold = self.longest_hold.max(run);
                }
            }
            (self.nodes[i].p, self.nodes[i].prev) = (to, to);
            self.node_moved(i);
            self.mark(i);
            #[cfg(test)]
            {
                self.put_backs[usize::from(!free)] += 1;
            }
        }
    }

    // Substeps in a row, up to the last one, that left pin `i` behind.
    fn held_run(&self, i: usize) -> u32 {
        let (last, run) = self.pin_holds[i];
        if self.swept_substeps.wrapping_sub(last) == 1 {
            run
        } else {
            0
        }
    }

    // The travel this substep of a pin that the bounds will not hold where it
    // started, or None if it can be held or has not moved. A pin past the lag
    // bound advances by the excess; one past the hold bound keeps its anchor.
    fn give_way(&mut self, i: usize, max_lag_m: f32) -> Option<Vec3> {
        let substep = self.swept_substeps;
        let start = self.from[i];
        if self.carried[i] != substep {
            // Not yet given way, so the pin is on its anchor path or already
            // held where it started.
            let goal = self.nodes[i].p;
            let lag_m = goal.distance(start);
            let run = self.held_run(i);
            let spent = run >= MAX_PIN_HOLD_SUBSTEPS;
            if goal == start || !spent && lag_m <= max_lag_m {
                return None;
            }
            self.carried[i] = substep;
            if spent {
                #[cfg(test)]
                {
                    self.pin_jump_m = self.pin_jump_m.max(lag_m);
                }
            } else {
                let p = goal - (goal - start) * (max_lag_m / lag_m);
                (self.nodes[i].p, self.nodes[i].prev) = (p, start);
                self.node_moved(i);
                self.pin_holds[i] = (substep, run + 1);
                self.mark(i);
                #[cfg(test)]
                {
                    self.longest_hold = self.longest_hold.max(run + 1);
                }
            }
        }
        let travel = self.nodes[i].p - start;
        (travel != Vec3::ZERO).then_some(travel)
    }

    // Barycentric weights of the point of a face under a vertex.
    fn weights(&self, v: usize, face: Face) -> [f32; 3] {
        let [a, b, c] = face.map(|i| self.nodes[i].p);
        let normal = (b - a).cross(c - a);
        let p = self.nodes[v].p;
        let area = normal.length_squared().max(1e-20);
        let wb = (p - a).cross(c - a).dot(normal) / area;
        // A NaN here would be a NaN upper bound for `wc`, which panics.
        if !wb.is_finite() {
            return [0.; 3];
        }
        let wb = wb.clamp(0., 1.);
        let wc = ((b - a).cross(p - a).dot(normal) / area).clamp(0., 1. - wb);
        [1. - wb - wc, wb, wc]
    }

    // Move the yielding nodes, those with a positive weight, until the pair is
    // `depth` further apart along `normal`. They lose their speed into the
    // other side and gain none from the push. Pins stay. Below `FULL_YIELD`
    // only part of the pair is corrected, and no node moves past `max_push_m`.
    fn lift(
        &mut self,
        ids: [usize; 4],
        weights: [f32; 4],
        normal: Vec3,
        depth: f32,
        max_push_m: f32,
    ) {
        #[cfg(test)]
        if self.sweep_dry {
            return;
        }
        if self.response != Response::Push {
            self.put_back_pair(ids, max_push_m);
            return;
        }
        let yields: [f32; 4] =
            std::array::from_fn(|k| weights[k].max(0.) * f32::from(self.nodes[ids[k]].free));
        let denom: f32 = yields.iter().map(|w| w * w).sum();
        let finite = weights.iter().all(|w| w.is_finite()) && normal.is_finite();
        if !(finite && depth.is_finite() && denom >= 1e-6) {
            return;
        }
        // The other side's travel at the contact.
        let (mut travel, mut total) = (Vec3::ZERO, 0.);
        for (i, w) in ids.into_iter().zip(weights) {
            if w < 0. {
                travel += (self.nodes[i].p - self.nodes[i].prev) * -w;
                total -= w;
            }
        }
        let travel = travel / f32::max(total, 1e-6);
        if !travel.is_finite() {
            return;
        }
        let share = (denom / FULL_YIELD).min(1.);
        for (i, w) in ids.into_iter().zip(yields) {
            if w > 0. {
                let n = &mut self.nodes[i];
                let mut v = n.p - n.prev;
                v -= normal * ((v - travel).dot(normal).min(0.) * share);
                n.p += normal * (depth * w / denom.max(FULL_YIELD)).min(max_push_m);
                n.prev = n.p - v;
                self.node_moved(i);
                self.mark(i);
            }
        }
        self.stats.self_hits += 1;
    }

    // Sweep and prune by x. Exclude incident triangles, including welded seams.
    // Discrete thickness contact is a fallback for the thin free panels.
    fn separate(&mut self) {
        let mut boxes = std::mem::take(&mut self.boxes);
        boxes.clear();
        boxes.extend(self.faces.iter().map(|&ids| {
            let (lo, hi) = around(ids.map(|i| self.nodes[i].p));
            ((lo - THICKNESS, hi), ids)
        }));
        boxes.sort_unstable_by(|a, b| a.0.0.x.total_cmp(&b.0.0.x));
        // Low x, y, z and high y, z of four boxes to a lane, so one comparison
        // tests four pairs. The sort already settles high x.
        let mut lanes = std::mem::take(&mut self.lanes);
        lanes.clear();
        lanes.extend(boxes.chunks(4).map(|four| {
            let at = |i: usize| {
                four.get(i)
                    .map_or((Vec3A::INFINITY, Vec3A::INFINITY), |b| b.0)
            };
            let four = [at(0), at(1), at(2), at(3)];
            std::array::from_fn(|k| {
                Vec4::from(four.map(|(lo, hi)| if k < 3 { lo[k] } else { hi[k - 2] }))
            })
        }));
        for (i, &((lo, hi), ids)) in boxes.iter().enumerate() {
            let [lo, hi] = [lo, hi].map(|v| [v.x, v.y, v.z].map(Vec4::splat));
            let first = (i + 1) / 4;
            for (lane, at) in lanes[first..].iter().zip(first..) {
                if lane[0].x > hi[0].x {
                    break;
                }
                let mut hits = (lane[0].cmple(hi[0])
                    & lane[1].cmple(hi[1])
                    & lane[2].cmple(hi[2])
                    & lane[3].cmpge(lo[1])
                    & lane[4].cmpge(lo[2]))
                .bitmask();
                if at == first {
                    hits &= 0b1111 << ((i + 1) % 4);
                }
                while hits != 0 {
                    let other = boxes[at * 4 + hits.trailing_zeros() as usize].1;
                    hits &= hits - 1;
                    if ids.iter().any(|id| other.contains(id)) {
                        continue;
                    }
                    if self.split(ids, other) || self.split(other, ids) {
                        continue;
                    }
                    for (tri, against) in [(ids, other), (other, ids)] {
                        let [a, b, c] = tri.map(|j| self.nodes[j].p);
                        let normal = (b - a).cross(c - a).normalize_or_zero();
                        for &v in &against {
                            let p = self.nodes[v].p;
                            let gap = (p - a).dot(normal);
                            if gap.abs() < THICKNESS
                                && [(a, b), (b, c), (c, a)]
                                    .iter()
                                    .all(|&(s, e)| (e - s).cross(p - s).dot(normal) >= 0.)
                            {
                                let area = (b - a).cross(c - a).length();
                                if area > 1e-10 {
                                    let wb = (p - a).cross(c - a).dot(normal) / area;
                                    let wc = (b - a).cross(p - a).dot(normal) / area;
                                    self.separate_pair(
                                        [v, tri[0], tri[1], tri[2]],
                                        [1., wb + wc - 1., -wb, -wc],
                                        normal * gap,
                                        normal,
                                    );
                                }
                            }
                        }
                    }
                    for k in 0..3 {
                        for j in 0..3 {
                            let left = [ids[k], ids[(k + 1) % 3]];
                            let right = [other[j], other[(j + 1) % 3]];
                            let [a, b] = left.map(|i| self.nodes[i].p);
                            let [c, d] = right.map(|i| self.nodes[i].p);
                            let u = b - a;
                            let v = d - c;
                            let n = u.cross(v);
                            let denom = n.length_squared();
                            if denom < 1e-14 {
                                let u2 = u.length_squared();
                                let v2 = v.length_squared();
                                if u2 < 1e-14 || v2 < 1e-14 {
                                    continue;
                                }
                                let tc = ((c - a).dot(u) / u2).clamp(0., 1.);
                                let td = ((d - a).dot(u) / u2).clamp(0., 1.);
                                let t = 0.5 * (tc.min(td) + tc.max(td));
                                let p = a + u * t;
                                let s = ((p - c).dot(v) / v2).clamp(0., 1.);
                                let fallback = u.normalize_or_zero().any_orthonormal_vector();
                                self.separate_pair(
                                    [left[0], left[1], right[0], right[1]],
                                    [1. - t, t, s - 1., -s],
                                    p - (c + v * s),
                                    fallback,
                                );
                                continue;
                            }
                            let t = (c - a).cross(v).dot(n) / denom;
                            let s = (c - a).cross(u).dot(n) / denom;
                            if (0. ..=1.).contains(&t) && (0. ..=1.).contains(&s) {
                                self.separate_pair(
                                    [left[0], left[1], right[0], right[1]],
                                    [1. - t, t, s - 1., -s],
                                    a + u * t - (c + v * s),
                                    n.normalize(),
                                );
                            }
                        }
                    }
                }
            }
        }
        self.boxes = boxes;
        self.lanes = lanes;
    }

    fn separate_pair(&mut self, ids: [usize; 4], gradients: [f32; 4], delta: Vec3, normal: Vec3) {
        if delta.length_squared() >= THICKNESS * THICKNESS {
            return;
        }
        let weights =
            std::array::from_fn::<_, 4, _>(|i| gradients[i] * f32::from(self.nodes[ids[i]].free));
        let denom: f32 = weights.iter().map(|w| w * w).sum();
        if denom < 1e-6 {
            return;
        }
        let push = delta.try_normalize().unwrap_or(normal) * ((THICKNESS - delta.length()) / denom);
        // This runs once a step, but history is scaled up by the substep count.
        // Leave only one share of the push in it.
        let excess = 1. - 1. / self.cadence.substeps() as f32;
        for (i, w) in ids.into_iter().zip(weights) {
            self.nodes[i].p += push * w;
            self.nodes[i].prev += push * w * excess;
        }
        self.stats.self_hits += 1;
    }

    pub fn present(
        &self,
        meshes: &mut Assets<Mesh>,
        root: Option<&GlobalTransform>,
        visibility: &mut Visibility,
    ) -> bool {
        let Some(inv) = root
            .filter(|_| self.old.is_some())
            .map(|t| t.affine().inverse())
            .filter(|m| m.is_finite())
        else {
            *self.presented.lock().unwrap() = None;
            *visibility = Visibility::Hidden;
            return false;
        };
        let cached = *self.presented.lock().unwrap();
        if let Some(prev) = cached
            && prev.display_gen == self.display_gen
            && prev.panels == self.panels.len()
            && (prev.inv == inv
                || ((self.stats.asleep || self.far) && super::kawaii::still(&prev.inv, &inv)))
            && self
                .panels
                .iter()
                .all(|(handle, _)| meshes.contains(handle))
        {
            *visibility = Visibility::Inherited;
            return true;
        }
        for (handle, range) in &self.panels {
            let Some(mut mesh) = meshes.get_mut(handle) else {
                *self.presented.lock().unwrap() = None;
                *visibility = Visibility::Hidden;
                return false;
            };
            let at = |i: usize| inv.transform_point3(self.display[i]);
            // Write in place. Bevy's compute_normals allocates every call.
            let Some(VertexAttributeValues::Float32x3(rows)) =
                mesh.attribute_mut(Mesh::ATTRIBUTE_POSITION)
            else {
                *self.presented.lock().unwrap() = None;
                *visibility = Visibility::Hidden;
                return false;
            };
            for (row, i) in rows.iter_mut().zip(range.clone()) {
                *row = at(i).to_array();
            }
            #[cfg(test)]
            self.mesh_uploads.fetch_add(1, Ordering::Relaxed);
            if let Some(VertexAttributeValues::Float32x3(rows)) =
                mesh.attribute_mut(Mesh::ATTRIBUTE_NORMAL)
            {
                let faces = self.faces.iter().filter(|ids| range.contains(&ids[0]));
                smooth_normals(
                    rows,
                    faces.map(|ids| (ids.map(|i| i - range.start), ids.map(at))),
                );
                #[cfg(test)]
                self.normal_rebuilds.fetch_add(1, Ordering::Relaxed);
            }
        }
        *self.presented.lock().unwrap() = Some(Presented {
            display_gen: self.display_gen,
            inv,
            panels: self.panels.len(),
        });
        *visibility = Visibility::Inherited;
        true
    }
}

// How a link's correction splits between its ends. A rigid pin gives its
// share to the other end.
fn pin_shares(nodes: &[Node], [a, b]: [usize; 2]) -> [f32; 2] {
    let rigid = |i: usize| nodes.get(i).is_some_and(Node::rigid);
    match (rigid(a), rigid(b)) {
        (false, false) => [1., 1.],
        (true, false) => [0., 2.],
        (false, true) => [2., 0.],
        (true, true) => [0., 0.],
    }
}

// Angle-weighted vertex normals, the weighting Bevy uses.
fn smooth_normals(rows: &mut [[f32; 3]], faces: impl Iterator<Item = (Face, [Vec3; 3])>) {
    rows.fill([0.; 3]);
    for (ids, p) in faces {
        let normal = (p[1] - p[0]).cross(p[2] - p[0]).normalize_or_zero();
        for (k, i) in ids.into_iter().enumerate() {
            let (u, v) = (p[(k + 1) % 3] - p[k], p[(k + 2) % 3] - p[k]);
            if u.length_squared() * v.length_squared() > f32::EPSILON * f32::EPSILON {
                rows[i] = (Vec3::from(rows[i]) + normal * u.angle_between(v)).to_array();
            }
        }
    }
    for row in rows {
        *row = Vec3::from(*row).normalize_or_zero().to_array();
    }
}

// Authored garments: the solver runs on a VRM primitive's own triangles rather
// than a generated panel.

// Welded nodes across every garment of one avatar. At this count a step costs
// about what the generated panels do, and face indices stay well inside u16.
pub(super) const MAX_AUTHORED_NODES: usize = 1_200;
pub(super) const MAX_AUTHORED_VERTICES: usize = 20_000;
// Four raw triangles a node, enough for a double-sided shell. Duplicates count,
// so repeats cannot inflate the buffers.
pub(super) const MAX_AUTHORED_INDICES: usize = 3 * 4 * MAX_AUTHORED_NODES;

/// The solver's view of one authored primitive, checked before it is installed.
pub(super) struct Topology {
    // Mesh vertex to node. Vertices at one position, as on a UV seam, share one.
    node_of: Vec<usize>,
    // Rest position of each node in its anchor's frame at unit scale.
    rest: Vec<Vec3>,
    outward: Vec<Vec3>,
    pinned: Vec<bool>,
    faces: Vec<Face>,
    // Triangle edges, then the pairs of corners opposite a shared edge.
    edges: Vec<(usize, usize)>,
    bends: Vec<(usize, usize)>,
    // Node, its nearest pin and the rest distance to it over the edges.
    tethers: Vec<(usize, usize, f32)>,
    // Drawing keeps the mesh's own triangles. Vertices that share a position
    // and a rest normal share a normal, so seams stay smooth and both sides
    // of a shell stay apart.
    indices: Vec<Face>,
    group_of: Vec<usize>,
    // The node each shading group sits on.
    group_node: Vec<usize>,
}

impl Topology {
    /// None unless the primitive is a finite, bounded list of triangles that
    /// all have area, with at least one pinned and one free node.
    pub fn new(
        positions: &[Vec3],
        normals: Option<&[Vec3]>,
        indices: &[usize],
        pins: &[bool],
        to_anchor: impl Fn(Vec3) -> Vec3,
    ) -> Option<Self> {
        let count = positions.len();
        if !(3..=MAX_AUTHORED_VERTICES).contains(&count)
            || pins.len() != count
            || indices.is_empty()
            || indices.len() > MAX_AUTHORED_INDICES
            || !indices.len().is_multiple_of(3)
            || indices.iter().any(|&i| i >= count)
            || positions.iter().any(|p| !p.is_finite())
            || normals.is_some_and(|n| n.len() != count)
        {
            return None;
        }
        let bits = |v: Vec3| v.to_array().map(|x| if x == 0. { 0 } else { x.to_bits() });
        let mut welded = BTreeMap::new();
        let mut shared = BTreeMap::new();
        let mut node_of = Vec::with_capacity(count);
        let mut group_of = Vec::with_capacity(count);
        let mut group_node = Vec::new();
        let mut rest = Vec::new();
        let mut pinned = Vec::new();
        for (i, &p) in positions.iter().enumerate() {
            let node = *welded.entry(bits(p)).or_insert_with(|| {
                rest.push(to_anchor(p));
                pinned.push(false);
                rest.len() - 1
            });
            pinned[node] |= pins[i];
            node_of.push(node);
            let next = shared.len();
            let normal = normals.map_or([0; 3], |n| bits(n[i]));
            group_of.push(*shared.entry((node, normal)).or_insert_with(|| {
                group_node.push(node);
                next
            }));
        }
        if rest.len() > MAX_AUTHORED_NODES || rest.iter().any(|p: &Vec3| !p.is_finite()) {
            return None;
        }
        let indices: Vec<Face> = indices.as_chunks::<3>().0.to_vec();
        let mut faces = Vec::new();
        let mut seen = BTreeSet::new();
        // Each edge with the corners opposite it.
        let mut sides: BTreeMap<(usize, usize), BTreeSet<usize>> = BTreeMap::new();
        for &ids in &indices {
            let face = ids.map(|i| node_of[i]);
            let [a, b, c] = face.map(|i| rest[i]);
            // A collapsed triangle has no surface to keep or collide, yet would
            // still be drawn, so the whole garment is refused. Extreme finite
            // coordinates overflow here and are refused too.
            let area = (b - a).cross(c - a).length_squared();
            if !area.is_finite() || area <= 1e-16 {
                return None;
            }
            let mut key = face;
            key.sort_unstable();
            if seen.insert(key) {
                faces.push(face);
            }
            let [i, j, k] = face;
            for (a, b, opposite) in [(i, j, k), (j, k, i), (k, i, j)] {
                sides
                    .entry((a.min(b), a.max(b)))
                    .or_default()
                    .insert(opposite);
            }
        }
        let edges: Vec<_> = sides.keys().copied().collect();
        let mut bends = BTreeSet::new();
        for opposite in sides.values() {
            for (&a, &b) in opposite.iter().zip(opposite.iter().skip(1)) {
                if !sides.contains_key(&(a, b)) {
                    bends.insert((a, b));
                }
            }
        }
        // Dijkstra from every pin at once. Non-negative floats order by bits.
        let mut next = vec![Vec::new(); rest.len()];
        for &(a, b) in &edges {
            let length = rest[a].distance(rest[b]);
            if !length.is_finite() {
                return None;
            }
            next[a].push((b, length));
            next[b].push((a, length));
        }
        let mut nearest: Vec<Option<(f32, usize)>> = vec![None; rest.len()];
        let mut open = BinaryHeap::new();
        for (i, _) in pinned.iter().enumerate().filter(|(_, pin)| **pin) {
            nearest[i] = Some((0., i));
            open.push(Reverse((0_u32, i)));
        }
        while let Some(Reverse((key, at))) = open.pop() {
            let Some((distance, pin)) = nearest[at].filter(|(d, _)| d.to_bits() == key) else {
                continue;
            };
            for &(to, length) in &next[at] {
                let reach = distance + length;
                if !reach.is_finite() {
                    return None;
                }
                if nearest[to].is_none_or(|(old, _)| reach < old) {
                    nearest[to] = Some((reach, pin));
                    open.push(Reverse((reach.to_bits(), to)));
                }
            }
        }
        // A loose piece with no pin, such as a stray button, rides the anchor.
        for (pin, nearest) in pinned.iter_mut().zip(&nearest) {
            *pin |= nearest.is_none();
        }
        if !pinned.iter().any(|&pin| pin) || pinned.iter().all(|&pin| pin) {
            return None;
        }
        let tethers = nearest
            .iter()
            .enumerate()
            .filter(|&(i, _)| !pinned[i])
            .filter_map(|(i, n)| n.map(|(length, pin)| (i, pin, length)))
            .collect();
        let center = rest.iter().sum::<Vec3>() / rest.len() as f32;
        let mut outward = vec![Vec3::ZERO; rest.len()];
        for &face in &faces {
            let [a, b, c] = face.map(|i| rest[i]);
            for i in face {
                outward[i] += (b - a).cross(c - a);
            }
        }
        if !center.is_finite() || outward.iter().any(|n| !n.is_finite()) {
            return None;
        }
        for (n, &p) in outward.iter_mut().zip(&rest) {
            let from = p - center;
            let normal = n.normalize_or(from.normalize_or(Vec3::Z));
            // Either winding may come first, so face away from the middle.
            *n = if normal.dot(from) < 0. {
                -normal
            } else {
                normal
            };
        }
        Some(Self {
            group_node,
            node_of,
            rest,
            outward,
            pinned,
            faces,
            edges,
            bends: bends.into_iter().collect(),
            tethers,
            indices,
            group_of,
        })
    }

    pub fn nodes(&self) -> usize {
        self.rest.len()
    }
}

/// One validated garment: the entity that draws it and how it hangs.
pub(super) struct Garment {
    pub entity: Entity,
    pub layer: Layer,
    /// See `Cloth::seat`.
    pub slot: u8,
    pub topology: Topology,
}

// What an entity held before the garment was bound.
struct Draw {
    entity: Entity,
    original: Handle<Mesh>,
    skin: Option<SkinnedMesh>,
    add_no_culling: bool,
}

#[derive(Default)]
struct Upload {
    last: Option<(u64, Affine3A)>,
    normals: Vec<[f32; 3]>,
    // Per welded node, so the ink hull cannot crack at a hard edge.
    hull: Vec<[f32; 3]>,
}

pub(super) struct Surface {
    // The part, then any child that draws the same mesh, such as its ink hull.
    draws: Vec<Draw>,
    // A private unskinned copy. Other instances of the avatar share the loaded
    // mesh, and a skinned one would be posed a second time.
    mesh: Handle<Mesh>,
    nodes: Range<usize>,
    node_of: Vec<usize>,
    indices: Vec<Face>,
    group_of: Vec<usize>,
    group_node: Vec<usize>,
    upload: Mutex<Upload>,
}

impl Cloth {
    /// The solver state alone, without any entity.
    fn tailored<'a>(garments: impl IntoIterator<Item = (Layer, u8, &'a Topology)>) -> Self {
        let mut c = Self {
            weaves: LAYERS.map(Layer::weave),
            still: Vec::with_capacity(21),
            slots: SEATS,
            no_self: true,
            ..default()
        };
        for (layer, slot, t) in garments {
            let start = c.nodes.len();
            c.nodes.extend((0..t.rest.len()).map(|i| Node {
                layer,
                slot,
                outward: t.outward[i],
                local: t.rest[i],
                target: Vec3::ZERO,
                free: !t.pinned[i],
                authored: true,
                p: Vec3::ZERO,
                prev: Vec3::ZERO,
            }));
            c.faces
                .extend(t.faces.iter().map(|face| face.map(|i| start + i)));
            let bend_alpha = c.weaves[layer as usize].bend_alpha;
            for (pairs, compliance, in_plane) in
                [(&t.edges, 0.000001, true), (&t.bends, bend_alpha, false)]
            {
                c.links.extend(pairs.iter().map(|&(a, b)| Link {
                    a: start + a,
                    b: start + b,
                    length: t.rest[a].distance(t.rest[b]),
                    in_plane,
                    alpha: compliance / (H * H),
                    lambda: 0.,
                }));
            }
            c.tethers
                .extend(t.tethers.iter().map(|&(node, pin, length)| Tether {
                    node: start + node,
                    pin: start + pin,
                    length,
                }));
        }
        let (nodes, faces) = (c.nodes.len(), c.faces.len());
        c.before.reserve_exact(nodes);
        c.from.reserve_exact(nodes);
        c.queried.reserve_exact(nodes);
        c.touched.reserve_exact(nodes);
        c.pin_holds.reserve_exact(nodes);
        c.carried.reserve_exact(nodes);
        c.anchors.reserve_exact(nodes);
        c.paths.reserve_exact(nodes);
        c.solved.reserve_exact(nodes);
        c.pushed.reserve_exact(nodes);
        c.held.reserve_exact(nodes);
        c.display.reserve_exact(nodes);
        c.moved.reserve_exact(nodes);
        c.cleared.reserve_exact(faces);
        c.bounds.reserve_exact(faces);
        assert!(u16::try_from(faces).is_ok());
        c.reserve_sweep();
        c
    }

    /// Simulate the avatar's own garment primitives. No entity is spawned.
    /// Each one draws a private unskinned mesh until `release`. None when no
    /// garment can be bound.
    pub fn bind_authored(world: &mut World, garments: Vec<Garment>) -> Option<Self> {
        let mut bound = Vec::new();
        let mut total = 0;
        for garment in garments {
            if total + garment.topology.nodes() > MAX_AUTHORED_NODES {
                warn!("Authored cloth is over the node limit, so a garment stays skinned");
                continue;
            }
            let Some((original, mut mesh)) = world
                .get::<Mesh3d>(garment.entity)
                .map(|h| h.0.clone())
                .and_then(|h| {
                    let mesh = world.resource::<Assets<Mesh>>().get(&h)?.clone();
                    Some((h, mesh))
                })
            else {
                continue;
            };
            total += garment.topology.nodes();
            mesh.remove_attribute(Mesh::ATTRIBUTE_JOINT_INDEX);
            mesh.remove_attribute(Mesh::ATTRIBUTE_JOINT_WEIGHT);
            let private = world.resource_mut::<Assets<Mesh>>().add(mesh);
            let mut entities = vec![garment.entity];
            if let Some(children) = world.get::<Children>(garment.entity) {
                entities.extend(
                    children
                        .iter()
                        .filter(|&e| world.get::<Mesh3d>(e).is_some_and(|h| h.0 == original)),
                );
            }
            let draws = entities
                .into_iter()
                .map(|entity| {
                    let mut draw = world.entity_mut(entity);
                    let skin = draw.take::<SkinnedMesh>();
                    // The skinned bounds no longer describe what is drawn.
                    let add_no_culling = !draw.contains::<NoFrustumCulling>();
                    draw.insert((Mesh3d(private.clone()), NoFrustumCulling));
                    Draw {
                        entity,
                        original: original.clone(),
                        skin,
                        add_no_culling,
                    }
                })
                .collect();
            bound.push((garment, draws, private));
        }
        if bound.is_empty() {
            return None;
        }
        let mut c = Self::tailored(bound.iter().map(|(g, ..)| (g.layer, g.slot, &g.topology)));
        let mut start = 0;
        for (garment, draws, mesh) in bound {
            let t = garment.topology;
            let nodes = start..start + t.rest.len();
            start = nodes.end;
            c.surfaces.push(Surface {
                draws,
                mesh,
                nodes,
                upload: Mutex::new(Upload {
                    last: None,
                    normals: vec![[0.; 3]; t.group_node.len()],
                    hull: vec![[0.; 3]; t.rest.len()],
                }),
                node_of: t.node_of,
                indices: t.indices,
                group_of: t.group_of,
                group_node: t.group_node,
            });
        }
        Some(c)
    }

    pub fn authored(&self) -> bool {
        !self.surfaces.is_empty()
    }

    /// Hand authored entities back their loaded mesh and skinning. Nothing is
    /// despawned: the entities belong to the avatar.
    pub fn release(&mut self, world: &mut World) {
        for surface in self.surfaces.drain(..) {
            for draw in surface.draws {
                let Ok(mut entity) = world.get_entity_mut(draw.entity) else {
                    continue;
                };
                // Someone else may have redrawn it. Their mesh stays, but the
                // skinning and culling taken at bind still go back.
                if entity.get::<Mesh3d>().is_some_and(|h| h.0 == surface.mesh) {
                    entity.insert(Mesh3d(draw.original));
                }
                if let Some(skin) = draw.skin {
                    entity.insert_if_new(skin);
                }
                if draw.add_no_culling {
                    entity.remove::<NoFrustumCulling>();
                }
            }
        }
    }

    /// Write the solved positions and smooth normals into each private mesh, in
    /// the space of the entity that draws it. UVs, tangents and materials are
    /// left as authored. A bad pose keeps the last upload: the garment is part
    /// of the character, so it is never hidden.
    pub fn present_authored(
        &self,
        meshes: &mut Assets<Mesh>,
        globals: &Query<&GlobalTransform>,
        live: bool,
    ) -> bool {
        if !live || self.old.is_none() || self.display.len() != self.nodes.len() {
            return false;
        }
        for surface in &self.surfaces {
            let Some(inv) = surface
                .draws
                .first()
                .and_then(|d| globals.get(d.entity).ok())
                .map(|t| t.affine().inverse())
                .filter(|m| m.is_finite())
            else {
                return false;
            };
            if !self.upload_surface(surface, meshes, inv) {
                return false;
            }
        }
        true
    }

    fn upload_surface(&self, surface: &Surface, meshes: &mut Assets<Mesh>, inv: Affine3A) -> bool {
        let mut upload = surface.upload.lock().unwrap();
        let resting = self.stats.asleep || self.far;
        if let Some((gen_at, last)) = upload.last
            && gen_at == self.display_gen
            && (last == inv || resting && super::kawaii::still(&last, &inv))
            && meshes.contains(&surface.mesh)
        {
            return true;
        }
        upload.last = None;
        let Some(mut mesh) = meshes.get_mut(&surface.mesh) else {
            return false;
        };
        let nodes = &self.display[surface.nodes.clone()];
        let at = |v: usize| inv.transform_point3(nodes[surface.node_of[v]]);
        let Some(VertexAttributeValues::Float32x3(rows)) =
            mesh.attribute_mut(Mesh::ATTRIBUTE_POSITION)
        else {
            return false;
        };
        if rows.len() != surface.node_of.len() {
            return false;
        }
        for (v, row) in rows.iter_mut().enumerate() {
            *row = at(v).to_array();
        }
        #[cfg(test)]
        self.mesh_uploads.fetch_add(1, Ordering::Relaxed);
        let Upload { normals, hull, .. } = &mut *upload;
        debug_assert_eq!(normals.len(), surface.group_node.len());
        smooth_normals(
            normals,
            surface
                .indices
                .iter()
                .map(|&ids| (ids.map(|v| surface.group_of[v]), ids.map(at))),
        );
        hull.fill([0.; 3]);
        for (&normal, &node) in normals.iter().zip(&surface.group_node) {
            hull[node] = (Vec3::from(hull[node]) + Vec3::from(normal)).to_array();
        }
        for row in hull.iter_mut() {
            let sum = Vec3::from(*row);
            let welded = sum.length_squared() > silk::HULL_NORMAL_EPS_SQ;
            *row = if welded { sum.normalize() } else { Vec3::ZERO }.to_array();
        }
        if let Some(VertexAttributeValues::Float32x3(rows)) =
            mesh.attribute_mut(Mesh::ATTRIBUTE_NORMAL)
        {
            for (row, &group) in rows.iter_mut().zip(&surface.group_of) {
                *row = normals[group];
            }
        }
        if let Some(VertexAttributeValues::Float32x3(rows)) =
            mesh.attribute_mut(silk::ATTRIBUTE_HULL_NORMAL)
        {
            let ids = surface.node_of.iter().zip(&surface.group_of);
            for (row, (&node, &group)) in rows.iter_mut().zip(ids) {
                // As in `silk::deduplicated_hull_normals`: two sheets at one
                // position keep their own side rather than cancel.
                let (shared, own) = (Vec3::from(hull[node]), Vec3::from(normals[group]));
                *row = if shared != Vec3::ZERO && shared.dot(own) >= 0. {
                    shared.to_array()
                } else {
                    own.to_array()
                };
            }
        }
        upload.last = Some((self.display_gen, inv));
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::secondary::corrective::{FOOT, SHIN, THIGH};

    #[test]
    fn fitted_link_tightens_before_the_tear_check_trips() {
        for (d, long, changed, first, second, moves) in [
            (0x3fa66666, false, false, 0x00000000, 0x3fa66666_u32, 1),
            (0x3fa66667, false, true, 0x33a66667, 0x3fa66666, 2),
            (0x3fb33333, false, true, 0x3d4cccd1, 0x3faccccc, 2),
            (0x3fb33334, true, true, 0x3d4cccde, 0x3faccccd, 2),
            (0x40000000, true, true, 0x3eb33334, 0x3fd33333, 2),
        ] {
            let mut c = Cloth {
                display: vec![Vec3::ZERO, Vec3::new(f32::from_bits(d), 0.0, 0.0)],
                links: vec![Link {
                    a: 0,
                    b: 1,
                    length: 1.0,
                    in_plane: true,
                    alpha: 0.0,
                    lambda: 0.0,
                }],
                moves: 1,
                moved: vec![1, 1],
                ..Cloth::default()
            };
            assert_eq!(c.overlong(1.0), long, "{d:#010x}");
            assert_eq!(c.hold_links(1.0), changed, "{d:#010x}");
            assert_eq!(c.display[0].x.to_bits(), first, "{d:#010x}");
            assert_eq!(c.display[1].x.to_bits(), second, "{d:#010x}");
            assert_eq!(c.moves, moves, "{d:#010x}");
            assert_eq!(c.moved, vec![moves, moves], "{d:#010x}");
        }
    }

    #[test]
    fn strain_limit_contains_a_broken_end_and_scans_layers_on_early_exit() {
        // Both ends start clear of the body.
        let far = Vec3::X * 10.;
        let body = threadfit::envelope(&standing(), &default());
        let reach = Reach::new(&body, &body);
        let limit = |end: Vec3| {
            let mut c = Cloth {
                display: vec![far, end],
                links: vec![Link {
                    a: 0,
                    b: 1,
                    length: 1.0,
                    in_plane: true,
                    alpha: 0.0,
                    lambda: 0.0,
                }],
                moves: 1,
                moved: vec![1, 1],
                pushed: vec![Vec3::ZERO; 2],
                ..Cloth::default()
            };
            c.limit_strain(&body, &reach);
            c
        };
        for bad in [f32::INFINITY, f32::NEG_INFINITY, f32::NAN, f32::MAX] {
            let c = limit(Vec3::new(bad, 0., 0.));
            assert_eq!(c.display[0], far, "{bad}");
        }
        // One round fixes this link, well before the first scheduled scan.
        // The exit still scans.
        let c = limit(far + Vec3::Y * 1.2);
        assert!(!c.stretched(1.08));
        assert_eq!(c.layer_scans, 1);
    }

    #[test]
    fn a_pin_on_the_axis_of_overlapping_capsules_is_fitted_before_solving() {
        let a: Vec<Anchor> = (0..21).map(|_| Anchor::default()).collect();
        let body = threadfit::envelope(&a, &default());
        let p = Cloth::fit(&body, &Reach::new(&body, &body), Vec3::ZERO);
        assert!(body.shapes.iter().all(|s| s.gap(p, THICKNESS) >= -0.00001));
    }

    fn standing() -> [Anchor; 21] {
        let mut a = [Anchor::default(); 21];
        a[0].pose.translation = Vec3::Y * 0.32;
        a[8].pose.translation = Vec3::Y * 0.16;
        for side in 0..2 {
            let j = 9 + side * 6;
            let x = if side == 0 { 0.085 } else { -0.085 };
            a[j].pose.translation = Vec3::X * x;
            a[j + 1].pose.translation = Vec3::new(x, -0.4, 0.);
            a[j + 2].pose.translation = Vec3::new(x, -0.8, 0.);
            a[j + 4].pose.translation = Vec3::new(4. * x, 0.22, 0.);
            a[j + 5].pose.translation = Vec3::new(4. * x, 0.01, 0.);
        }
        a
    }

    #[test]
    fn front_chest_and_rear_glute_morphs_preserve_opposite_clearance() {
        let a = standing();
        let skeleton = threadfit::envelope(&a, &default());
        let mut rest = Cloth::pattern();
        rest.reseed(&a);
        rest.prepare_display(&a, true);
        for (region, delta, affected, opposite, capsule) in [
            (0, Vec3::Z * 0.020, Layer::Jacket, Layer::Scarf, 9),
            (2, Vec3::NEG_Z * 0.020, Layer::Skirt, Layer::Skirt, 8),
        ] {
            let mut posed = Cloth::pattern();
            posed.shifts[region..region + 2].fill(delta);
            posed.reseed(&a);
            posed.prepare_display(&a, true);
            assert_eq!(posed.seats, rest.seats);
            let body = posed.old.unwrap();
            let original = skeleton.shapes[capsule];
            assert_eq!(body.shapes[capsule].a, original.a);
            assert_eq!(body.shapes[capsule].b, original.b);
            assert_eq!(body.shapes[10 + region].b, original.b + delta);
            let (mut moved, mut checked) = (0, 0);
            for (i, (before, after)) in rest.nodes.iter().zip(&posed.nodes).enumerate() {
                if before.free {
                    continue;
                }
                if before.layer == opposite && before.local.z * delta.z < 0. {
                    assert_eq!(after.target, before.target);
                    let gap = original.gap(posed.display[i], THICKNESS);
                    let before_gap = original.gap(rest.display[i], THICKNESS);
                    assert!(
                        gap + 1e-6 >= before_gap,
                        "region {region}, pin {i}: {before_gap} -> {gap}"
                    );
                    checked += 1;
                } else if before.layer == affected
                    && before
                        .layer
                        .outward(before.local)
                        .abs_diff_eq(delta.normalize(), 1e-6)
                {
                    assert!(after.target.abs_diff_eq(before.target + delta, 1e-6));
                    moved += 1;
                }
            }
            assert!(checked > 0 && moved > 0);
        }
    }

    #[test]
    fn idle_breathing_allows_sleep_and_one_far_fit() {
        use super::super::{contact, region, render::garment_shifts};
        let a = standing();
        let mut c = Cloth::pattern();
        let mut site = contact::Site::default();
        site.weights.push((Vec4::Y, 1.));
        let sites = [site];
        let mut cages = [region::Cage::new(
            region::tests::sample(),
            Entity::PLACEHOLDER,
        )];
        let surface = contact::Surface::default();
        let mut peak = 0_f32;
        let mut legacy = Cloth::pattern();
        legacy.set_camera_distance(Some(12.));
        let mut breathe = |step: usize| {
            let breath = 0.0013 * (step as f32 * H * 1.65).sin();
            cages[0].solve(&a[0], breath, Vec3::ZERO);
            let delta = sites[0].delta(&cages, &surface);
            peak = peak.max(delta.length());
            if step >= 1200 {
                // Control: both sides breathing in sync used to move the seat.
                let mut old = a;
                old[0].pose.translation += delta;
                legacy.prepare_display(&old, false);
            }
            garment_shifts(default(), &sites, &cages, &surface, 1., false)
        };
        for step in 0..1200 {
            c.shifts = breathe(step);
            assert!(c.step(&a));
            if step >= 720 {
                assert!(c.stats.asleep);
            }
        }
        let before = c.reseeds;
        c.set_camera_distance(Some(12.));
        for step in 1200..1800 {
            c.shifts = breathe(step);
            c.prepare_display(&a, false);
        }
        assert!(peak > STILL_SHIFT_M);
        assert!(legacy.reseeds > 1);
        println!(
            "far fits over 600 frames: {} -> {}",
            legacy.reseeds,
            c.reseeds - before
        );
        assert_eq!(c.reseeds, before + 1);
        c.shifts[0] = Vec3::Z * 0.020;
        c.prepare_display(&a, false);
        assert_eq!(c.reseeds, before + 2);
    }

    #[test]
    fn material_steps_need_no_heap_even_on_first_contact() {
        let mut cloth = Cloth::pattern();
        for pose in [
            standing(),
            swept(Sweep::KneeLift, 0.4),
            swept(Sweep::ArmDodge, 0.5),
        ] {
            assert_eq!(crate::heap::allocs(|| assert!(cloth.step(&pose))), 0);
        }
    }

    #[test]
    fn material_frames_follow_the_cut_and_survive_refitting() {
        let mut cloth = Cloth::pattern();
        assert_eq!(cloth.shears.len(), cloth.faces.len());
        let basis = |c: &Cloth| {
            c.shears
                .iter()
                .map(|s| (s.ids, [s.q00, s.q01, s.q11]))
                .collect::<Vec<_>>()
        };
        let original = basis(&cloth);
        for (s, face) in cloth.shears.iter().zip(&cloth.faces) {
            assert!(s.ids.iter().all(|i| face.contains(i)));
            let [a, b, c] = s.ids.map(|i| cloth.nodes[i].local);
            let [u, v] = s.axes([a, b, c]);
            assert!(u.abs_diff_eq((b - a).normalize(), 1e-5));
            assert!((v.length() - 1.).abs() < 1e-5 && u.dot(v).abs() < 1e-5);
            assert!(u.cross(v).dot((b - a).cross(c - a)) > 0.);
        }
        for pose in [
            standing(),
            swept(Sweep::KneeLift, 0.4),
            swept(Sweep::Teleport, 1.1),
        ] {
            cloth.reset();
            cloth.reseed(&pose);
            for s in &mut cloth.shears {
                s.lambda = f32::NAN;
            }
            assert!(cloth.step(&pose));
            assert!(cloth.shears.iter().all(|s| s.lambda.is_finite()));
            assert!(cloth.shears.iter().any(|s| s.lambda != 0.));
            assert_eq!(original, basis(&cloth));
        }
    }

    #[test]
    fn normalized_shear_respects_scale_pins_and_collapsed_triangles() {
        let mut cloth = Cloth::pattern();
        let nodes = &mut cloth.nodes[..3];
        let ids = [0, 1, 2];
        let cut = [Vec3::ZERO, Vec3::X, Vec3::new(0.25, 1., 0.)];
        for (n, p) in nodes.iter_mut().zip(cut) {
            n.local = p;
        }
        let mut s = Shear::cut(ids, nodes).unwrap();
        nodes[2].local = Vec3::X * 2.;
        assert!(Shear::cut(ids, nodes).is_none());
        assert!(Shear::cut([0, 0, 1], nodes).is_none());
        let positions = |nodes: &[Node]| ids.map(|i| nodes[i].p);
        let error = |s: &Shear, nodes: &[Node]| {
            let [u, v] = s.axes(positions(nodes));
            u.normalize().dot(v.normalize())
        };
        for p in [
            Vec3::ZERO,
            Vec3::X * 0.25,
            Vec3::X * 2.,
            Vec3::new(0.25, 3., 0.),
        ] {
            nodes[1].p = Vec3::X;
            nodes[2].free = true;
            nodes[2].p = p;
            s.project(nodes, 1., 1.);
            assert_eq!(positions(nodes), [Vec3::ZERO, Vec3::X, p]);
            assert_eq!(s.lambda, 0.);
        }
        nodes[1].p = Vec3::X * 2.;
        nodes[2].p = Vec3::new(1.5, 1., 0.);
        let before = positions(nodes);
        nodes[2].free = false;
        s.project(nodes, 1., 1.);
        assert_eq!(positions(nodes), before);
        nodes[2].free = true;
        assert!((error(&s, nodes) - std::f32::consts::FRAC_1_SQRT_2).abs() < 1e-6);
        s.project(nodes, 1., 1.);
        assert_eq!(positions(nodes)[..2], before[..2]);
        assert!(error(&s, nodes).abs() < std::f32::consts::FRAC_1_SQRT_2);
        assert!(s.lambda < 0.);
    }

    #[test]
    fn acute_shear_bounds_each_projection_and_converges_at_avatar_scale() {
        const EDGE_M: f32 = 0.04;
        let mut cloth = Cloth::pattern();
        let nodes = &mut cloth.nodes[..3];
        for (i, axis) in [Vec3::ZERO, Vec3::X, Vec3::Y].into_iter().enumerate() {
            nodes[i].local = axis * EDGE_M;
            nodes[i].free = i == 2;
        }
        for scale in [0.5, 1., 1.5] {
            let mut shear = Shear::cut([0, 1, 2], nodes).unwrap();
            let (sin, cos) = 15_f32.to_radians().sin_cos();
            nodes[0].p = Vec3::ZERO;
            nodes[1].p = Vec3::X * EDGE_M * scale;
            nodes[2].p = Vec3::new(cos, sin, 0.) * EDGE_M * scale;
            let limit = Shear::MAX_MOVE_M * scale;
            for step in 0..8 {
                shear.lambda = 0.;
                for pass in 0..4 {
                    let old = nodes[2].p;
                    shear.project(nodes, scale, 1.);
                    let moved = old.distance(nodes[2].p);
                    assert!(moved <= limit + 1e-7 && shear.lambda.is_finite());
                    if step == 0 && pass == 0 {
                        assert!((moved - limit).abs() < 1e-7);
                    }
                }
            }
            assert_eq!(nodes[0].p, Vec3::ZERO);
            assert_eq!(nodes[1].p, Vec3::X * EDGE_M * scale);
            let [u, v] = shear.axes(shear.ids.map(|i| nodes[i].p));
            let residual = u.normalize().dot(v.normalize()).abs();
            println!("scale {scale}, limit {limit} m, final |cos| {residual}");
            assert!(residual < 1e-4);
        }
    }

    type MaterialPose = fn(f32) -> [Anchor; 21];
    const MATERIAL_TRACES: [(&str, MaterialPose); 4] = [
        ("run", |t| running(t, 0.6)),
        ("jump", |t| swept(Sweep::Jump, t)),
        ("dodge", |t| swept(Sweep::ArmDodge, t)),
        ("knee lift", |t| swept(Sweep::KneeLift, t)),
    ];

    fn material_percentiles(name: &str, pose: MaterialPose) -> ([f32; 3], [f32; 3]) {
        // Same cut frames for the original diagonal solver and the new solve.
        // Include both halves of every cell, even pinned and contacting faces.
        let cut = Cloth::pattern().shears;
        let measure = |material: bool| {
            let mut cloth = Cloth::pattern();
            if !material {
                cloth.shears.clear();
            }
            cloth.reseed(&pose(0.));
            let mut data = [const { Vec::new() }; 3];
            for step in 1..=240 {
                assert!(cloth.step(&pose(step as f32 * H)));
                for s in &cut {
                    let [u, v] = s.axes(s.ids.map(|i| cloth.nodes[i].p));
                    let cosine = u.normalize().dot(v.normalize());
                    assert!(cosine.is_finite());
                    data[0].push(cosine.abs());
                    data[1].push((u.length() - 1.).max(0.));
                    data[2].push((v.length() - 1.).max(0.));
                }
            }
            println!(
                "  max weft {:.6} warp {:.6}",
                data[1].iter().copied().fold(0., f32::max),
                data[2].iter().copied().fold(0., f32::max)
            );
            let mut percentile = |i: usize, percent: usize| {
                let values = &mut data[i];
                let rank = (values.len() * percent).div_ceil(100) - 1;
                *values.select_nth_unstable_by(rank, f32::total_cmp).1
            };
            [percentile(0, 95), percentile(1, 99), percentile(2, 99)]
        };
        let before = measure(false);
        let after = measure(true);
        println!("{name} p95 |cos|, p99 weft, warp {before:.8?} -> {after:.8?}");
        (before, after)
    }

    #[test]
    fn material_shear_and_tensile_strain_on_moving_panels() {
        for (name, pose) in MATERIAL_TRACES {
            let (before, after) = material_percentiles(name, pose);
            assert!(
                after[0] <= 0.65 * before[0],
                "{name} shear {before:?} -> {after:?}"
            );
            assert!(
                after[1].max(after[2]) <= 0.03,
                "{name} elongation {after:?}"
            );
        }
    }

    #[test]
    fn arm_run_reduces_strain_with_swinging_arms() {
        // Stress trace outside the four-motion 3% elongation target. The 6%
        // bound is on the 99th percentile of solver-state elongation pooled
        // over all panels, not on each panel or on the displayed mesh.
        let (before, after) = material_percentiles("ArmRun", |t| swept(Sweep::ArmRun, t));
        assert!(after.into_iter().zip(before).all(|(new, old)| new < old));
        assert!(after[1] <= 0.06 && after[2] <= 0.06, "{after:?}");
    }

    #[test]
    fn tailored_hinges_preserve_the_cut_through_kicks_and_teleports() {
        let mut cloth = Cloth::pattern();
        let mut counts = [0; 4];
        let mut seam = 0;
        let mut edges = std::collections::BTreeSet::new();
        for bend in &cloth.bends {
            let [a, b, _, _] = bend.ids;
            let layer = cloth.nodes[a].layer;
            assert!(bend.ids.iter().all(|&i| cloth.nodes[i].layer == layer));
            assert!(edges.insert((a.min(b), a.max(b))));
            counts[layer as usize] += 1;
            if layer == Layer::Skirt && a % COLS == 0 && b % COLS == 0 {
                seam += 1;
                let [_, _, c, d] = bend.ids.map(|i| i % COLS);
                assert_eq!((c.min(d), c.max(d)), (1, COLS - 1));
            }
            let [p, q, r, s] = bend.ids.map(|i| cloth.nodes[i].local);
            let edge = q - p;
            let n1 = edge.cross(r - p);
            let n2 = (s - p).cross(edge);
            let expected = n2.angle_between(n1).copysign(edge.dot(n2.cross(n1)));
            assert!((bend.rest_rad - expected).abs() < 0.001);
            let alpha = (n1.length() + n2.length()) / (6. * edge.length_squared() * H * H);
            assert!((bend.alpha / alpha - 1.).abs() < 1e-5);
        }
        assert_eq!(counts, [480, 0, 53, 53]);
        assert_eq!(seam, 7);
        let cut = |c: &Cloth| {
            c.bends
                .iter()
                .map(|b| (b.ids, b.rest_rad.to_bits(), b.alpha.to_bits()))
                .collect::<Vec<_>>()
        };
        let original = cut(&cloth);
        assert_eq!(original, cut(&Cloth::pattern()));
        for pose in [
            standing(),
            swept(Sweep::KneeLift, 0.4),
            swept(Sweep::Teleport, 1.1),
        ] {
            cloth.reset();
            cloth.reseed(&pose);
            assert!(cloth.step(&pose));
            assert_eq!(original, cut(&cloth));
        }
    }

    #[test]
    fn signed_folds_match_finite_differences_through_flat_and_wrap() {
        use std::f32::consts::PI;
        let rotation = Quat::from_rotation_arc(Vec3::X, Vec3::new(-1., 2., 3.).normalize());
        for theta in [0., 0.8, -0.8, PI - 0.0001, -PI + 0.0001] {
            let cut = [
                Vec3::ZERO,
                Vec3::X,
                Vec3::new(0.4, 1.2, 0.),
                Vec3::new(0.8, -theta.cos(), theta.sin()),
            ];
            let (angle, gradients) = dihedral(cut).unwrap();
            assert!(fold_error(angle, theta).abs() < 1e-6);
            let posed = cut.map(|p| rotation * p + Vec3::new(0.3, -0.4, 1.2));
            let (moved, g) = dihedral(posed).unwrap();
            assert!(fold_error(moved, angle).abs() < 1e-6);
            for i in 0..4 {
                assert!(g[i].distance(rotation * gradients[i]) < 1e-5);
                for axis in 0..3 {
                    let at = |offset: f32| {
                        let mut points = posed;
                        points[i][axis] += offset;
                        dihedral(points).unwrap().0
                    };
                    let derivative = fold_error(at(0.001), at(-0.001)) / 0.002;
                    assert!((derivative - g[i][axis]).abs() < 0.0005);
                }
            }
        }
        assert!((fold_error(-PI + 0.01, PI - 0.01) - 0.02).abs() < 1e-6);
        assert!((fold_error(PI - 0.01, -PI + 0.01) + 0.02).abs() < 1e-6);

        // With only d free, the other three gradients must also be absent
        // from the XPBD denominator. Cross the branch cut by the short arc.
        let mut cloth = Cloth::pattern();
        let mut bend = Bend {
            ids: [0, 1, 2, 3],
            rest_rad: -PI + 0.0001,
            alpha: 1.,
            lambda: 0.,
        };
        let points = [Vec3::ZERO, Vec3::X, Vec3::Y, Vec3::Y + Vec3::Z * 0.0001];
        for (n, p) in cloth.nodes.iter_mut().zip(points) {
            n.p = p;
        }
        cloth.nodes[3].free = true;
        bend.project(&mut cloth.nodes, 1., 1., 0.);
        assert!((bend.lambda - 0.0001).abs() < 1e-6);
        assert_eq!([0, 1, 2].map(|i| cloth.nodes[i].p), points[..3]);
        assert!(cloth.nodes[3].p.z.abs() < 1e-6);
    }

    #[test]
    fn signed_fold_uniform_scale_covariance() {
        use std::f32::consts::PI;
        for theta in [0., 0.8, -0.8, PI - 0.0001, -PI + 0.0001] {
            let cut = [
                Vec3::ZERO,
                Vec3::X,
                Vec3::new(0.4, 1.2, 0.),
                Vec3::new(0.8, -theta.cos(), theta.sin()),
            ];
            let (angle, gradients) = dihedral(cut).unwrap();
            assert!(angle.is_finite(), "theta {theta}: angle {angle}");
            for scale in [0.125, 0.5, 2., 8.] {
                let input = format!("theta {theta}, scale {scale}");
                let (scaled, g) = dihedral(cut.map(|p| p * scale)).expect(&input);
                assert!(
                    scaled.is_finite() && fold_error(scaled, angle).abs() < 1e-6,
                    "{input}: angle {scaled}, baseline {angle}"
                );
                assert!(
                    theta == 0. || scaled.signum() == theta.signum(),
                    "{input}: angle {scaled} reversed sign"
                );
                for i in 0..4 {
                    assert!(
                        (scale * g[i]).distance(gradients[i]) < 1e-5,
                        "{input}, corner {i}: gradient {}, baseline {}",
                        g[i],
                        gradients[i]
                    );
                }
            }
        }
    }

    #[test]
    fn bending_recovers_cut_curvature_after_twelve_steps() {
        const STEPS: usize = 12;
        const HEM_OFFSET_M: f32 = 0.012;
        let mut on = Cloth::pattern();
        let mut off = Cloth::pattern();
        off.bends.clear();
        let pose = standing();
        for cloth in [&mut on, &mut off] {
            cloth.reseed(&pose);
            // Alternate rows along the sheet normal, tapering to zero at the pins.
            for (i, node) in cloth.nodes.iter_mut().enumerate() {
                let (cols, normal) = match node.layer {
                    Layer::Skirt => (COLS, node.layer.outward(node.local)),
                    Layer::Sleeve | Layer::Jacket => (4, Vec3::Z),
                    Layer::Scarf => continue,
                };
                let row = (i / cols) % ROWS;
                let sign = if row.is_multiple_of(2) { 1. } else { -1. };
                node.p += normal * (sign * HEM_OFFSET_M * row as f32 / (ROWS - 1) as f32);
                node.prev = node.p;
            }
            let start = std::time::Instant::now();
            for _ in 0..STEPS {
                assert!(cloth.step(&pose));
            }
            println!(
                "{} hinges, {:.1} us/step",
                cloth.bends.len(),
                start.elapsed().as_secs_f64() * 1e6 / STEPS as f64
            );
        }
        let rms = |cloth: &Cloth, layer: Option<Layer>| {
            let mut sum = 0.;
            let mut count = 0;
            for bend in &on.bends {
                if layer.is_some_and(|l| cloth.nodes[bend.ids[0]].layer != l) {
                    continue;
                }
                let (angle, _) = dihedral(bend.ids.map(|i| cloth.nodes[i].p)).unwrap();
                sum += fold_error(angle, bend.rest_rad).powi(2);
                count += 1;
            }
            (sum / count as f32).sqrt()
        };
        for (name, layer) in [
            ("skirt", Some(Layer::Skirt)),
            ("sleeve", Some(Layer::Sleeve)),
            ("jacket", Some(Layer::Jacket)),
            ("pooled", None),
        ] {
            let (baseline, result) = (rms(&off, layer), rms(&on, layer));
            println!(
                "{name} RMS rad {baseline:.7} -> {result:.7}, {:.2}% reduction",
                100. * (1. - result / baseline)
            );
            assert!(result < baseline, "{name}");
            if layer.is_none() {
                assert!(result <= 0.70 * baseline);
            }
        }
    }

    #[test]
    fn a_dodge_doubles_the_rate_and_a_run_does_not() {
        for cadence in [Cadence::Steady, Cadence::Fast] {
            assert_eq!(cadence.substeps() * cadence.iterations(), 4);
        }
        let hz = |c: Cadence| (c.substeps() as f32 / H).round();
        assert_eq!([Cadence::Steady, Cadence::Fast].map(hz), [240., 480.]);

        // Speeds in m/s: a run, a dodge, the band between, then a walk.
        let mut c = Cloth::pattern();
        let mut a = standing();
        c.reseed(&a);
        for (speed_mps, want) in [
            (0., Cadence::Steady),
            (4.5, Cadence::Steady),
            (5.5, Cadence::Steady),
            (9., Cadence::Fast),
            (5.5, Cadence::Fast),
            (4.5, Cadence::Steady),
        ] {
            for _ in 0..12 {
                for n in &mut a {
                    n.pose.translation.x += speed_mps * H;
                }
                assert!(c.step(&a));
                assert_eq!(c.cadence, want, "{speed_mps} m/s");
            }
        }
        // A fast turn on the spot swings the hem just as hard.
        let hips = a[2].pose.translation;
        turned(&mut a, Quat::from_rotation_y(20. * H), hips);
        assert!(c.step(&a));
        assert_eq!(c.cadence, Cadence::Fast);
    }

    #[test]
    fn both_cadences_settle_to_one_drape() {
        let a = standing();
        let settled = [Cadence::Steady, Cadence::Fast].map(|cadence| {
            let mut c = Cloth::pattern();
            c.reseed(&a);
            for n in c.nodes.iter_mut().filter(|n| n.free) {
                n.p += Vec3::new(0.01, 0., 0.01);
            }
            let body = threadfit::envelope(&a, &default());
            let swept = Reach::new(&body, &body);
            c.paths = c.nodes.iter().map(|n| (n.target, n.target)).collect();
            for (n, path) in c.nodes.iter().zip(&mut c.paths) {
                if !n.free {
                    *path = (n.p, n.p);
                }
            }
            c.cadence = cadence;
            let count = cadence.substeps();
            let keep = c.weaves.map(|w| w.damping.powf(1. / count as f32));
            for _ in 0..480 {
                for index in 1..=count {
                    c.substep(index, [&body, &body], &swept, &keep, 1.);
                }
            }
            assert!(c.nodes.iter().all(|n| n.p.is_finite()));
            let pace = c.nodes.iter().map(|n| n.p.distance(n.prev));
            assert!(pace.fold(0., f32::max) < 5e-4);
            c.nodes.iter().map(|n| n.p).collect::<Vec<_>>()
        });
        let [steady, fast] = &settled;
        let apart = steady.iter().zip(fast).map(|(a, b)| a.distance(*b));
        let apart = apart.fold(0., f32::max);
        assert!(apart < 0.006, "{apart} m between cadences");
    }

    const TETHER_LIMIT: f32 = TETHER_STRETCH * (1. + TETHER_SLACK) + 1e-4;

    // `overreach` of the positions on show.
    fn shown_overreach(c: &Cloth, scale: f32) -> f32 {
        let reach = |t: &Tether| c.display[t.node].distance(c.display[t.pin]) / (t.length * scale);
        c.tethers.iter().map(reach).fold(0., f32::max)
    }

    // Largest reach of any free node over its cut length from its own pin.
    fn overreach(c: &Cloth, scale: f32) -> f32 {
        let reach = |t: &Tether| {
            let [node, pin] = [t.node, t.pin].map(|i| c.nodes[i].p);
            node.distance(pin) / (t.length * scale)
        };
        c.tethers.iter().map(reach).fold(0., f32::max)
    }

    #[test]
    fn tethers_clamp_only_what_hangs_past_its_cut_length() {
        let mut c = Cloth::pattern();
        c.reseed(&standing());
        let pins = c.nodes.iter().filter(|n| !n.free).count();
        assert_eq!(c.tethers.len(), c.nodes.len() - pins);
        for t in &c.tethers {
            let [node, pin] = [t.node, t.pin].map(|i| &c.nodes[i]);
            assert!(node.free && !pin.free && node.layer == pin.layer);
            assert!(t.length >= node.local.distance(pin.local) - 1e-6);
        }
        let place = |c: &mut Cloth, share: f32| {
            for t in &c.tethers {
                let pin = c.nodes[t.pin].p;
                let away = Vec3::new(0.6, -0.8, 0.) * t.length * share;
                c.nodes[t.node].p = pin + away;
            }
            c.nodes.iter().map(|n| n.p).collect::<Vec<_>>()
        };
        // Slack and just inside the limit: untouched.
        for share in [0., 0.5, TETHER_STRETCH - 1e-3] {
            let before = place(&mut c, share);
            c.hold_tethers(1.);
            assert!(
                c.nodes
                    .iter()
                    .zip(&before)
                    .all(|(n, &p)| (n.p - p).length() < 1e-6)
            );
        }
        // Past it: back to the limit along the same line, with pins unmoved.
        for share in [1.1, 3., 1e4] {
            let before = place(&mut c, share);
            c.hold_tethers(1.);
            assert!(overreach(&c, 1.) <= TETHER_STRETCH + 1e-4);
            for t in &c.tethers {
                let pin = c.nodes[t.pin].p;
                assert_eq!(pin, before[t.pin]);
                let turn = (c.nodes[t.node].p - pin).angle_between(before[t.node] - pin);
                assert!(turn < 2e-3);
            }
        }
    }

    // One thigh lifted forward by `pitch`, its shin hanging.
    fn kicked(pitch: f32) -> [Anchor; 21] {
        let mut a = standing();
        a[10].pose.translation =
            a[9].pose.translation + Quat::from_rotation_x(-pitch) * Vec3::NEG_Y * 0.4;
        a[11].pose.translation = a[10].pose.translation + Vec3::NEG_Y * 0.4;
        a
    }

    // 12 degrees, a high kick and 1.9 rad, where the first fit fails.
    const KICKS_RAD: [f32; 5] = [0.2094, 1.4661, 1.6581, 1.7453, 1.9];

    #[test]
    fn repairs_and_display_never_escape_a_tether() {
        // A leg thrown up in a few frames, shown up to a step ahead of the solver.
        for (pitch, frames) in KICKS_RAD.into_iter().flat_map(|p| [(p, 6.), (p, 24.)]) {
            let mut c = Cloth::pattern();
            c.reseed(&kicked(0.));
            let mut peak = [0_f32; 2];
            for step in 1..=60 {
                let at = |s: f32| kicked(pitch * (s / frames).min(1.));
                assert!(c.step(&at(step as f32)));
                c.prepare_display(&at(step as f32 + 0.9), false);
                peak[0] = peak[0].max(overreach(&c, 1.));
                peak[1] = peak[1].max(shown_overreach(&c, 1.));
            }
            println!("{pitch} rad in {frames} steps: solved, shown {peak:?}");
            assert!(peak.iter().all(|p| *p <= TETHER_LIMIT), "{pitch}: {peak:?}");
        }
    }

    #[test]
    fn tethers_hold_through_contact_and_reseeding() {
        for pitch in KICKS_RAD {
            let mut c = Cloth::pattern();
            c.reseed(&kicked(pitch));
            let reach = overreach(&c, 1.);
            println!("reseed at {pitch} rad: {reach}");
            assert!(reach <= TETHER_LIMIT, "{pitch} rad: {reach}");
        }
        for sweep in [Sweep::Walk, Sweep::KneeLift] {
            let mut c = Cloth::pattern();
            c.reseed(&swept(sweep, 0.));
            let mut peak = 0_f32;
            for step in 1..=240 {
                assert!(c.step(&swept(sweep, step as f32 * H)));
                peak = peak.max(overreach(&c, 1.));
            }
            println!("{sweep:?}: {peak}");
            assert!(peak <= TETHER_LIMIT, "{sweep:?}: {peak}");
        }
    }

    #[test]
    fn a_kick_never_tears_a_seam_or_link() {
        for pitch in KICKS_RAD {
            let mut c = Cloth::pattern();
            c.reseed(&kicked(pitch));
            let ratio = |l: &Link| c.nodes[l.a].p.distance(c.nodes[l.b].p) / l.length;
            let worst = c.links.iter().map(ratio).fold(0., f32::max);
            // The skirt's closing seam, opposite the lifted thigh's pull.
            let seam = c
                .links
                .iter()
                .find(|l| [l.a, l.b] == [0, COLS - 1] || [l.b, l.a] == [0, COLS - 1])
                .map(ratio)
                .unwrap();
            println!("{pitch} rad: worst link {worst}, seam {seam}");
            assert!(worst < MAX_SHOWN_RATIO + 0.02, "{pitch} rad: {worst}");
            assert!(seam < 1.1, "{pitch} rad: {seam}");
            c.measure(&threadfit::envelope(&kicked(pitch), &default()));
            assert!(c.gap_mm.unwrap() > 2., "{:?}", c.gap_mm);
        }
    }

    // Past about 106 degrees the thigh fills the front of the jacket, so contact
    // and cloth length cannot both hold. Length wins, on either leg or both.
    #[test]
    fn no_kick_past_the_jacket_tears_a_link() {
        const LEGS: [&[usize]; 3] = [&[9], &[15], &[9, 15]];
        let mut peak = 0_f32;
        for (straight, legs) in [false, true].into_iter().flat_map(|s| LEGS.map(|l| (s, l))) {
            for pitch in (0..=12).map(|k| 1.8 + k as f32 * 0.03) {
                let mut a = standing();
                let shin = Quat::from_rotation_x(-pitch) * Vec3::NEG_Y * 0.4;
                for &hip in legs {
                    a[hip + 1].pose.translation = a[hip].pose.translation + shin;
                    a[hip + 2].pose.translation = a[hip + 1].pose.translation
                        + if straight { shin } else { Vec3::NEG_Y * 0.4 };
                }
                let mut c = Cloth::pattern();
                c.reseed(&a);
                let case = format!("{pitch} rad, straight {straight}, hips {legs:?}");
                let longest = |c: &Cloth, p: &[Vec3]| {
                    let ratio = |l: &Link| p[l.a].distance(p[l.b]) / l.length;
                    c.links.iter().map(ratio).fold(0., f32::max)
                };
                let nodes: Vec<Vec3> = c.nodes.iter().map(|n| n.p).collect();
                let fitted = longest(&c, &nodes);
                c.prepare_display(&a, false);
                let shown = longest(&c, &c.display);
                let reach = overreach(&c, 1.).max(shown_overreach(&c, 1.));
                assert!(reach <= TETHER_LIMIT, "{case}: tether at {reach}");
                assert!(
                    fitted.max(shown) <= 1.401,
                    "{case}: {fitted}, shown {shown}"
                );
                peak = peak.max(fitted).max(shown);
            }
        }
        println!("longest link {peak}");
    }

    #[test]
    fn a_fit_scans_the_layers_a_bounded_number_of_times() {
        for pitch in KICKS_RAD {
            let mut c = Cloth::pattern();
            c.reseed(&kicked(pitch));
            println!("{pitch} rad: {} scans", c.layer_scans);
            assert!(c.layer_scans <= 29, "{pitch} rad: {}", c.layer_scans);
            assert_eq!(crossings(&c).0, 0, "{pitch} rad");
        }
    }

    #[test]
    fn a_reseed_forgets_the_last_pace() {
        let run = |c: &mut Cloth, a: &mut [Anchor; 21], speed_mps: f32| {
            for _ in 0..12 {
                for n in a.iter_mut() {
                    n.pose.translation.x += speed_mps * H;
                }
                assert!(c.step(a));
            }
        };
        // 5.5 m/s keeps whichever cadence came before it.
        let start = standing();
        let mut fresh = Cloth::pattern();
        fresh.reseed(&start);
        run(&mut fresh, &mut start.clone(), 5.5);
        assert_eq!(fresh.cadence, Cadence::Steady);
        for reset in [true, false] {
            let mut c = Cloth::pattern();
            let mut a = start;
            c.reseed(&a);
            run(&mut c, &mut a, 9.);
            assert_eq!(c.cadence, Cadence::Fast);
            if reset {
                // The next step reseeds.
                c.reset();
            } else {
                c.reseed(&start);
            }
            run(&mut c, &mut start.clone(), 5.5);
            assert_eq!(c.cadence, Cadence::Steady, "reset {reset}");
            if !reset {
                assert_eq!(history_bits(&c), history_bits(&fresh));
            }
        }
    }

    #[test]
    fn contact_stops_the_fall_without_adding_speed() {
        let a = standing();
        let body = threadfit::envelope(&a, &default());
        let reach = Reach::new(&body, &body);
        let mut c = Cloth::pattern();
        c.reseed(&a);
        let node = c.nodes.iter().position(|n| n.free).unwrap();
        c.held.clear();
        c.held.resize(c.nodes.len(), false);
        // Outside the lowest leg capsule, clear of every other.
        let shin = body.shapes[..body.active]
            .iter()
            .min_by(|s, t| (s.a.y + s.b.y).total_cmp(&(t.a.y + t.b.y)))
            .unwrap();
        let along = (shin.b - shin.a).normalize();
        let out = (Vec3::X * shin.a.x.signum()).reject_from(along).normalize();
        let surface = shin.a.midpoint(shin.b) + out * 0.2;
        let surface = surface - out * shin.gap(surface, THICKNESS);
        for (sink_m, slide_m) in [(0.001, 0.), (0.002, 0.003), (0.0001, 0.001)] {
            let slide = Vec3::Z * slide_m;
            c.nodes[node].prev = surface + out * 0.0005;
            c.nodes[node].p = surface - out * sink_m + slide;
            c.meet_body([&body; 2], &reach, false);
            let n = &c.nodes[node];
            assert!(shin.gap(n.p, THICKNESS) > -1e-5);
            let v = n.p - n.prev;
            // `v` is metres per substep. Nothing inward survives to pump the
            // next step, and the push out is not a bounce.
            assert!(v.dot(out) > -1e-4, "{v} along {out}");
            assert!(v.dot(out) < 1e-4, "{v} along {out}");
            assert!(
                (v.dot(Vec3::Z) - slide_m).abs() < 1e-4 + 0.1 * slide_m,
                "{v}"
            );
        }
    }

    // One triangle at rest across a shin, its corners clear and its middle 5 mm
    // inside. Only the final clearance of a step can move it.
    #[test]
    fn the_last_clearance_of_a_step_adds_no_speed() {
        let a = standing();
        let body = threadfit::envelope(&a, &default());
        let shin = body.shapes[..body.active]
            .iter()
            .min_by(|s, t| (s.a.y + s.b.y).total_cmp(&(t.a.y + t.b.y)))
            .unwrap();
        let along = (shin.b - shin.a).normalize();
        let out = (Vec3::X * shin.a.x.signum()).reject_from(along).normalize();
        let depth = shin.radius + THICKNESS - 0.005;
        let half = ((shin.radius + THICKNESS + 0.001).powi(2) - depth * depth).sqrt();
        let side = along.cross(out) * half;
        let mid = shin.a.midpoint(shin.b) + out * depth;
        for slide in [Vec3::ZERO, along * 0.002] {
            let mut c = Cloth::pattern();
            c.reseed(&a);
            let face = c
                .faces
                .iter()
                .position(|f| f.iter().all(|&i| c.nodes[i].free))
                .unwrap();
            let ids = c.faces[face];
            c.faces.fill(ids);
            c.links.clear();
            c.bends.clear();
            c.shears.clear();
            c.tethers.clear();
            for w in &mut c.weaves {
                w.guide_k = 0.;
                w.damping = 1.;
                w.max_offset_m = 10.;
            }
            c.wind = Vec3::Y * 9.81;
            let corners = [
                side + along * 0.02,
                -side + along * 0.02,
                side - along * 0.03,
            ];
            for (i, corner) in ids.into_iter().zip(corners) {
                c.nodes[i].p = mid + corner;
                c.nodes[i].prev = mid + corner - slide;
            }
            assert!(c.step(&a));
            for (i, corner) in ids.into_iter().zip(corners) {
                let n = &c.nodes[i];
                let push = n.p - (mid + corner + slide);
                assert!(push.length() > 0.002, "{push}");
                // The push alone would read as over 0.2 m/s next step.
                let v = n.p - n.prev;
                assert!(v.distance(slide) < 1e-5, "{v} after {slide}");
            }
        }
    }

    #[test]
    fn a_push_takes_the_speed_of_the_surface_beside_it() {
        let mut now = threadfit::envelope(&standing(), &default());
        now.active = 1;
        let mut old = now;
        let s = now.shapes[0];
        // The capsule swung about its `a` end.
        let swing = Vec3::new(0., 0., 0.004);
        old.shapes[0].b -= swing;
        let side = (s.b - s.a).any_orthonormal_vector() * (s.radius + THICKNESS);
        for along in [0.25, 0.5] {
            let v = Cloth::surface_travel(&old, &now, s.a.lerp(s.b, along) + side);
            assert!(v.distance(swing * along) < 1e-6, "{along}: {v}");
        }
        assert_eq!(Cloth::surface_travel(&now, &now, s.a + side), Vec3::ZERO);
    }

    #[test]
    fn a_pinned_hinge_carried_along_feels_no_rayleigh_damping() {
        let mut c = Cloth::pattern();
        c.reseed(&standing());
        let mut bends = std::mem::take(&mut c.bends);
        let mut pinned = 0;
        for bend in &mut bends {
            let free = bend.ids.iter().filter(|&&i| c.nodes[i].free).count();
            if !(1..4).contains(&free) {
                continue;
            }
            pinned += 1;
            let mut moved = |carry: Vec3| {
                bend.lambda = 0.;
                for &i in &bend.ids {
                    c.nodes[i].p = c.nodes[i].local;
                    c.nodes[i].prev = c.nodes[i].p - carry;
                }
                bend.project(&mut c.nodes, 1., 4., 10.);
                bend.ids.map(|i| c.nodes[i].p)
            };
            let still = moved(Vec3::ZERO);
            for carry in [Vec3::X, Vec3::Y, Vec3::Z] {
                for (a, b) in moved(carry * 0.01).into_iter().zip(still) {
                    assert!(a.distance(b) < 2e-6, "{a} {b} carried along {carry}");
                }
            }
        }
        assert!(pinned > 0);
    }

    #[test]
    fn tethers_hold_the_hem_when_the_links_go_soft() {
        // A strong wind on links too soft to carry it.
        let hang = |tethered: bool| {
            let mut c = Cloth::pattern();
            let a = standing();
            c.reseed(&a);
            for l in &mut c.links {
                l.alpha *= 1e6;
            }
            if !tethered {
                c.tethers.clear();
            }
            // Fitting relaxes a sheared weave, which hides what the step held.
            c.shears.clear();
            c.wind = Vec3::new(0., -150., 0.);
            let lengths = Cloth::pattern().tethers;
            let mut peak = 0_f32;
            for _ in 0..120 {
                assert!(c.step(&a));
                for t in &lengths {
                    let reach = c.nodes[t.node].p.distance(c.nodes[t.pin].p);
                    peak = peak.max(reach / t.length);
                }
            }
            peak
        };
        let (free, held) = (hang(false), hang(true));
        println!("reach over cut length: free {free}, tethered {held}");
        assert!(free > 1.2, "{free}");
        // Body contact has the last word and may add a little.
        assert!(held < 1.05, "{held}");
    }

    #[test]
    fn a_hitch_or_a_violent_dodge_stays_bounded_at_both_cadences() {
        let mut c = Cloth::pattern();
        let mut a = standing();
        c.reseed(&a);
        let mut seen = [false; 2];
        let mut noise = 0x2545_f491_u32;
        for step in 0..600 {
            // Steady, then 18 m/s zigzags with whip turns, then 0.9 m pops
            // like the first step after a 500 ms hitch.
            let shift = match step / 200 {
                0 => 1.4 * H,
                1 => 18. * H * if step / 10 % 2 == 0 { 1. } else { -1. },
                _ if step % 40 == 0 => 0.9,
                _ => 0.,
            };
            for n in &mut a {
                n.pose.translation.x += shift;
            }
            if step / 200 == 1 {
                noise ^= noise << 13;
                noise ^= noise >> 17;
                noise ^= noise << 5;
                let yaw = (noise as f32 / u32::MAX as f32 - 0.5) * 0.5;
                let hips = a[2].pose.translation;
                turned(&mut a, Quat::from_rotation_y(yaw), hips);
                // Rounding from 200 turns alone reads as movement.
                for n in &mut a {
                    n.pose.rotation = n.pose.rotation.normalize();
                }
            }
            assert!(c.step(&a), "step {step}");
            seen[usize::from(c.cadence == Cadence::Fast)] = true;
            for n in &c.nodes {
                assert!(n.p.is_finite() && n.prev.is_finite());
                assert!(n.p.distance(n.prev) <= MAX_TRAVEL_M + 1e-4);
                assert!(n.p.distance(n.target) < 0.3, "step {step}");
            }
            assert!(
                overreach(&c, 1.) < 1.6,
                "step {step}: {}",
                overreach(&c, 1.)
            );
        }
        assert_eq!(seen, [true; 2]);
        assert!(c.stats.residual_mm < 0.01, "{}", c.stats.residual_mm);
        // It comes to rest afterwards.
        for _ in 0..720 {
            assert!(c.step(&a));
        }
        assert!(c.stats.asleep);
    }

    #[test]
    fn rayleigh_damping_resists_stretching_but_not_carrying() {
        let run = |rayleigh_s: f32, stretch: bool| {
            let weave = Weave {
                rayleigh_s,
                ..TAILORED
            };
            let mut c = Cloth::woven([weave; 4]);
            c.reseed(&standing());
            for (i, n) in c.nodes.iter_mut().enumerate() {
                n.p = n.local;
                let by = if stretch { n.local.y } else { 0.1 };
                n.prev = n.p - Vec3::Y * by * 0.01;
                n.free |= i < COLS;
            }
            for l in &mut c.links {
                l.lambda = 0.;
            }
            c.solve_links(1., 4., H / 2.);
            let moved = |n: &Node| n.p.distance(n.local);
            c.nodes.iter().map(moved).fold(0., f32::max)
        };
        assert!(run(2e-3, false) < 1e-6);
        assert!(run(2e-3, true) > 2. * run(0., true) + 1e-5);
    }

    #[test]
    fn bend_projection_respects_pins_and_both_limits_or_skips_bad_faces() {
        let mut cloth = Cloth::pattern();
        let mut bend = Bend {
            ids: [0, 1, 2, 3],
            rest_rad: 0.,
            alpha: 0.,
            lambda: 0.,
        };
        let nodes = &mut cloth.nodes[..4];
        for (i, n) in nodes.iter_mut().enumerate() {
            n.free = i >= 2;
        }
        for bad in [Vec3::ZERO, Vec3::X * 2., Vec3::NAN, Vec3::INFINITY] {
            for points in [
                [Vec3::ZERO, Vec3::X, bad, Vec3::Y],
                [Vec3::ZERO, Vec3::X, Vec3::Y, bad],
                [Vec3::ZERO, Vec3::ZERO, Vec3::Y, Vec3::Z],
            ] {
                for (n, p) in nodes.iter_mut().zip(points) {
                    n.p = p;
                }
                bend.project(nodes, 1., 1., 0.);
                assert_eq!(bend.lambda, 0.);
                for (n, p) in nodes.iter().zip(points) {
                    assert_eq!(
                        n.p.to_array().map(f32::to_bits),
                        p.to_array().map(f32::to_bits)
                    );
                }
            }
        }
        for size in [0.001, 0.1] {
            let cut = [Vec3::ZERO, Vec3::X, Vec3::Y, Vec3::Y + Vec3::Z * 0.01].map(|p| p * size);
            for (n, p) in nodes.iter_mut().zip(cut) {
                n.p = p;
            }
            bend.lambda = 0.;
            let (before, g) = dihedral(cut).unwrap();
            bend.project(nodes, 0.8, 1., 0.);
            let after = dihedral(bend.ids.map(|i| nodes[i].p)).unwrap().0;
            assert!(after.abs() < before.abs());
            assert_eq!([nodes[0].p, nodes[1].p], [cut[0], cut[1]]);
            let change = bend.lambda.abs() * (g[2].length_squared() + g[3].length_squared());
            let travel = nodes
                .iter()
                .zip(cut)
                .map(|(n, p)| n.p.distance(p))
                .fold(0., f32::max);
            assert!(change <= 0.100001 && travel <= 0.00040001);
            assert!(change > 0.09999 || travel > 0.00039999);
        }
    }

    #[test]
    fn bends_skip_sleep_and_far_hold_then_resume_without_allocating() {
        let mut cloth = Cloth::pattern();
        let pose = standing();
        for _ in 0..1200 {
            assert!(cloth.step(&pose));
            if cloth.stats.asleep {
                break;
            }
        }
        assert!(cloth.stats.asleep);
        cloth.shears[0].lambda = 1.;
        let asleep = cloth.bend_evals;
        assert!(cloth.step(&pose));
        assert_eq!(cloth.bend_evals, asleep);
        assert_eq!(cloth.shears[0].lambda, 1.);
        cloth.wind = Vec3::X;
        assert!(cloth.step(&pose));
        assert_eq!(cloth.bend_evals, asleep + 4 * 586);
        cloth.set_camera_distance(Some(HOLD_FAR_M + 1.));
        assert_ne!(cloth.shears[0].lambda, 1.);
        cloth.shears[0].lambda = 1.;
        let held = cloth.bend_evals;
        assert!(cloth.step(&pose));
        cloth.prepare_display(&pose, true);
        assert_eq!(cloth.bend_evals, held);
        assert_eq!(cloth.shears[0].lambda, 1.);
        cloth.set_camera_distance(None);
        assert_eq!(
            crate::heap::allocs(|| {
                for _ in 0..12 {
                    assert!(cloth.step(&pose));
                }
            }),
            0
        );
        assert_eq!(cloth.bend_evals, held + 12 * 4 * 586);
    }

    #[test]
    fn rest_fit_clears_faces_and_preserves_cut_lengths_through_kick() {
        let a = standing();
        let mut c = Cloth::pattern();
        // Force a pin and its adjacent edges through the hip envelope.
        c.nodes[0].local.z = 0.09;
        let lengths = |c: &Cloth| c.links.iter().map(|l| l.length).collect::<Vec<_>>();
        let cut = lengths(&c);
        c.reseed(&a);
        c.measure(&threadfit::envelope(&a, &default()));
        assert!(c.gap_mm.unwrap() > 0.);
        assert!(c.nodes.iter().all(|n| n.p == n.prev));
        assert_eq!(cut, lengths(&c));
        let mut kick = a;
        kick[10].pose.translation = kick[9].pose.translation + Vec3::Z * 0.4;
        kick[11].pose.translation = kick[10].pose.translation - Vec3::Y * 0.4;
        c.reset();
        c.reseed(&kick);
        assert_eq!(cut, lengths(&c));
        assert!(c.nodes.iter().all(|n| n.p == n.prev));
    }

    #[test]
    fn display_at_144_hz_clears_moving_thigh_without_advancing_history() {
        let mut clock = super::super::clock::Clock::default();
        let mut a = standing();
        let poses = |a: &[Anchor]| a.iter().map(|n| n.pose).collect();
        clock.advance(0., None, poses(&a)).unwrap();
        let mut c = Cloth::pattern();
        c.reseed(&a);
        let history = |c: &Cloth| c.nodes.iter().map(|n| (n.p, n.prev)).collect::<Vec<_>>();
        let before = history(&c);
        a[10].pose.translation.z += 0.23;
        a[11].pose.translation.z += 0.23;
        let batch = clock
            .advance_with(1. / 144., None, poses(&a), |samples| {
                assert!(c.step(samples));
            })
            .unwrap();
        assert_eq!(batch.steps, 0);
        let body = threadfit::envelope(&a, &default());
        assert!(
            c.faces
                .iter()
                .any(|ids| threadfit::closest(ids.map(|i| c.nodes[i].p), &body, 0.).is_some())
        );
        c.prepare_display(&a, true);
        assert!(c.gap_mm.unwrap() >= 0.);
        let mut meshes = Assets::<Mesh>::default();
        let mut mesh = Mesh::new(PrimitiveTopology::TriangleList, default());
        mesh.insert_indices(Indices::U32(
            c.faces.iter().flatten().map(|&i| i as u32).collect(),
        ));
        mesh.insert_attribute(Mesh::ATTRIBUTE_POSITION, vec![[0.; 3]; c.nodes.len()]);
        mesh.insert_attribute(Mesh::ATTRIBUTE_NORMAL, vec![[0.; 3]; c.nodes.len()]);
        let handle = meshes.add(mesh);
        c.panels.push((handle.clone(), 0..c.nodes.len()));
        let mut visibility = Visibility::Hidden;
        assert!(c.present(
            &mut meshes,
            Some(&GlobalTransform::IDENTITY),
            &mut visibility
        ));
        let Some(bevy::mesh::VertexAttributeValues::Float32x3(rows)) = meshes
            .get(&handle)
            .unwrap()
            .attribute(Mesh::ATTRIBUTE_POSITION)
        else {
            panic!("missing displayed positions")
        };
        assert!(
            rows.iter()
                .copied()
                .map(Vec3::from_array)
                .eq(c.display.iter().copied())
        );
        let mut bevy = meshes.get(&handle).unwrap().clone();
        bevy.compute_normals();
        let normals = |mesh: &Mesh| match mesh.attribute(Mesh::ATTRIBUTE_NORMAL) {
            Some(VertexAttributeValues::Float32x3(rows)) => rows.clone(),
            _ => panic!("missing normals"),
        };
        let shown = normals(meshes.get(&handle).unwrap());
        for (a, b) in shown.into_iter().zip(normals(&bevy)) {
            assert!(Vec3::from(a).distance(b.into()) < 1e-4, "{a:?} {b:?}");
        }
        assert_eq!(before, history(&c));
        assert_eq!(c.stats.steps, 0);
    }

    // A 4.5 m/s run with both thighs swinging, straight and through a turn.
    fn running(t: f32, yaw_rate: f32) -> [Anchor; 21] {
        const SPEED_M_S: f32 = 4.5;
        const STRIDE_RAD_S: f32 = 15.;
        const SWING_RAD: f32 = 0.7;
        const THIGH_M: f32 = 0.4;
        let mut a = standing();
        for (side, phase) in [(9, 0.), (15, std::f32::consts::PI)] {
            let pitch = SWING_RAD * (STRIDE_RAD_S * t + phase).sin();
            let knee =
                a[side].pose.translation + Quat::from_rotation_x(-pitch) * Vec3::NEG_Y * THIGH_M;
            a[side + 1].pose.translation = knee;
            a[side + 2].pose.translation = knee + Vec3::NEG_Y * THIGH_M;
        }
        let yaw = Quat::from_rotation_y(yaw_rate * t);
        let travel = if yaw_rate == 0. {
            Vec3::Z * t
        } else {
            let (sin, cos) = (yaw_rate * t).sin_cos();
            Vec3::new(1. - cos, 0., sin) / yaw_rate
        } * SPEED_M_S;
        for n in &mut a {
            n.pose.translation = travel + yaw * n.pose.translation;
            n.pose.rotation = yaw * n.pose.rotation;
        }
        a
    }

    fn history_bits(c: &Cloth) -> Vec<[u32; 6]> {
        c.nodes
            .iter()
            .map(|n| {
                let [a, b, c] = n.p.to_array().map(f32::to_bits);
                let [d, e, f] = n.prev.to_array().map(f32::to_bits);
                [a, b, c, d, e, f]
            })
            .collect()
    }

    #[test]
    fn display_pins_track_a_4_5_m_s_run_at_144_hz_without_touching_history() {
        const SECONDS: u32 = 2;
        const MAX_PIN_ERROR_MM: f32 = 1.;
        for (hz, yaw_rate) in [(144, 0.), (144, 3.), (60, 0.)] {
            let mut clock = super::super::clock::Clock::default();
            let mut shown = Cloth::pattern();
            // The control never prepares a display buffer.
            let mut control = Cloth::pattern();
            let (mut error, mut lag, mut idle, mut crossed) = (0_f32, 0_f32, 0, 0);
            for frame in 0..=SECONDS * hz {
                let t = f64::from(frame) / f64::from(hz);
                let a = running(t as f32, yaw_rate);
                let batch = clock
                    .advance_with(t, None, a.iter().map(|n| n.pose).collect(), |samples| {
                        assert!(shown.step(samples));
                        assert!(control.step(samples));
                    })
                    .unwrap();
                if batch.reset.is_some() {
                    shown.reseed(&a);
                    control.reseed(&a);
                }
                idle += u32::from(frame > 0 && batch.steps == 0);
                shown.prepare_display(&a, true);
                assert!(
                    shown.gap_mm.unwrap() >= 0.,
                    "{hz} Hz frame {frame}: {:?}",
                    shown.gap_mm
                );
                assert_eq!(history_bits(&shown), history_bits(&control));
                let body = threadfit::envelope(&a, &default());
                crossed += u32::from(shown.faces.iter().any(|ids| {
                    threadfit::closest(ids.map(|i| shown.nodes[i].p), &body, 0.).is_some()
                }));
                for (n, p) in shown.nodes.iter().zip(&shown.display) {
                    if !n.free {
                        let pin = Cloth::fit(
                            &body,
                            &Reach::new(&body, &body),
                            Cloth::guide(n, Cloth::seat(n.slot, &a), &a, &default()),
                        );
                        error = error.max(p.distance(pin) * 1000.);
                        lag = lag.max(n.p.distance(pin) * 1000.);
                    }
                }
            }
            println!(
                "{hz} Hz yaw {yaw_rate}: pin {error:.4} mm, uncarried {lag:.4} mm, idle {idle}, crossed {crossed}"
            );
            assert!(error <= MAX_PIN_ERROR_MM, "{hz} Hz pin error {error} mm");
            assert_eq!(shown.stats.steps, SECONDS * 120);
            if hz == 144 {
                // Without the carry this run trails by one leftover step.
                assert!(lag > 30., "{lag} mm");
                assert!(idle > 0 && crossed > 0);
            }
        }
    }

    fn turned(a: &mut [Anchor; 21], by: Quat, about: Vec3) {
        for n in a {
            n.pose.translation = about + by * (n.pose.translation - about);
            n.pose.rotation = by * n.pose.rotation;
        }
    }

    // Twist and shift the chest and arms against the pelvis. Whole-body motion
    // is carried rigidly, so only relative motion excites the panels.
    fn sway(a: &mut [Anchor; 21], yaw: f32, shift_m: f32) {
        let mut upper = *a;
        let about = a[2].pose.translation;
        turned(&mut upper, Quat::from_rotation_y(yaw), about);
        for i in [0, 8, 9 + ELBOW, 9 + HAND, 15 + ELBOW, 15 + HAND] {
            a[i] = upper[i];
            a[i].pose.translation.x += shift_m;
        }
    }

    fn stride(a: &mut [Anchor; 21], swing_rad: f32) {
        for (side, sign) in [(9, 1.), (15, -1.)] {
            let thigh = a[side].pose.translation;
            let knee = thigh + Quat::from_rotation_x(-sign * swing_rad) * Vec3::NEG_Y * 0.4;
            a[side + 1].pose.translation = knee;
            a[side + 2].pose.translation = knee + Vec3::NEG_Y * 0.4;
        }
    }

    #[derive(Clone, Copy, Debug)]
    enum Sweep {
        Walk,
        Dance,
        Jump,
        KneeLift,
        Teleport,
        // The sleeved arm against the garments.
        ArmSwing,
        ArmRun,
        ArmJump,
        ArmDodge,
    }
    // Lower both arms from the T-pose as `locomotion.rs` does, with Yura's
    // proportions. A VRM forearm runs along its local X, so the sleeve hangs
    // toward the hip. Radians: forward swing, drop from level, elbow bend.
    fn arms(a: &mut [Anchor; 21], swing: [f32; 2], drop: f32, bend: f32) {
        const SHOULDER_M: Vec3 = Vec3::new(0.115, 0.373, -0.037);
        const HALF_ARM_M: f32 = 0.22;
        for (side, sign) in [(9, 1.), (15, -1.)] {
            let swing = swing[usize::from(sign < 0.)];
            let upper = Quat::from_rotation_x(-swing) * Quat::from_rotation_z(-sign * drop);
            let lower = upper * Quat::from_rotation_y(-sign * bend);
            let along = Vec3::X * sign * HALF_ARM_M;
            let elbow = SHOULDER_M * Vec3::new(sign, 1., 1.) + upper * along;
            a[side + ELBOW].pose = Transform::from_translation(elbow).with_rotation(lower);
            a[side + HAND].pose =
                Transform::from_translation(elbow + lower * along).with_rotation(lower);
        }
    }

    fn swept(sweep: Sweep, t: f32) -> [Anchor; 21] {
        use std::f32::consts::{PI, TAU};
        // Arm angles from `locomotion.rs`: idle, then what a run, a dash and
        // the air add.
        const DROP_RAD: f32 = 1.34;
        const BEND_RAD: f32 = 0.24;
        let mut a = standing();
        let mut travel = Vec3::ZERO;
        match sweep {
            Sweep::Walk | Sweep::Teleport => {
                let phase = TAU * 0.9 * t;
                stride(&mut a, 0.45 * phase.sin());
                sway(&mut a, 0.12 * phase.sin(), 0.01 * phase.sin());
                travel.z = 1.4 * t;
                if matches!(sweep, Sweep::Teleport) && t >= 1. {
                    travel.x = 5.;
                }
            }
            Sweep::Dance => {
                let phase = TAU * 1.6 * t;
                stride(&mut a, 0.3 * (2. * phase).sin());
                sway(&mut a, 0.7 * phase.sin(), 0.06 * (phase + 0.5 * PI).sin());
                let hips = a[2].pose.translation;
                turned(&mut a, Quat::from_rotation_y(2.5 * t), hips);
                travel.x = 0.25 * (0.5 * phase).sin();
            }
            Sweep::Jump => {
                // Crouch, 0.5 s airborne, then absorb the landing.
                let air = ((t - 0.4) / 0.5).clamp(0., 1.);
                travel.y = 0.3 * 4. * air * (1. - air);
                let bend = |at: f32| (PI * ((t - at) / 0.4).clamp(0., 1.)).sin();
                let crouch = bend(0.) + bend(0.9);
                stride(&mut a, 0.8 * crouch);
                a[0].pose.translation.y -= 0.07 * crouch;
                a[8].pose.translation.y -= 0.035 * crouch;
            }
            Sweep::KneeLift => {
                // Each knee up to 84 degrees in 0.25 s, held, then lowered.
                for (side, start) in [(9, 0.1), (15, 1.1)] {
                    let ramp = |at: f32| ((t - at) / 0.25).clamp(0., 1.);
                    let k = ramp(start) - ramp(start + 0.6);
                    let pitch = 84_f32.to_radians() * k * k * (3. - 2. * k);
                    let knee = a[side].pose.translation
                        + Quat::from_rotation_x(-pitch) * Vec3::NEG_Y * 0.4;
                    a[side + 1].pose.translation = knee;
                    a[side + 2].pose.translation = knee + Vec3::NEG_Y * 0.4;
                }
            }
            Sweep::ArmSwing => {
                let phase = TAU * 0.9 * t;
                stride(&mut a, 0.45 * phase.sin());
                let swing = 0.31 * phase.sin();
                arms(&mut a, [-swing, swing], DROP_RAD, BEND_RAD);
                sway(&mut a, 0.12 * phase.sin(), 0.01 * phase.sin());
                travel.z = 1.4 * t;
            }
            Sweep::ArmRun => {
                let phase = 15. * t;
                stride(&mut a, 0.7 * phase.sin());
                let swing = 0.69 * phase.sin();
                arms(&mut a, [-swing, swing], DROP_RAD - 0.07, BEND_RAD + 0.85);
                sway(&mut a, 0.2 * phase.sin(), 0.);
                travel.z = 4.5 * t;
            }
            Sweep::ArmJump => {
                // Arms thrown overhead in the air, then dropped to the sides.
                let air = ((t - 0.4) / 0.5).clamp(0., 1.);
                travel.y = 0.3 * 4. * air * (1. - air);
                let up = 2.6 * (PI * ((t - 0.2) / 0.9).clamp(0., 1.)).sin();
                arms(
                    &mut a,
                    [up, up],
                    DROP_RAD - 0.53 * air,
                    BEND_RAD + 0.39 * air,
                );
            }
            Sweep::ArmDodge => {
                // A quick side step with a lean, the arms folding in and out.
                let k = (PI * ((t - 0.2) / 0.6).clamp(0., 1.)).sin();
                stride(&mut a, 0.6 * k);
                arms(
                    &mut a,
                    [-0.44 * k; 2],
                    DROP_RAD - 0.25 * k,
                    BEND_RAD + 0.25 * k,
                );
                sway(&mut a, 0.5 * k, 0.04 * k);
                let hips = a[2].pose.translation;
                turned(&mut a, Quat::from_rotation_z(-0.35 * k), hips);
                let step = ((t - 0.2) / 0.6).clamp(0., 1.);
                travel.x = 2.2 * step * step * (3. - 2. * step);
            }
        }
        for n in &mut a {
            n.pose.translation += travel;
        }
        a
    }

    fn stays_finite_and_clear_at_144_hz(sweep: Sweep) {
        const HZ: u32 = 144;
        const SECONDS: u32 = 2;
        // Deepest particle shortfall against the 3 mm requested clearance.
        // Measured: 0.0000 mm in every sweep, with a 2.25 mm face gap.
        const MAX_RESIDUAL_MM: f32 = 0.01;
        let mut clock = super::super::clock::Clock::default();
        let mut shown = Cloth::pattern();
        let mut control = Cloth::pattern();
        let (mut resets, mut min_gap) = (Vec::new(), f32::INFINITY);
        for frame in 0..=SECONDS * HZ {
            let t = f64::from(frame) / f64::from(HZ);
            let a = swept(sweep, t as f32);
            let batch = clock
                .advance_with(t, None, a.iter().map(|n| n.pose).collect(), |samples| {
                    assert!(shown.step(samples));
                    assert!(control.step(samples));
                })
                .unwrap();
            if let Some(reason) = batch.reset {
                shown.reseed(&a);
                control.reseed(&a);
                resets.push(reason);
                assert!(shown.nodes.iter().all(|n| n.p == n.prev));
            }
            shown.prepare_display(&a, true);
            min_gap = min_gap.min(shown.gap_mm.unwrap());
            assert_eq!(history_bits(&shown), history_bits(&control));
            assert!(shown.display.iter().all(|p| p.is_finite()));
            assert!(
                shown
                    .nodes
                    .iter()
                    .all(|n| n.p.is_finite() && ((n.p - n.prev) / H).is_finite())
            );
        }
        let residual = shown.stats.residual_mm;
        println!("{sweep:?}: residual {residual:.4} mm, min face gap {min_gap:.4} mm");
        assert!(residual < MAX_RESIDUAL_MM, "{sweep:?} residual {residual}");
        assert!(min_gap >= 0., "{sweep:?} face gap {min_gap}");
        let expected: &[_] = if matches!(sweep, Sweep::Teleport) {
            &["seed", "teleport"]
        } else {
            &["seed"]
        };
        assert_eq!(resets, expected);
    }

    #[test]
    fn walk_stays_finite_and_clear_at_144_hz() {
        stays_finite_and_clear_at_144_hz(Sweep::Walk);
    }

    #[test]
    fn dance_stays_finite_and_clear_at_144_hz() {
        stays_finite_and_clear_at_144_hz(Sweep::Dance);
    }

    #[test]
    fn jump_stays_finite_and_clear_at_144_hz() {
        stays_finite_and_clear_at_144_hz(Sweep::Jump);
    }

    #[test]
    fn an_84_degree_knee_lift_stays_finite_and_clear_at_144_hz() {
        stays_finite_and_clear_at_144_hz(Sweep::KneeLift);
    }

    #[test]
    fn teleport_stays_finite_and_clear_at_144_hz() {
        stays_finite_and_clear_at_144_hz(Sweep::Teleport);
    }

    #[test]
    fn gusts_move_every_layer_without_losing_clearance() {
        const HZ: u32 = 144;
        const SECONDS: u32 = 4;
        const MAX_RESIDUAL_MM: f32 = 0.01;
        const DOWNWIND: Vec3 = Vec3::new(0.906, 0., 0.423);
        let storm_mps2 = |t: f32| DOWNWIND * (3.9 + 1.5 * (4. * t).sin());
        // Mean downwind travel of each layer's free particles, in mm.
        let blown = |wind: fn(f32) -> Vec3, sweep: Option<Sweep>| {
            let mut clock = super::super::clock::Clock::default();
            let mut c = Cloth::pattern();
            let mut still = Cloth::pattern();
            let (mut sum, mut count, mut peak) = ([0.; 4], [0.; 4], 0_f32);
            for frame in 0..=SECONDS * HZ {
                let t = f64::from(frame) / f64::from(HZ);
                let a = sweep.map_or_else(standing, |sweep| swept(sweep, t as f32));
                c.wind = wind(t as f32);
                let batch = clock
                    .advance_with(t, None, a.iter().map(|n| n.pose).collect(), |samples| {
                        assert!(c.step(samples) && still.step(samples));
                    })
                    .unwrap();
                if batch.reset.is_some() {
                    c.reseed(&a);
                    still.reseed(&a);
                }
                c.prepare_display(&a, true);
                assert!(c.gap_mm.unwrap() >= 0., "face gap {:?}", c.gap_mm);
                assert!(c.display.iter().all(|p| p.is_finite()));
                for (n, calm) in c.nodes.iter().zip(&still.nodes) {
                    assert!(n.p.is_finite() && n.prev.is_finite());
                    if n.free && t > 1. {
                        let travel = (n.p - calm.p) * 1000.;
                        sum[n.layer as usize] += travel.dot(DOWNWIND);
                        count[n.layer as usize] += 1.;
                        peak = peak.max(travel.length());
                    }
                }
            }
            let residual = c.stats.residual_mm;
            assert!(residual < MAX_RESIDUAL_MM, "residual {residual}");
            (
                std::array::from_fn::<f32, 4, _>(|i| sum[i] / count[i]),
                peak,
            )
        };
        assert_eq!(blown(|_| Vec3::ZERO, None), ([0.; 4], 0.));
        let (breeze, _) = blown(|t| DOWNWIND * (1.5 + 0.4 * (4. * t).sin()), None);
        let (storm, _) = blown(storm_mps2, None);
        println!("mean downwind travel, mm: breeze {breeze:.2?}, storm {storm:.2?}");
        for (breeze, storm) in breeze.into_iter().zip(storm) {
            assert!(breeze > 0.5 && storm > breeze * 1.5, "{breeze} {storm}");
        }
        for sweep in [Sweep::Walk, Sweep::Dance, Sweep::Jump, Sweep::Teleport] {
            let (_, peak) = blown(storm_mps2, Some(sweep));
            // Twice the loosest travel cap: both runs stay within it.
            assert!(peak <= 210., "{sweep:?} {peak}");
        }
    }

    // Twist, shift and lift a knee over 0.15 s, then hold. Returns the mean
    // travel of each layer's free particles past where they come to rest.
    // `amount` scales the whole motion.
    fn overshoot_mm(mut c: Cloth, amount: f32) -> [f32; 4] {
        const DRIVE_STEPS: u32 = 18;
        const STEPS: u32 = 360;
        let pose = |step: u32| {
            let k = (step as f32 / DRIVE_STEPS as f32).min(1.);
            let mut a = standing();
            let k = amount * k;
            stride(&mut a, 0.7 * k);
            sway(&mut a, 0.6 * k, 0.06 * k);
            a
        };
        c.reseed(&pose(0));
        let mut frames = Vec::new();
        for step in 1..=STEPS {
            assert!(c.step(&pose(step)));
            frames.push(c.nodes.iter().map(|n| n.p).collect::<Vec<_>>());
        }
        let rest = &frames[frames.len() - 1];
        let start = &frames[DRIVE_STEPS as usize - 1];
        let mut sum = [0.; 4];
        let mut count = [0.; 4];
        for (i, n) in c.nodes.iter().enumerate().filter(|(_, n)| n.free) {
            // Overshoot lies beyond rest, away from where the drive left it.
            let beyond = (rest[i] - start[i]).normalize_or_zero();
            let peak = frames[DRIVE_STEPS as usize..]
                .iter()
                .map(|f| (f[i] - rest[i]).dot(beyond))
                .fold(0., f32::max);
            sum[n.layer as usize] += peak * 1000.;
            count[n.layer as usize] += 1.;
        }
        std::array::from_fn(|i| sum[i] / count[i])
    }

    #[test]
    fn a_squeezed_sleeve_settles_alike_at_nearby_amplitudes() {
        // A fit that pops the sleeve across the arm at some amplitudes and
        // not at others passes one of these by luck, never all of them.
        const SLEEVE: usize = Layer::Sleeve as usize;
        for amount in [0.9, 0.94, 0.98, 1.02, 1.06, 1.1] {
            let [heavy, light] = [TAILORED, LIGHT]
                .map(|weave| overshoot_mm(Cloth::woven([weave; 4]), amount)[SLEEVE]);
            println!("{amount}: heavy {heavy} light {light} mm");
            assert!(heavy < 0.7 * light, "{amount}: {heavy} {light}");
        }
    }

    #[test]
    fn tailored_weave_settles_with_less_overshoot_than_light() {
        // The same panels and excitation, so only the weave differs.
        let heavy = overshoot_mm(Cloth::woven([TAILORED; 4]), 1.);
        let light = overshoot_mm(Cloth::woven([LIGHT; 4]), 1.);
        let shipped = overshoot_mm(Cloth::pattern(), 1.);
        println!("skirt, scarf, sleeve, jacket mm");
        println!("heavy {heavy:?}\nlight {light:?}\nshipped {shipped:?}");
        for (h, l) in heavy.into_iter().zip(light) {
            assert!(h < 0.7 * l, "{heavy:?} {light:?}");
        }
        // As shipped, the jacket settles closer than the scarf.
        assert!(
            shipped[Layer::Jacket as usize] < 0.7 * shipped[Layer::Scarf as usize],
            "{shipped:?}"
        );
    }

    #[test]
    fn lifting_the_thigh_keeps_panels_clear_with_bounded_velocity_and_stretch() {
        let mut a = standing();
        let mut c = Cloth::pattern();
        c.reseed(&a);
        let mut stretch = 0_f32;
        for frame in 0..48 {
            let pitch = 1.9 * (std::f32::consts::PI * frame as f32 / 48.).sin();
            a[10].pose.translation =
                a[9].pose.translation + Quat::from_rotation_x(-pitch) * Vec3::NEG_Y * 0.4;
            a[11].pose.translation = a[10].pose.translation + Vec3::NEG_Y * 0.4;
            assert!(c.step(&a));
            c.measure(&threadfit::envelope(&a, &default()));
            assert!(c.gap_mm.unwrap() >= 0., "frame {frame}: {:?}", c.gap_mm);
            assert!(c.nodes.iter().all(|n| n.p.distance(n.prev) <= 0.03501));
            for l in &c.links {
                stretch = stretch.max(c.nodes[l.a].p.distance(c.nodes[l.b].p) / l.length);
            }
        }
        // Contacts take priority after relaxation. Permit 0.2 above the
        // 1.3 target during the high kick.
        assert!(stretch < 1.5, "peak stretch {stretch}");
    }

    #[test]
    fn sewn_panels_follow_pins_and_reseed_without_history() {
        let mut a: Vec<Anchor> = (0..21).map(|_| Anchor::default()).collect();
        let mut c = Cloth::pattern();
        let mut reference = Cloth::pattern();
        for _ in 0..12 {
            assert!(c.step(&a));
        }
        assert!(c.stats.peak_mm.iter().all(|x| *x > 0.));
        assert!(c.faces.contains(&[COLS * 2 - 1, COLS, COLS - 1]));
        c.reset();
        for p in &mut a {
            p.pose.translation.x += 5.;
        }
        for cloth in [&mut c, &mut reference] {
            assert!(cloth.step(&a));
        }
        for (a_node, b_node) in c.nodes.iter().zip(&reference.nodes) {
            assert_eq!(a_node.p, b_node.p);
            if !a_node.free {
                assert!(
                    threadfit::envelope(&a, &default())
                        .shapes
                        .iter()
                        .all(|s| s.gap(a_node.p, 0.) >= 0.)
                );
            }
        }
    }

    #[test]
    fn installed_panels_carry_one_uv_per_vertex() {
        let mut world = World::new();
        world.init_resource::<Assets<Mesh>>();
        world.init_resource::<Assets<Silk>>();
        world.init_resource::<Studio>();
        world.init_resource::<RimLight>();
        world.insert_resource(silk::RenderStyleMode::Zzz);
        let owner = world.spawn_empty().id();
        let cloth = Cloth::install(&mut world, owner);
        assert_eq!(cloth.panels.len(), LAYERS.len());
        let materials = world.resource::<Assets<Silk>>();
        assert_eq!(materials.len(), LAYERS.len());
        for (_, material) in materials.iter() {
            assert_eq!(material.style, silk::RenderStyleMode::Zzz as u32);
        }
        for (handle, range) in &cloth.panels {
            let mesh = world.resource::<Assets<Mesh>>().get(handle).unwrap();
            assert_eq!(mesh.count_vertices(), range.len());
            let Some(bevy::mesh::VertexAttributeValues::Float32x2(uvs)) =
                mesh.attribute(Mesh::ATTRIBUTE_UV_0)
            else {
                panic!("missing UVs")
            };
            assert_eq!(uvs.len(), range.len());
            assert!(uvs.iter().flatten().all(|x| (0.0..=1.0).contains(x)));
        }
    }

    #[test]
    fn parallel_panel_edges_within_thickness_are_separated() {
        let mut c = Cloth::pattern();
        c.nodes.truncate(6);
        for n in &mut c.nodes {
            n.free = true;
        }
        // Two coplanar triangles with parallel opposing edges along X, separated by 1 mm in Y,
        // staggered so no vertex projects inside the opposing triangle.
        c.nodes[0].p = Vec3::new(0.0, 0.0, 0.0);
        c.nodes[1].p = Vec3::new(0.1, 0.0, 0.0);
        c.nodes[2].p = Vec3::new(0.05, -0.05, 0.0);
        c.nodes[3].p = Vec3::new(0.05, 0.001, 0.0);
        c.nodes[4].p = Vec3::new(0.15, 0.001, 0.0);
        c.nodes[5].p = Vec3::new(0.10, 0.051, 0.0);
        c.faces = vec![[0, 1, 2], [3, 4, 5]];
        c.separate();
        assert!(c.stats.self_hits > 0);
        let top_y = 0.75 * c.nodes[3].p.y + 0.25 * c.nodes[4].p.y;
        let bot_y = 0.25 * c.nodes[0].p.y + 0.75 * c.nodes[1].p.y;
        let gap_y = top_y - bot_y;
        assert!(
            gap_y >= THICKNESS - 1e-4,
            "expected parallel edges separated to >= {THICKNESS}, got {gap_y}"
        );
    }

    // One skirt face in the XY plane, wound to +Z, and one jacket face, moved
    // from `from` to `to` in one substep.
    fn two_faces(from: [Vec3; 6], to: [Vec3; 6]) -> Cloth {
        let mut c = Cloth::pattern();
        c.nodes.truncate(6);
        for (i, n) in c.nodes.iter_mut().enumerate() {
            n.layer = if i < 3 { Layer::Skirt } else { Layer::Jacket };
            n.free = true;
            (n.p, n.prev) = (to[i], from[i]);
        }
        c.from = from.to_vec();
        c.faces = vec![[0, 1, 2], [3, 4, 5]];
        c.sheets = [0..1, 0..0, 0..0, 1..2];
        c
    }

    const INNER: [Vec3; 3] = [
        Vec3::new(-0.05, -0.05, 0.),
        Vec3::new(0.05, -0.05, 0.),
        Vec3::new(0., 0.05, 0.),
    ];

    // The jacket face with its first corner at `tip`, the others held well out.
    fn flap(tip: Vec3) -> [Vec3; 6] {
        let [a, b, c] = INNER;
        let [d, e] = [Vec3::new(-0.01, 0.01, 0.03), Vec3::new(0.01, 0.01, 0.03)];
        [a, b, c, tip, d, e]
    }

    #[test]
    fn a_fast_outer_node_cannot_tunnel_through_an_inner_face() {
        let (from, to) = (flap(Vec3::Z * 0.02), flap(Vec3::Z * -0.02));
        // Both ends are far outside the contact thickness, so the discrete
        // pass never sees the pair.
        let mut discrete = two_faces(from, to);
        discrete.separate();
        assert_eq!(discrete.nodes[3].p, to[3]);
        let mut c = two_faces(from, to);
        c.sweep_layers(1.);
        assert_eq!((c.ccd_calls[0], c.ccd_hits[0]), (1, 1));
        assert!(
            (c.nodes[3].p.z - THICKNESS).abs() < 1e-6,
            "{}",
            c.nodes[3].p
        );
        // The push adds no speed, and the inner face never yields.
        assert!((c.nodes[3].p.z - c.nodes[3].prev.z).abs() < 1e-6);
        assert!(c.nodes.iter().zip(INNER).all(|(n, p)| n.p == p));
    }

    #[test]
    fn a_fast_node_that_misses_the_face_passes_cleanly() {
        // Past a slanted edge: inside the face's box, outside the face.
        let beside = Vec3::new(0.04, 0.03, 0.);
        let (from, to) = (flap(beside + Vec3::Z * 0.02), flap(beside - Vec3::Z * 0.02));
        let mut c = two_faces(from, to);
        c.sweep_layers(1.);
        assert_eq!(c.ccd_hits, [0, 0]);
        assert!(c.ccd_calls[0] > 0, "the query itself must reject it");
        assert!(c.nodes.iter().zip(to).all(|(n, p)| n.p == p));
        // Fast but staying outside needs no query at all.
        let mut c = two_faces(
            flap(Vec3::new(-0.03, 0., 0.02)),
            flap(Vec3::new(0.03, 0., 0.01)),
        );
        c.sweep_layers(1.);
        assert_eq!(c.ccd_calls, [0, 0]);
    }

    #[test]
    fn swept_contact_catches_crossing_edges_and_a_poking_inner_vertex() {
        // A jacket edge sweeps through the skirt's lower edge, while every
        // jacket vertex passes outside the skirt face.
        let at = |z: f32| {
            let [a, b, c] = INNER;
            let [d, e] = [Vec3::new(0., -0.08, z), Vec3::new(0., -0.02, z)];
            [a, b, c, d, e, Vec3::new(0.02, -0.08, z + 0.02)]
        };
        // Both ends of that edge go through. The third corner stays 20 mm
        // ahead of them and only reaches the face's plane.
        let (from, to) = (at(0.02), at(-0.02));
        let mut c = two_faces(from, to);
        c.sweep_layers(1.);
        assert!(c.ccd_hits[1] > 0, "{:?}", c.ccd_hits);
        assert!(c.nodes[3].p.z > to[3].z && c.nodes[4].p.z > to[4].z);

        // A wide jacket face falls past one skirt corner.
        let jacket = |z: f32| INNER.map(|p| p * 0.5 + Vec3::new(0., 0.05, z));
        let [a, b, d] = INNER;
        let pose = |z| {
            let [e, f, g] = jacket(z);
            [a, b, d, e, f, g]
        };
        let mut c = two_faces(pose(0.02), pose(-0.02));
        c.sweep_layers(1.);
        assert!(c.ccd_hits[0] > 0);
        let [e, f, g] = [3, 4, 5].map(|i| c.nodes[i].p);
        let normal = (f - e).cross(g - e).normalize();
        let normal = normal * normal.z.signum();
        assert!((INNER[2] - e).dot(normal) <= 0., "still poking through");
    }

    // Tie the only free node to a pin at their starting distance, then check
    // that the swept pass leaves it where the next substep can use it.
    fn barely_moves_the_free_node(mut c: Cloth, pin: usize, node: usize) {
        let length = c.nodes[node].p.distance(c.nodes[pin].p);
        c.tethers = vec![Tether { node, pin, length }];
        let at: Vec<Vec3> = c.nodes.iter().map(|n| n.p).collect();
        c.sweep_pass(1.);
        assert!(c.stats.self_hits > 0, "no contact reached the response");
        for (i, (n, &p)) in c.nodes.iter().zip(&at).enumerate() {
            // Depth over weight would be metres. The push is near depth / 5.
            assert!(n.p.distance(p) < 0.006, "node {i} moved to {}", n.p);
            assert!(n.free || n.p == p);
        }
        let n = &c.nodes[node];
        assert!(n.p != at[node]);
        // The other side travels 40 mm. The free node takes almost none.
        assert!((n.p - n.prev).length() < 0.001, "{}", n.p - n.prev);
        assert!(!c.hold_tethers(1.), "tether overrun");
    }

    #[test]
    fn a_contact_on_a_face_beside_its_pins_stays_bounded() {
        // The inner apex comes out through a jacket face whose pinned edge
        // passes just below it, leaving the free corner a weight of 0.002.
        let [a, b, c] = INNER;
        let edge_y = (c.y - 0.002 * 0.2) / 0.998;
        let [d, e] = [-0.08, 0.08].map(|x| Vec3::new(x, edge_y, 0.));
        let f = Vec3::new(0., 0.2, 0.);
        let from = [a, b, c - Vec3::Z * 0.02, d, e, f];
        let to = [a, b, c + Vec3::Z * 0.02, d, e, f];
        let mut cloth = two_faces(from, to);
        for n in &mut cloth.nodes[3..5] {
            n.free = false;
        }
        let w = cloth.weights(2, [3, 4, 5]);
        assert!((w[2] - 0.002).abs() < 1e-5, "{w:?}");
        barely_moves_the_free_node(cloth, 3, 5);
    }

    #[test]
    fn a_contact_on_an_edge_beside_its_pin_stays_bounded() {
        // A jacket edge falls through the skirt's lower edge and catches it
        // 0.002 of the way from its pin.
        let [a, b, c] = INNER;
        // The free end hangs outside the skirt face, so only the edges meet.
        let at = |z| {
            let pin = Vec3::new(0., a.y + 0.0001, z);
            let free = Vec3::new(0., a.y - 0.0499, z);
            [a, b, c, pin, free, Vec3::new(0.02, -0.08, 0.02)]
        };
        let mut cloth = two_faces(at(0.02), at(-0.02));
        // Its own travel is nil, so any speed it ends with came from the lift.
        cloth.nodes[4].prev = cloth.nodes[4].p;
        cloth.nodes[3].free = false;
        cloth.nodes[5].free = false;
        // The skirt edge travels, to show how much of it the free node takes.
        for n in &mut cloth.nodes[..2] {
            n.prev = n.p - Vec3::Z * 0.04;
        }
        barely_moves_the_free_node(cloth, 3, 4);
    }

    #[test]
    fn a_lone_free_node_is_never_pushed_past_one_step_of_travel() {
        let (from, to) = (flap(Vec3::Z * 0.02), flap(Vec3::Z * -0.02));
        let mut c = two_faces(from, to);
        c.sweep_pass(0.5);
        let moved = c.nodes[3].p.distance(to[3]);
        assert!((moved - MAX_TRAVEL_M * 0.5).abs() < 1e-6, "{moved}");
    }

    #[test]
    fn swept_contact_ignores_non_finite_geometry() {
        for bad in [f32::NAN, f32::INFINITY] {
            for (corner, start) in (0..6).flat_map(|i| [(i, false), (i, true)]) {
                let (mut from, mut to) = (flap(Vec3::Z * 0.02), flap(Vec3::Z * -0.02));
                if start {
                    from[corner] = Vec3::splat(bad);
                } else {
                    to[corner] = Vec3::splat(bad);
                }
                let mut c = two_faces(from, to);
                // Speed is separate state, so a bad start can leave it finite.
                if start {
                    c.nodes[corner].prev = to[corner];
                }
                c.sweep_layers(1.);
                for (i, (n, p)) in c.nodes.iter().zip(to).enumerate() {
                    // Contacts among the finite corners may still resolve. A
                    // bad start on the inner face or the crossing tip leaves
                    // none.
                    let limit = if start && corner < 4 {
                        0.
                    } else {
                        MAX_TRAVEL_M + 1e-6
                    };
                    assert!(
                        i == corner || n.p.distance(p) <= limit,
                        "{bad} {corner} {start}: node {i} at {}",
                        n.p
                    );
                    assert!(i == corner || n.prev.is_finite(), "{bad} {corner} {start}");
                }
            }
            let mut c = two_faces(flap(Vec3::Z * 0.02), flap(Vec3::Z * -0.02));
            let at: Vec<Vec3> = c.nodes.iter().map(|n| n.p).collect();
            let weights = [1., -0.5, -0.25, -0.25];
            c.lift([3, 0, 1, 2], weights, Vec3::Z, bad, 1.);
            c.lift([3, 0, 1, 2], weights, Vec3::splat(bad), 0.01, 1.);
            c.lift([3, 0, 1, 2], [bad, -0.5, -0.25, -0.25], Vec3::Z, 0.01, 1.);
            assert!(c.nodes.iter().zip(at).all(|(n, p)| n.p == p));
        }
    }

    // The jacket is pushed back past where it started, and the sleeve is only
    // near it there. Its box from before the push would cull the pair.
    #[test]
    fn swept_contact_sees_a_layer_where_an_earlier_push_left_it() {
        let [a, b, c] = INNER;
        let jacket = |z| INNER.map(|p| p * 0.5 + Vec3::Z * z);
        let sleeve = |z| {
            let [d, e] = [Vec3::new(-0.01, 0.01, 0.03), Vec3::new(0.01, 0.01, 0.03)];
            [Vec3::new(0., -0.005, z), d, e]
        };
        let pose = |j, s| {
            let ([d, e, f], [g, h, i]) = (jacket(j), sleeve(s));
            [a, b, c, d, e, f, g, h, i]
        };
        let (from, to) = (pose(0.001, 0.0045), pose(-0.02, 0.0015));
        let mut cloth = Cloth::pattern();
        cloth.nodes.truncate(9);
        for (i, n) in cloth.nodes.iter_mut().enumerate() {
            n.layer = [Layer::Skirt, Layer::Jacket, Layer::Sleeve][i / 3];
            n.free = true;
            (n.p, n.prev) = (to[i], from[i]);
        }
        cloth.from = from.to_vec();
        cloth.faces = vec![[0, 1, 2], [3, 4, 5], [6, 7, 8]];
        cloth.sheets = [0..1, 0..0, 2..3, 1..2];
        cloth.sweep_layers(1.);
        let z = |i: usize| cloth.nodes[i].p.z;
        assert!((z(3) - THICKNESS).abs() < 1e-6, "jacket at {}", z(3));
        assert!(z(6) >= z(3) + THICKNESS - 1e-6, "sleeve at {}", z(6));
    }

    // Fire a jacket node at the skirt face from a seeded grid of directions.
    #[test]
    fn swept_contact_stops_every_tunnel_of_a_seeded_volley() {
        let mut seed = 0x9e37_79b9_u32;
        let mut unit = || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            (seed >> 8) as f32 / (1 << 24) as f32
        };
        let (mut shots, mut before, mut after, mut calls) = (0, 0, 0, 0);
        for _ in 0..4096 {
            let start = Vec3::new(
                unit() * 0.1 - 0.05,
                unit() * 0.1 - 0.05,
                unit() * 0.03 + 0.004,
            );
            let end = Vec3::new(
                unit() * 0.1 - 0.05,
                unit() * 0.1 - 0.05,
                -unit() * 0.03 - 0.004,
            );
            // Where the path meets the plane, and whether that is in the face.
            let hit = start.lerp(end, start.z / (start.z - end.z));
            let inside = (0..3).all(|k| {
                let (a, b) = (INNER[k], INNER[(k + 1) % 3]);
                (b - a).cross(hit - a).z >= 0.
            });
            if !inside {
                continue;
            }
            shots += 1;
            let mut discrete = two_faces(flap(start), flap(end));
            discrete.separate();
            before += u32::from(discrete.nodes[3].p.z < 0.);
            let mut c = two_faces(flap(start), flap(end));
            c.sweep_layers(1.);
            after += u32::from(c.nodes[3].p.z < 0.);
            calls += c.ccd_calls.iter().sum::<usize>();
        }
        println!("volley: {shots} shots, tunneled {before} -> {after}, {calls} CCD calls");
        assert!(shots > 500);
        assert_eq!((before, after), (shots, 0));
    }

    // Substep crossings between layers over the fast sweeps, without and with
    // the response. Times are of the swept pass alone.
    #[test]
    fn swept_contact_on_moving_layers() {
        const FRAMES: u32 = 240;
        for sweep in [Sweep::Walk, Sweep::KneeLift, Sweep::ArmRun, Sweep::ArmDodge] {
            // The unaudited run times a step as a player's build takes it.
            let run = |dry: bool, unaudited: bool| {
                let mut c = Cloth::pattern();
                c.sweep_dry = dry;
                c.unaudited = unaudited;
                c.reseed(&swept(sweep, 0.));
                let mut slowest_step_s = 0_f64;
                for i in 1..=FRAMES {
                    let pose = swept(sweep, i as f32 * H);
                    let began = std::time::Instant::now();
                    assert!(c.step(&pose));
                    slowest_step_s = slowest_step_s.max(began.elapsed().as_secs_f64());
                }
                (c, slowest_step_s)
            };
            let ((off, _), (on, _)) = (run(true, false), run(false, false));
            let (timed, slowest_step_s) = run(false, true);
            let found = off.ccd_left;
            let per_step = |x: f64| x / f64::from(FRAMES);
            println!(
                "{sweep:?}: substep crossings {found} -> {}; per step: {:.1} CCD calls, {:.2} free and {:.2} pins put back, {:.1} us",
                on.ccd_left,
                per_step(on.ccd_calls.iter().sum::<usize>() as f64),
                per_step(on.put_backs[0] as f64),
                per_step(on.put_backs[1] as f64),
                per_step(timed.sweep_s * 1e6),
            );
            // Only walk never brings the layers into each other.
            assert_eq!(found > 0, !matches!(sweep, Sweep::Walk), "{sweep:?}");
            // The put-back bounds let a few through on the arm fixtures.
            let max_left = match sweep {
                Sweep::ArmRun => 12,
                Sweep::ArmDodge => 35,
                _ => 0,
            };
            assert!(on.ccd_left <= max_left, "{sweep:?}: {}", on.ccd_left);
            assert!(on.pin_lag_m <= MAX_PIN_LAG_M + 1e-5, "{sweep:?}");
            assert!(on.longest_hold <= MAX_PIN_HOLD_SUBSTEPS, "{sweep:?}");
            assert!(on.most_rollbacks <= MAX_PUT_BACK_PASSES, "{sweep:?}");
            println!(
                "{sweep:?}: largest pin return {:.1} mm",
                on.pin_jump_m * 1000.
            );
            println!(
                "{sweep:?}: pin lag {:.1} mm, longest hold {} of {} substeps, most rollback passes {}, slowest swept pass {:.0} us, slowest step {:.0} us",
                on.pin_lag_m * 1000.,
                on.longest_hold,
                on.swept_substeps,
                on.most_rollbacks,
                timed.slowest_sweep_s * 1e6,
                slowest_step_s * 1e6,
            );
            assert!(on.nodes.iter().all(|n| n.p.is_finite()));
        }
    }

    // An order check that shares nothing with the solver's: count skirt and
    // outer edges that pierce the other layer, and outer vertices behind the
    // skirt face they project onto. Also returns the closest signed vertex.
    fn crossings(c: &Cloth) -> (u32, f32) {
        let over_skirt = [Layer::Scarf, Layer::Jacket, Layer::Sleeve];
        [
            crossed(c, &over_skirt, Layer::Skirt),
            crossed(c, &[Layer::Sleeve], Layer::Scarf),
            crossed(c, &[Layer::Sleeve], Layer::Jacket),
        ]
        .into_iter()
        .fold((0, f32::INFINITY), |a, b| (a.0 + b.0, a.1.min(b.1)))
    }

    fn crossed(c: &Cloth, outer: &[Layer], inner: Layer) -> (u32, f32) {
        let at = |f: &[usize; 3]| f.map(|i| c.display[i]);
        let of = |f: &&[usize; 3], layers: &[Layer]| layers.contains(&c.nodes[f[0]].layer);
        // The scarf hangs behind the body, where its winding faces inward.
        let side = if inner == Layer::Scarf { -1. } else { 1. };
        // Moller and Trumbore.
        let pierces = |p: Vec3, q: Vec3, [a, b, d]: [Vec3; 3]| {
            let (dir, e, f) = (q - p, b - a, d - a);
            let h = dir.cross(f);
            let det = e.dot(h);
            if det.abs() < 1e-12 {
                return false;
            }
            let s = p - a;
            let u = s.dot(h) / det;
            let q = s.cross(e);
            let v = dir.dot(q) / det;
            let t = f.dot(q) / det;
            u >= 0. && v >= 0. && u + v <= 1. && (0. ..=1.).contains(&t)
        };
        let (mut bad, mut near) = (0, f32::INFINITY);
        for inner in c.faces.iter().filter(|f| of(f, &[inner])).map(at) {
            let [a, b, d] = inner;
            let normal = (b - a).cross(d - a).normalize() * side;
            for outer in c.faces.iter().filter(|f| of(f, outer)).map(at) {
                for i in 0..3 {
                    let j = (i + 1) % 3;
                    bad += u32::from(pierces(outer[i], outer[j], inner));
                    bad += u32::from(pierces(inner[i], inner[j], outer));
                    let p = outer[i];
                    let height = (p - a).dot(normal);
                    let foot = p - normal * height;
                    let inside = [(a, b), (b, d), (d, a)]
                        .into_iter()
                        .all(|(s, e)| (e - s).cross(foot - s).dot(normal) * side >= 0.);
                    if inside && height.abs() < 0.05 {
                        near = near.min(height * 1000.);
                        bad += u32::from(height <= 0.);
                    }
                }
            }
        }
        (bad, near)
    }

    // Crossings, closest layer gap, closest body gap and contact residual, mm.
    fn layered<const HZ: u32>(sweep: Sweep, ordered: bool) -> (u32, f32, f32, f32) {
        let mut clock = super::super::clock::Clock::default();
        let mut c = Cloth::pattern();
        if !ordered {
            c.clearance_m = [0.; LAYERS.len()];
        }
        let (mut bad, mut near, mut body) = (0, f32::INFINITY, f32::INFINITY);
        for frame in 0..=2 * HZ {
            let t = f64::from(frame) / f64::from(HZ);
            let a = swept(sweep, t as f32);
            let batch = clock
                .advance_with(t, None, a.iter().map(|n| n.pose).collect(), |samples| {
                    assert!(c.step(samples));
                })
                .unwrap();
            if batch.reset.is_some() {
                c.reseed(&a);
            }
            c.prepare_display(&a, true);
            assert!(c.display.iter().all(|p| p.is_finite()));
            let (b, n) = crossings(&c);
            bad += b;
            near = near.min(n);
            body = body.min(c.gap_mm.unwrap());
        }
        if ordered {
            near = near.min(c.stats.min_layer_gap_mm.unwrap_or(f32::INFINITY));
        }
        (bad, near, body, c.stats.residual_mm)
    }

    // `meets` marks the sweeps that bring the layers together at all.
    fn keeps_layer_order(sweep: Sweep, meets: bool) {
        let before = layered::<60>(sweep, false);
        let after = layered::<60>(sweep, true);
        println!("{sweep:?}: crossings, layer, body, residual mm {before:?} -> {after:?}");
        assert_eq!(before.0 > 0, meets, "{sweep:?} unordered crossings");
        assert_eq!(after.0, 0, "{sweep:?} crossings");
        assert!(after.1 > 0., "{sweep:?} layer gap {} mm", after.1);
        assert!(after.2 >= 0., "{sweep:?} body gap {} mm", after.2);
        assert!(after.3 < 0.01, "{sweep:?} residual {} mm", after.3);
    }

    #[test]
    fn knee_lift_keeps_layers_separate_at_144_hz() {
        let (bad, layer, body, residual) = layered::<144>(Sweep::KneeLift, true);
        println!(
            "144 Hz knee lift: {bad} crossings, layer {layer} mm, body {body} mm, residual {residual} mm"
        );
        assert_eq!(bad, 0);
        assert!(layer.is_finite() && layer >= 0.);
        assert!(body.is_finite() && body >= 0.);
        assert!(residual < 0.01);
    }

    #[test]
    fn jacket_and_scarf_stay_outside_the_skirt_through_a_walk() {
        keeps_layer_order(Sweep::Walk, false);
    }

    #[test]
    fn jacket_and_scarf_stay_outside_the_skirt_through_a_dance() {
        keeps_layer_order(Sweep::Dance, false);
    }

    #[test]
    fn jacket_and_scarf_stay_outside_the_skirt_through_a_jump() {
        keeps_layer_order(Sweep::Jump, true);
    }

    #[test]
    fn jacket_and_scarf_stay_outside_the_skirt_through_an_84_degree_knee_lift() {
        keeps_layer_order(Sweep::KneeLift, true);
    }

    #[test]
    fn the_sleeve_stays_outermost_through_an_arm_swing() {
        keeps_layer_order(Sweep::ArmSwing, true);
        stays_finite_and_clear_at_144_hz(Sweep::ArmSwing);
    }

    #[test]
    fn the_sleeve_stays_outermost_through_a_run() {
        keeps_layer_order(Sweep::ArmRun, true);
        stays_finite_and_clear_at_144_hz(Sweep::ArmRun);
    }

    #[test]
    fn the_sleeve_stays_outermost_through_an_overhead_jump() {
        keeps_layer_order(Sweep::ArmJump, true);
        stays_finite_and_clear_at_144_hz(Sweep::ArmJump);
    }

    #[test]
    fn the_sleeve_stays_outermost_through_a_dodge() {
        keeps_layer_order(Sweep::ArmDodge, true);
        stays_finite_and_clear_at_144_hz(Sweep::ArmDodge);
    }

    #[test]
    fn swept_candidates_match_index_order_including_ties_and_restarts() {
        let x_box = |lo, hi| (Vec3A::new(lo, 0., 0.), Vec3A::new(hi, 1., 1.));
        // An enclosing interval, equal lows, signed zero, exact slack,
        // non-finite endpoints and a face separated only on y.
        let mut boxes = [
            x_box(-1., 1.),
            x_box(1., 2.),
            x_box(-3., 3.),
            x_box(-0., 0.),
            x_box(1., 1.),
            x_box(0., 0.),
            x_box(f32::NAN, 2.),
            x_box(-1., f32::NAN),
            (Vec3A::new(0., 2., 0.), Vec3A::new(1., 3., 1.)),
        ];
        let faces = 1..boxes.len();
        let mut sap = Prune::default();
        sap.reserve(boxes.len());
        let mut queries = 0;
        let allocs = crate::heap::allocs(|| {
            for x in [1., -4.] {
                boxes[1] = x_box(x, x + 1.);
                sap.invalidate(faces.clone());
                for under in [
                    x_box(-4., -4.),
                    x_box(0., 1.),
                    x_box(-BOX_SLACK_M, -BOX_SLACK_M),
                    x_box(4., 5.),
                ] {
                    for reach in [0., BOX_SLACK_M] {
                        for first in faces.start..=faces.end {
                            sap.query(&boxes, under, reach, first);
                            let expected =
                                (first..faces.end).filter(|&f| !apart(boxes[f], under, reach));
                            assert!(sap.near.iter().copied().map(usize::from).eq(expected));
                            queries += 1;
                        }
                    }
                }
            }
        });
        assert_eq!((queries, sap.sorts, allocs), (144, 2, 0));
    }

    #[test]
    fn swept_sheet_reuses_one_sort_until_its_bounds_change() {
        let mut c = Cloth::pattern();
        c.from.resize(c.nodes.len(), Vec3::ZERO);
        // One stationary, overlapping triangle per sheet.
        for sheet in &mut c.sheets {
            sheet.end = sheet.start + 1;
            for (i, p) in c.faces[sheet.start].into_iter().zip(INNER) {
                c.from[i] = p;
                c.nodes[i].p = p;
            }
        }
        c.sweep_layers(1.);
        // Five layer combinations, but only three outer sheets.
        assert_eq!((c.prune.checks, c.prune.sorts), (5, 3));
        for i in c.faces[c.sheets[Layer::Sleeve as usize].start] {
            c.nodes[i].p.x += 1.;
            c.from[i] = c.nodes[i].p;
        }
        c.sweep_layers(1.);
        // The whole sleeve is now out of reach. No sort for it.
        assert_eq!((c.prune.checks, c.prune.sorts), (7, 5));
    }

    #[test]
    fn cached_sweep_normals_match_fresh_bits_after_shared_node_moves() {
        let mut c = Cloth::pattern();
        c.reseed(&standing());
        c.from.extend(c.nodes.iter().map(|n| n.p));
        let scarf = c.sheets[Layer::Scarf as usize].start;
        let node = c.faces[scarf][1];
        c.sweep_dry = true;
        c.sweep_layers(1.);
        let bits = |n: Vec3| n.to_array().map(f32::to_bits);
        let compare_normals = |c: &mut Cloth| {
            for f in 0..c.faces.len() {
                let ids = c.faces[f];
                let from = c.face_normals(ids, |i| c.from[i]);
                let to = c.face_normals(ids, |i| c.nodes[i].p);
                for side in 0..2 {
                    assert_eq!(
                        c.normals(f, side).map(bits),
                        [bits(from[side]), bits(to[side])]
                    );
                }
            }
        };
        compare_normals(&mut c);
        assert!(c.incident.of_node(node).len() > 1);
        let before = c.normals(scarf, 1);
        c.nodes[node].p.z += 0.01;
        c.node_moved(node);
        for &f in c.incident.of_node(node) {
            assert!(c.to_normals[usize::from(f)].is_none());
        }
        assert!(c.to_normals[0].is_some());
        compare_normals(&mut c);
        assert_ne!(bits(c.normals(scarf, 1)[1]), bits(before[1]));
        c.from[node] = c.nodes[node].p;
        c.sweep_layers(1.);
        compare_normals(&mut c);
    }

    // `brute` runs the all-pairs scan with every normal and box recomputed, as
    // the pass did before sweep-and-prune.
    #[test]
    fn sweep_and_prune_matches_the_all_pairs_pass_bit_for_bit() {
        const FRAMES: u32 = 240;
        let poses = |sweep| -> Vec<[Anchor; 21]> {
            (0..FRAMES).map(|i| swept(sweep, i as f32 * H)).collect()
        };
        for sweep in [Sweep::Walk, Sweep::KneeLift, Sweep::ArmRun, Sweep::ArmDodge] {
            let poses = poses(sweep);
            let cloth = |brute| {
                let mut c = Cloth::pattern();
                c.unaudited = true;
                c.prune.brute = brute;
                c.sweep_trace = Some(Vec::new());
                c.reseed(&poses[0]);
                c
            };
            let (mut pruned, mut brute) = (cloth(false), cloth(true));
            let mut us = [Vec::new(), Vec::new()];
            let mut allocs = 0;
            let mut pairs = 0;
            for pose in &poses {
                brute.sweep_trace.as_mut().unwrap().clear();
                let began = std::time::Instant::now();
                assert!(brute.step(pose));
                us[1].push(began.elapsed().as_secs_f64() * 1e6);
                // Only the test recorder reserves space outside the measured step.
                let expected = brute.sweep_trace.as_ref().unwrap();
                let trace = pruned.sweep_trace.as_mut().unwrap();
                trace.clear();
                trace.reserve(expected.len());
                let began = std::time::Instant::now();
                allocs += crate::heap::allocs(|| assert!(pruned.step(pose)));
                us[0].push(began.elapsed().as_secs_f64() * 1e6);
                assert_eq!(pruned.sweep_trace.as_ref().unwrap(), expected, "{sweep:?}");
                pairs += expected
                    .iter()
                    .filter(|e| matches!(e, SweepEvent::Pair { .. }))
                    .count();
                assert_eq!(history_bits(&pruned), history_bits(&brute), "{sweep:?}");
                assert_eq!(
                    serde_json::to_string(&pruned.stats).unwrap(),
                    serde_json::to_string(&brute.stats).unwrap(),
                    "{sweep:?}"
                );
                assert_eq!(pruned.ccd_left, brute.ccd_left, "{sweep:?}");
                assert_eq!(
                    pruned.pin_lag_m.to_bits(),
                    brute.pin_lag_m.to_bits(),
                    "{sweep:?}"
                );
                assert_eq!(pruned.put_backs, brute.put_backs, "{sweep:?}");
                assert_eq!(pruned.ccd_calls, brute.ccd_calls, "{sweep:?}");
                assert_eq!(pruned.ccd_hits, brute.ccd_hits, "{sweep:?}");
            }
            let p95 = |us: &mut Vec<f64>| {
                us.sort_by(f64::total_cmp);
                us[us.len() * 95 / 100]
            };
            let [fast, slow] = &mut us;
            println!(
                "{sweep:?}: {pairs} ordered pairs, CCD calls {:?}, hits {:?}, {} sorts",
                pruned.ccd_calls, pruned.ccd_hits, pruned.prune.sorts
            );
            println!(
                "{sweep:?}: AABB pair checks {} -> {}, step p95 {:.0} -> {:.0} us, \
                 allocations {allocs}, put-backs {:?}",
                brute.prune.checks,
                pruned.prune.checks,
                p95(slow),
                p95(fast),
                pruned.put_backs,
            );
            assert_eq!(allocs, 0, "{sweep:?}");
            assert!(pruned.prune.checks < brute.prune.checks, "{sweep:?}");
        }
    }

    #[test]
    fn steps_and_display_never_allocate_once_warm() {
        let mut c = Cloth::pattern();
        c.reseed(&standing());
        let mut run = |from: u32| {
            for i in from..from + 240 {
                let a = swept(Sweep::ArmSwing, i as f32 * H);
                assert!(c.step(&a));
                c.prepare_display(&a, true);
            }
        };
        run(0);
        assert_eq!(crate::heap::allocs(|| run(240)), 0);
        for _ in 0..1200 {
            assert!(c.step(&standing()));
        }
        assert!(c.stats.asleep);
        c.set_camera_distance(Some(HOLD_FAR_M + 1.));
        let still = crate::heap::allocs(|| {
            assert!(c.step(&standing()));
            c.prepare_display(&standing(), true);
        });
        assert_eq!(still, 0);
    }

    #[test]
    fn standing_still_sleeps_without_drift_and_wakes_on_motion() {
        let mut c = Cloth::pattern();
        for step in 0..120 {
            assert!(c.step(&swept(Sweep::Dance, step as f32 * H)));
        }
        assert!(!c.stats.asleep);
        let still = |step: u32, amount: f32| {
            let mut a = standing();
            for (i, n) in a.iter_mut().enumerate() {
                n.pose.translation.x += amount * (step as f32 * 0.7 + i as f32).sin();
            }
            a
        };
        // Sensor-level jitter below the threshold must not hold it awake.
        c.reseed(&still(0, 0.));
        let mut asleep = None;
        for step in 0..1200 {
            assert!(c.step(&still(step, 0.0002)));
            if c.stats.asleep {
                asleep = Some(step);
                break;
            }
        }
        println!("asleep after {asleep:?} steps");
        assert!(asleep.unwrap() > SETTLE_STEPS);
        assert!(c.nodes.iter().all(|n| n.p == n.prev));
        let (rest, steps) = (history_bits(&c), c.stats.steps);
        for step in 0..1200 {
            assert!(c.step(&still(step, 0.0002)));
        }
        assert_eq!(rest, history_bits(&c));
        assert_eq!(c.stats.steps, steps + 1200);
        c.prepare_display(&still(0, 0.), true);
        assert!(c.gap_mm.unwrap() >= 0. && crossings(&c).0 == 0);
        // A slow creep adds up against the window's first pose.
        let mut creep = standing();
        let mut woke = false;
        for _ in 0..200 {
            for n in &mut creep {
                n.pose.translation.z += 1e-5;
            }
            assert!(c.step(&creep));
            woke |= !c.stats.asleep;
        }
        assert!(woke);
        assert!(c.step(&swept(Sweep::KneeLift, 0.3)));
        assert!(!c.stats.asleep && rest != history_bits(&c));
    }

    #[test]
    fn steady_wind_lets_cloth_sleep_and_a_gust_wakes_it() {
        const STEPS: u32 = 1200;
        let a = standing();
        let mut c = Cloth::pattern();
        c.reseed(&a);
        c.wind = Vec3::X;
        for _ in 0..STEPS {
            assert!(c.step(&a));
        }
        assert!(c.stats.asleep);
        let rest = history_bits(&c);
        // A slow gust adds up against the wind that opened the window.
        let mut woke = false;
        for step in 1..=STEPS {
            c.wind.x = 1. + 3. * step as f32 / STEPS as f32;
            assert!(c.step(&a));
            woke |= !c.stats.asleep;
        }
        assert!(woke && rest != history_bits(&c));
        for _ in 0..STEPS {
            assert!(c.step(&a));
        }
        assert!(c.stats.asleep);
    }

    #[test]
    fn a_far_camera_holds_the_fitted_drape_and_a_near_one_resumes() {
        let mut c = Cloth::pattern();
        c.reseed(&standing());
        c.set_camera_distance(Some(HOLD_FAR_M - 0.1));
        assert!(c.step(&standing()) && c.stats.steps == 1);
        c.set_camera_distance(Some(HOLD_FAR_M + 0.1));
        for i in 0..60 {
            let a = swept(Sweep::KneeLift, i as f32 / 60.);
            assert!(c.step(&a));
            c.prepare_display(&a, true);
            assert!(c.gap_mm.unwrap() >= 0., "frame {i}: {:?}", c.gap_mm);
            assert_eq!(crossings(&c).0, 0, "frame {i}");
        }
        assert_eq!(c.stats.steps, 1);
        // The held drape is the same one a fresh reset would show.
        let a = standing();
        c.prepare_display(&a, false);
        let mut fresh = Cloth::pattern();
        fresh.reseed(&a);
        assert_eq!(history_bits(&c), history_bits(&fresh));
        assert!(c.display.iter().zip(&fresh.nodes).all(|(p, n)| *p == n.p));
        // Between the two thresholds the state does not flicker.
        c.set_camera_distance(Some(HOLD_NEAR_M + 0.5));
        assert!(c.step(&a) && c.stats.steps == 1);
        c.set_camera_distance(Some(HOLD_NEAR_M - 0.1));
        assert!(c.step(&a) && c.stats.steps == 2);
        assert!(c.nodes.iter().all(|n| n.p.distance(n.prev) < 0.002));
        c.set_camera_distance(Some(HOLD_FAR_M + 0.1));
        c.set_camera_distance(None);
        assert!(c.step(&a) && c.stats.steps == 3);
    }

    #[test]
    fn sleeping_and_far_cloth_skip_gpu_uploads_normals_and_redundant_reseeds() {
        let mut c = Cloth::pattern();
        let a = standing();
        c.reseed(&a);
        let mut meshes = Assets::<Mesh>::default();
        let mut mesh = Mesh::new(PrimitiveTopology::TriangleList, default());
        mesh.insert_indices(Indices::U32(
            c.faces.iter().flatten().map(|&i| i as u32).collect(),
        ));
        mesh.insert_attribute(Mesh::ATTRIBUTE_POSITION, vec![[0.; 3]; c.nodes.len()]);
        mesh.insert_attribute(Mesh::ATTRIBUTE_NORMAL, vec![[0., 1., 0.]; c.nodes.len()]);
        let handle = meshes.add(mesh);
        c.panels.push((handle, 0..c.nodes.len()));
        let mut visibility = Visibility::Hidden;

        // Settle into sleep.
        for _ in 0..1200 {
            assert!(c.step(&a));
        }
        assert!(c.stats.asleep);
        // First prepare + present after sleep uploads once.
        c.prepare_display(&a, false);
        assert!(c.present(
            &mut meshes,
            Some(&GlobalTransform::IDENTITY),
            &mut visibility
        ));
        assert_eq!(visibility, Visibility::Inherited);
        let uploads_after_sleep = c.mesh_uploads.load(Ordering::Relaxed);
        let normals_after_sleep = c.normal_rebuilds.load(Ordering::Relaxed);
        assert_eq!((uploads_after_sleep, normals_after_sleep), (1, 1));

        // Subsequent asleep frames (including sub-threshold jitter) skip uploads and normal rebuilds.
        let mut jitter = a;
        jitter[0].pose.translation.x += STILL_SHIFT_M * 0.25;
        let allocs = crate::heap::allocs(|| {
            for _ in 0..60 {
                assert!(c.step(&jitter));
                c.prepare_display(&jitter, false);
                assert!(c.present(
                    &mut meshes,
                    Some(&GlobalTransform::IDENTITY),
                    &mut visibility
                ));
            }
        });
        assert_eq!(allocs, 0);
        assert_eq!(
            c.mesh_uploads.load(Ordering::Relaxed),
            uploads_after_sleep,
            "asleep cloth must skip GPU vertex-buffer writes"
        );
        assert_eq!(
            c.normal_rebuilds.load(Ordering::Relaxed),
            normals_after_sleep,
            "asleep cloth must skip normal recomputation"
        );

        // Motion wakes the cloth and resumes vertex-buffer writes & normal rebuilds immediately.
        let kicked = swept(Sweep::KneeLift, 0.35);
        assert!(c.step(&kicked));
        assert!(!c.stats.asleep);
        c.prepare_display(&kicked, false);
        assert!(c.present(
            &mut meshes,
            Some(&GlobalTransform::IDENTITY),
            &mut visibility
        ));
        assert_eq!(
            c.mesh_uploads.load(Ordering::Relaxed),
            uploads_after_sleep + 1
        );
        assert_eq!(
            c.normal_rebuilds.load(Ordering::Relaxed),
            normals_after_sleep + 1
        );

        // Far hold (> 11 m): one reseed + upload on entry, then 0 reseeds, 0 uploads, 0 normals while still.
        c.set_camera_distance(Some(HOLD_FAR_M + 1.));
        let reseeds_before_far = c.reseeds;
        let uploads_before_far = c.mesh_uploads.load(Ordering::Relaxed);
        let normals_before_far = c.normal_rebuilds.load(Ordering::Relaxed);
        assert!(c.step(&a));
        c.prepare_display(&a, false);
        assert!(c.present(
            &mut meshes,
            Some(&GlobalTransform::IDENTITY),
            &mut visibility
        ));
        assert_eq!(c.reseeds, reseeds_before_far + 1);
        assert_eq!(
            c.mesh_uploads.load(Ordering::Relaxed),
            uploads_before_far + 1
        );
        assert_eq!(
            c.normal_rebuilds.load(Ordering::Relaxed),
            normals_before_far + 1
        );

        let far_allocs = crate::heap::allocs(|| {
            for _ in 0..60 {
                assert!(c.step(&jitter));
                c.prepare_display(&jitter, false);
                assert!(c.present(
                    &mut meshes,
                    Some(&GlobalTransform::IDENTITY),
                    &mut visibility
                ));
            }
        });
        assert_eq!(far_allocs, 0);
        assert_eq!(
            c.reseeds,
            reseeds_before_far + 1,
            "far-held still cloth must skip redundant 19-pass reseeds"
        );
        assert_eq!(
            c.mesh_uploads.load(Ordering::Relaxed),
            uploads_before_far + 1,
            "far-held still cloth must skip GPU vertex-buffer writes"
        );
        assert_eq!(
            c.normal_rebuilds.load(Ordering::Relaxed),
            normals_before_far + 1,
            "far-held still cloth must skip normal recomputation"
        );
    }

    #[test]
    #[ignore = "benchmark, run in release"]
    fn cloth_cost() {
        const FRAMES: u32 = 3000;
        let run = |pose: &dyn Fn(u32) -> [Anchor; 21]| {
            let mut c = Cloth::pattern();
            c.unaudited = true;
            c.reseed(&standing());
            for i in 0..600 {
                assert!(c.step(&pose(i)));
            }
            let mut meshes = Assets::<Mesh>::default();
            for layer in LAYERS {
                let start = c.nodes.iter().position(|n| n.layer == layer).unwrap();
                let end = start + c.nodes.iter().filter(|n| n.layer == layer).count();
                let mut mesh = Mesh::new(PrimitiveTopology::TriangleList, default());
                mesh.insert_attribute(Mesh::ATTRIBUTE_POSITION, vec![[0.; 3]; end - start]);
                mesh.insert_attribute(Mesh::ATTRIBUTE_NORMAL, vec![[0., 1., 0.]; end - start]);
                c.panels.push((meshes.add(mesh), start..end));
            }
            let mut visibility = Visibility::Hidden;
            let (mut step, mut show, mut upload) = ([0.; 2], [0.; 2], [0.; 2]);
            for i in 0..FRAMES {
                let a = pose(i + 600);
                let mut timed = |cost: &mut [f64; 2], work: &mut dyn FnMut(&mut Cloth)| {
                    let began = std::time::Instant::now();
                    let heap = crate::heap::allocs(|| work(&mut c));
                    cost[0] += began.elapsed().as_secs_f64() * 1e6 / f64::from(FRAMES);
                    cost[1] += heap as f64 / f64::from(FRAMES);
                };
                timed(&mut step, &mut |c| assert!(c.step(&a)));
                timed(&mut show, &mut |c| c.prepare_display(&a, false));
                // A root that moves every frame, so no upload is skipped.
                let root = GlobalTransform::from_xyz(0., 0., i as f32 * 1e-3);
                timed(&mut upload, &mut |c| {
                    assert!(c.present(&mut meshes, Some(&root), &mut visibility));
                });
            }
            (step, show, upload, c.stats.asleep)
        };
        println!("us and allocations, per step, per display fit, then per mesh upload");
        println!("rest {:.2?}", run(&|_| standing()));
        println!("motion {:.2?}", run(&|i| running(i as f32 * H, 0.6)));
        // Swinging arms, the case that draws the weave out most.
        println!(
            "arm run {:.2?}",
            run(&|i| swept(Sweep::ArmRun, i as f32 * H))
        );
    }

    /// A 64-bit FNV-1a hash of everything a step decides.
    fn mix(hash: &mut u64, c: &Cloth) {
        let mut eat = |bytes: &[u8]| {
            for &b in bytes {
                *hash = (*hash ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3);
            }
        };
        for row in history_bits(c) {
            row.iter().for_each(|v| eat(&v.to_le_bytes()));
        }
        for p in &c.display {
            p.to_array()
                .iter()
                .for_each(|v| eat(&v.to_bits().to_le_bytes()));
        }
        eat(serde_json::to_string(&c.stats).unwrap().as_bytes());
        for n in c.put_backs.iter().chain(&c.ccd_calls).chain(&c.ccd_hits) {
            eat(&(*n as u64).to_le_bytes());
        }
        eat(&(c.ccd_left as u64).to_le_bytes());
        eat(&c.pin_lag_m.to_bits().to_le_bytes());
    }
    const FNV_BASIS: u64 = 0xcbf2_9ce4_8422_2325;

    // `exhaustive` scans every layer pair afresh, tests every capsule and runs
    // every sweep, as the fit did before it kept any of that work.
    #[test]
    fn skipped_fit_work_changes_no_bit() {
        const FRAMES: u32 = 180;
        for sweep in [Sweep::KneeLift, Sweep::Jump, Sweep::ArmRun, Sweep::ArmDodge] {
            let cloth = |exhaustive| {
                let mut c = Cloth::pattern();
                c.unaudited = true;
                c.exhaustive = exhaustive;
                c.reseed(&swept(sweep, 0.));
                c.probe = Probe::default();
                c.layer_scans = 0;
                c
            };
            let mut pair = [cloth(false), cloth(true)];
            for i in 0..FRAMES {
                let pose = swept(sweep, i as f32 * H);
                let hashes = pair.each_mut().map(|c| {
                    let mut hash = FNV_BASIS;
                    assert!(c.step(&pose));
                    mix(&mut hash, c);
                    c.prepare_display(&pose, i % 8 == 0);
                    mix(&mut hash, c);
                    hash
                });
                assert_eq!(hashes[0], hashes[1], "{sweep:?} step {i}");
                let [kept, all] = pair.each_ref().map(history_bits);
                assert_eq!(kept, all, "{sweep:?} step {i}");
            }
            let [kept, all] = &pair;
            println!(
                "{sweep:?}: {} layer scans, {} lists, mend sweeps {} -> {}",
                kept.layer_scans,
                kept.probe.listings,
                all.probe.mend_sweeps,
                kept.probe.mend_sweeps
            );
            assert_eq!(kept.layer_scans, all.layer_scans, "{sweep:?}");
            assert!(kept.probe.listings < kept.layer_scans, "{sweep:?}");
            assert!(kept.probe.mend_sweeps <= all.probe.mend_sweeps, "{sweep:?}");
        }
    }

    #[test]
    fn four_capsule_boxes_at_once_match_one_at_a_time() {
        let mut seed = 0x9e37_79b9_7f4a_7c15_u64;
        let mut unit = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed >> 40) as f32 / (1_u64 << 24) as f32 * 2. - 1.
        };
        let body = threadfit::envelope(&standing(), &default());
        let reach = Reach::new(&body, &body);
        let (mut near, mut missed) = (0, 0);
        for round in 0..20_000 {
            let mut p = Vec3::new(unit() * 0.4, unit() * 1.2, unit() * 0.4);
            if round % 50 == 0 {
                p[round / 50 % 3] = f32::NAN;
            }
            let found: Vec<_> = reach.near(p).collect();
            let expected: Vec<_> = (0..body.active)
                .filter(|&i| !reach.misses(i, (p.into(), p.into())))
                .collect();
            assert_eq!(found, expected, "{p:?}");
            near += found.len();
            missed += body.active - found.len();
        }
        assert!(near > 1000 && missed > 1000, "{near} near, {missed} missed");
    }

    // Every step of a sweep costs the same work on every run, so the least of
    // `RUNS` timings of it is free of most host noise.
    #[test]
    #[ignore = "benchmark, run at opt-level 3"]
    fn swept_step_cost() {
        const STEPS: u32 = 240;
        const RUNS: usize = 9;
        const PHASES: usize = Phase::Mend as usize + 1;
        let at = |us: &[f64], share: f64| {
            let mut us = us.to_vec();
            us.sort_by(f64::total_cmp);
            us[((us.len() - 1) as f64 * share).round() as usize]
        };
        for sweep in [Sweep::ArmRun, Sweep::ArmDodge] {
            let poses: Vec<_> = (0..STEPS).map(|i| swept(sweep, i as f32 * H)).collect();
            let fresh = || {
                let mut c = Cloth::pattern();
                c.unaudited = true;
                c.reseed(&poses[0]);
                c.probe = Probe::default();
                c.ccd.work = default();
                c.layer_scans = 0;
                c
            };
            let mut c = fresh();
            c.probe.count_pairs = true;
            let mut hash = FNV_BASIS;
            for pose in &poses {
                assert!(c.step(pose));
                mix(&mut hash, &c);
                c.prepare_display(pose, true);
                mix(&mut hash, &c);
            }
            println!("{sweep:?}: step and display hash {hash:016x}");
            let mut c = fresh();
            c.probe.count_pairs = true;
            for pose in &poses {
                assert!(c.step(pose));
            }
            println!(
                "{sweep:?}: {} scans, CCD calls {:?}, hits {:?}, {:?}, {:?}",
                c.layer_scans, c.ccd_calls, c.ccd_hits, c.ccd.work, c.probe
            );
            let mut steps = vec![Vec::new(); RUNS];
            let mut least = vec![[f64::INFINITY; PHASES + 2]; poses.len()];
            for run in &mut steps {
                let mut c = fresh();
                for (pose, least) in poses.iter().zip(&mut least) {
                    let before = c.probe.phase_s;
                    let began = std::time::Instant::now();
                    assert!(c.step(pose));
                    let took = began.elapsed().as_secs_f64() * 1e6;
                    run.push(took);
                    least[0] = least[0].min(took);
                    for k in 0..PHASES {
                        let us = (c.probe.phase_s[k] - before[k]) * 1e6;
                        least[k + 1] = least[k + 1].min(us);
                    }
                    let began = std::time::Instant::now();
                    c.prepare_display(pose, false);
                    let took = began.elapsed().as_secs_f64() * 1e6;
                    least[PHASES + 1] = least[PHASES + 1].min(took);
                }
            }
            for (name, share) in [("p50", 0.5), ("p95", 0.95), ("max", 1.)] {
                let mut of_runs: Vec<_> = steps.iter().map(|us| at(us, share)).collect();
                of_runs.sort_by(f64::total_cmp);
                println!(
                    "{sweep:?}: step {name} {:.0} us, median of {RUNS} runs ({:.0} to {:.0})",
                    of_runs[RUNS / 2],
                    of_runs[0],
                    of_runs[RUNS - 1]
                );
            }
            let row = |name: &str, k: usize| {
                let us: Vec<f64> = least.iter().map(|l| l[k]).collect();
                let mean = us.iter().sum::<f64>() / us.len() as f64;
                println!(
                    "{sweep:?}: {name:<12} least of {RUNS}: mean {mean:.0}, p50 {:.0}, p95 {:.0}, max {:.0} us",
                    at(&us, 0.5),
                    at(&us, 0.95),
                    at(&us, 1.)
                );
            };
            row("Step", 0);
            for (k, phase) in [
                Phase::Substeps,
                Phase::Sweep,
                Phase::NodeFit,
                Phase::ProjectFaces,
                Phase::Retry,
                Phase::OrderLayers,
                Phase::LimitStrain,
                Phase::Mend,
            ]
            .into_iter()
            .enumerate()
            {
                row(&format!("{phase:?}"), k + 1);
            }
            row("Display", PHASES + 1);
        }
    }

    // A flat, upright sheet of `side` by `side` vertices, 0.1 m apart, hung by
    // its top row.
    fn sheet(side: usize) -> (Vec<Vec3>, Vec<usize>, Vec<bool>) {
        let positions = (0..side * side)
            .map(|i| Vec3::new((i % side) as f32 * 0.1, 1. - (i / side) as f32 * 0.1, 0.3))
            .collect();
        let indices = (0..side - 1)
            .flat_map(|y| (0..side - 1).map(move |x| y * side + x))
            .flat_map(|a| [a, a + side, a + 1, a + 1, a + side, a + side + 1])
            .collect();
        (
            positions,
            indices,
            (0..side * side).map(|i| i < side).collect(),
        )
    }

    #[test]
    fn authored_topology_welds_seams_and_builds_edges_bends_and_tethers() {
        let (mut positions, mut indices, mut pins) = sheet(3);
        let t = Topology::new(&positions, None, &indices, &pins, |p| p).unwrap();
        assert_eq!((t.nodes(), t.faces.len()), (9, 8));
        // 12 grid edges and 4 diagonals, with one bend across each interior edge.
        assert_eq!((t.edges.len(), t.bends.len()), (16, 8));
        assert!(t.bends.iter().all(|b| !t.edges.contains(b)));
        assert_eq!(t.pinned.iter().filter(|&&p| p).count(), 3);
        assert_eq!(t.tethers.len(), 6);
        for &(node, pin, length) in &t.tethers {
            assert!(t.pinned[pin] && !t.pinned[node]);
            assert!((length - 0.1 * (node / 3) as f32).abs() < 1e-6);
        }
        assert!(t.outward.iter().all(|n| n.is_normalized()));
        // A seam vertex shares its node and a loose piece rides the anchor.
        positions.push(positions[4]);
        pins.push(false);
        positions.extend([Vec3::X * 5., Vec3::X * 5.1, Vec3::new(5., 0.1, 0.)]);
        pins.extend([false; 3]);
        indices.extend([10, 11, 12]);
        indices[0] = 0;
        let t = Topology::new(&positions, None, &indices, &pins, |p| p).unwrap();
        assert_eq!((t.nodes(), t.faces.len()), (12, 9));
        assert_eq!(t.node_of[9], t.node_of[4]);
        assert!(t.pinned[9..].iter().all(|&p| p));
    }

    #[test]
    fn authored_topology_rejects_what_cannot_be_simulated() {
        let (positions, indices, pins) = sheet(3);
        let build = |p: &[Vec3], i: &[usize], pins: &[bool]| {
            Topology::new(p, None, i, pins, |p| p).is_some()
        };
        assert!(build(&positions, &indices, &pins));
        assert!(!build(&[], &indices, &[]));
        assert!(!build(&positions, &[], &pins));
        assert!(!build(&positions, &indices[1..], &pins));
        assert!(!build(&positions, &[0, 1, 9], &pins));
        assert!(!build(&positions, &[0, 1, 2], &pins));
        assert!(!build(&positions, &indices, &pins[1..]));
        assert!(!build(&positions, &indices, &[true; 9]));
        assert!(!build(&positions, &indices, &[false; 9]));
        for bad in [f32::NAN, f32::INFINITY] {
            let mut positions = positions.clone();
            positions[8].x = bad;
            assert!(!build(&positions, &indices, &pins));
        }
        // One collapsed triangle among good ones refuses the whole garment,
        // whether its corners repeat, line up or weld together.
        for collapsed in [[0, 0, 1], [0, 1, 2], [0, 4, 8]] {
            let mixed = [indices.clone(), collapsed.to_vec()].concat();
            assert!(!build(&positions, &mixed, &pins), "{collapsed:?}");
        }
        let welded = [positions.clone(), vec![positions[0]]].concat();
        let mixed = [indices.clone(), vec![0, 9, 1]].concat();
        assert!(!build(
            &welded,
            &mixed,
            &[pins.clone(), vec![false]].concat()
        ));
        // Repeats of a triangle count against the raw cap.
        let repeated = |count: usize| [0, 3, 1].repeat(count);
        assert!(build(
            &positions,
            &repeated(MAX_AUTHORED_INDICES / 3),
            &pins
        ));
        assert!(!build(
            &positions,
            &repeated(MAX_AUTHORED_INDICES / 3 + 1),
            &pins
        ));
        // Finite coordinates whose lengths or areas overflow.
        for scale in [1e20, 1e38] {
            let positions: Vec<_> = positions.iter().map(|&p| p * scale).collect();
            assert!(positions.iter().all(|p| p.is_finite()));
            assert!(!build(&positions, &indices, &pins), "{scale}");
        }
        let normals = Some(&positions[1..]);
        assert!(Topology::new(&positions, normals, &indices, &pins, |p| p).is_none());
        assert!(Topology::new(&positions, None, &indices, &pins, |p| p * f32::NAN).is_none());
        let (positions, indices, pins) = sheet(64);
        assert!(positions.len() > MAX_AUTHORED_NODES);
        assert!(!build(&positions, &indices, &pins));
    }

    #[test]
    fn authored_pins_hold_their_bone_and_free_skirt_nodes_never_drape_backward() {
        // A narrow tube around the hips. Pinned rows at 0.17 and 0.07 m stand
        // above the drape origin, the lower one inside the pelvis capsule. A
        // free row stands between them.
        const SIDES: usize = 8;
        let positions: Vec<Vec3> = (0..6 * SIDES)
            .map(|i| {
                let turn = (i % SIDES) as f32 / SIDES as f32 * std::f32::consts::TAU;
                let y = 0.17 - (i / SIDES) as f32 * 0.05;
                Vec3::new(turn.sin() * 0.1, y, turn.cos() * 0.1)
            })
            .collect();
        let indices: Vec<usize> = (0..5 * SIDES)
            .flat_map(|a| {
                let next = a - a % SIDES + (a + 1) % SIDES;
                [a, a + SIDES, next, next, a + SIDES, next + SIDES]
            })
            .collect();
        let pins: Vec<bool> = (0..6 * SIDES).map(|i| matches!(i / SIDES, 0 | 2)).collect();
        let t = Topology::new(&positions, None, &indices, &pins, |p| p).unwrap();
        for degrees in [45_f32, 90.] {
            let mut a = standing();
            let lift = Quat::from_rotation_x(-degrees.to_radians());
            let hip = a[9 + THIGH].pose.translation;
            for joint in [9 + SHIN, 9 + FOOT] {
                a[joint].pose.translation = hip + lift * (a[joint].pose.translation - hip);
            }
            let mut c = Cloth::tailored([(Layer::Skirt, 0, &t)]);
            c.shifts = [Vec3::new(0., 0., -0.05); 9];
            c.shifts[0] = Vec3::Z * 0.05;
            c.shifts[1] = Vec3::Z * 0.05;
            let held = |c: &Cloth, points: &[Vec3]| {
                let anchor = Cloth::seat(0, &a);
                for (n, &p) in c.nodes.iter().zip(points).filter(|(n, _)| !n.free) {
                    let bone = anchor.translation + anchor.rotation * n.local * anchor.scale.y;
                    assert!(p.distance(bone) < 1e-6, "{degrees}: {p} left {bone}");
                }
            };
            let shown = |c: &Cloth| c.nodes.iter().map(|n| n.p).collect::<Vec<_>>();
            c.reseed(&standing());
            c.reseed(&a);
            held(&c, &shown(&c));
            held(&c, &c.display);
            for _ in 0..30 {
                assert!(c.step(&a));
                held(&c, &shown(&c));
                c.prepare_display(&a, true);
                held(&c, &c.display);
            }
            // The leg reaches the pins, so a projection would have moved them.
            let body = threadfit::envelope(&a, &c.shifts);
            let reach = Reach::new(&body, &body);
            assert!(
                c.nodes
                    .iter()
                    .any(|n| !n.free && Cloth::fit(&body, &reach, n.target) != n.target)
            );
            let anchor = Cloth::seat(0, &a);
            let mut above = 0;
            for n in c.nodes.iter().filter(|n| n.free && n.local.y > 0.05) {
                let guide = Cloth::guide(n, anchor, &a, &c.shifts);
                let local = anchor.rotation.inverse() * (guide - anchor.translation);
                let z = local.z / anchor.scale.y;
                assert!(z >= n.local.z - 1e-6, "{degrees}: {z} behind {}", n.local.z);
                above += 1;
            }
            assert_eq!(above, SIDES);
        }
    }

    #[test]
    fn a_crossing_no_push_can_undo_is_put_back() {
        // An inner corner comes out through a jacket face that is all pins.
        // The inner layer never yields to a push, and pins cannot.
        let [a, b, c] = INNER;
        let [d, e, f] = INNER.map(|p| p * 3. + Vec3::Z * 0.01);
        let from = [a, b, c, d, e, f];
        let mut to = from;
        to[2].z = 0.02;
        let mut cloth = two_faces(from, to);
        for n in &mut cloth.nodes[3..] {
            n.free = false;
        }
        cloth.sweep_pass(1.);
        assert!(cloth.crossing && cloth.nodes[2].p == to[2], "not pushable");
        cloth.sweep_layers(1.);
        assert_eq!((cloth.nodes[2].p, cloth.nodes[2].prev), (from[2], from[2]));
        for (n, p) in cloth.nodes.iter().zip(to).skip(3) {
            assert_eq!(n.p, p, "a pin moved");
        }
        cloth.audit_sweep(1.);
        assert_eq!(cloth.ccd_left, 0);
    }

    #[test]
    fn a_pinned_outer_vertex_crossing_a_face_is_seen_and_put_back() {
        // Node 3 is a pin and passes through the inside of a stationary skirt
        // face, so no edge pair crosses and no push can act.
        let (from, to) = (flap(Vec3::Z * 0.02), flap(Vec3::Z * -0.02));
        let mut c = two_faces(from, to);
        c.nodes[3].free = false;
        c.audit_sweep(1.);
        assert!(c.ccd_left > 0, "the audit missed the pin");
        assert_eq!(c.nodes[3].p, to[3], "the audit moved a node");
        c.ccd_left = 0;
        c.sweep_layers(1.);
        assert_eq!((c.nodes[3].p, c.nodes[3].prev), (from[3], from[3]));
        assert_eq!(c.put_backs, [0, 1]);
        c.audit_sweep(1.);
        assert_eq!(c.ccd_left, 0);
    }

    #[test]
    fn put_back_moves_pins_only_once_free_nodes_are_not_enough() {
        let (from, to) = (flap(Vec3::Z * 0.02), flap(Vec3::Z * -0.02));
        let mut to = to;
        to[0].z = 0.001;
        let mut c = two_faces(from, to);
        c.nodes[3].free = false;
        let lift =
            |c: &mut Cloth| c.lift([3, 0, 1, 2], [1., -0.5, -0.25, -0.25], Vec3::Z, 0.01, 1.);
        c.sweep_dry = true;
        for response in [Response::Push, Response::PutBackFree, Response::PutBackAll] {
            c.response = response;
            lift(&mut c);
            assert_eq!((c.nodes[0].p, c.nodes[3].p), (to[0], to[3]), "dry moved");
        }
        c.sweep_dry = false;
        c.response = Response::PutBackFree;
        lift(&mut c);
        assert_eq!((c.nodes[0].p, c.nodes[3].p), (from[0], to[3]));
        assert_eq!(c.put_backs, [1, 0]);
        c.response = Response::PutBackAll;
        lift(&mut c);
        assert_eq!((c.nodes[3].p, c.nodes[3].prev), (from[3], from[3]));
        assert_eq!(c.put_backs, [1, 1]);
    }

    // Node 3 is a pin that starts in front of the face and is aimed behind it.
    fn pin_through_a_face(behind_m: f32) -> (Cloth, [Vec3; 6], [Vec3; 6]) {
        let (from, to) = (flap(Vec3::Z * 0.02), flap(Vec3::Z * -behind_m));
        let mut c = two_faces(from, to);
        c.nodes[3].free = false;
        (c, from, to)
    }

    #[test]
    fn a_pin_past_the_lag_bound_advances_by_the_excess_and_takes_its_pair() {
        let (mut c, from, to) = pin_through_a_face(0.08);
        c.sweep_layers(1.);
        let pin = c.nodes[3].p;
        assert!((pin.distance(to[3]) - MAX_PIN_LAG_M).abs() < 1e-6);
        let travel = (pin - from[3]).clamp_length_max(MAX_TRAVEL_M);
        // The face the pin crossed is its pair.
        for (n, p) in c.nodes.iter().zip(from).take(3) {
            assert!(n.p.distance(p + travel) < 1e-6, "left behind: {}", n.p);
        }
    }

    #[test]
    fn a_pin_is_held_for_a_bounded_run_then_returns_to_its_anchor() {
        let (mut c, from, to) = pin_through_a_face(0.02);
        for substep in 0..=MAX_PIN_HOLD_SUBSTEPS {
            for (i, n) in c.nodes.iter_mut().enumerate() {
                (n.p, n.prev) = (to[i], from[i]);
            }
            c.sweep_layers(1.);
            let held = substep < MAX_PIN_HOLD_SUBSTEPS;
            let expected = if held { from[3] } else { to[3] };
            assert_eq!(c.nodes[3].p, expected, "substep {substep}");
        }
        assert_eq!(c.longest_hold, MAX_PIN_HOLD_SUBSTEPS);
    }

    // Steps two faces made only of pins. Pin 3 alone moves, to each height in
    // `aims` over the skirt face it starts above. Returns, for every substep,
    // where the solver left it and where its anchor was, as heights.
    fn step_a_pin(aims: &[f32]) -> Vec<(f32, f32)> {
        const AWAY: Vec3 = Vec3::new(2., 0., 0.);
        let rest = flap(Vec3::ZERO);
        let mut a = standing();
        let pose = |a: &mut [Anchor; 21], z: f32| {
            a[0].pose = Transform::from_translation(AWAY);
            a[9 + ARM].pose = Transform::from_translation(AWAY + Vec3::Z * z);
        };
        let mut c = two_faces(rest, rest);
        c.links.clear();
        c.shears.clear();
        c.bends.clear();
        c.tethers.clear();
        c.no_self = true;
        c.slots = 5;
        for (i, n) in c.nodes.iter_mut().enumerate() {
            (n.free, n.authored) = (false, true);
            (n.slot, n.local) = if i == 3 {
                (4, Vec3::ZERO)
            } else {
                (1, rest[i])
            };
        }
        let mut last = 0.02;
        pose(&mut a, last);
        c.reseed(&a);
        c.traced = Some((3, Vec::new()));
        let mut anchors = Vec::new();
        for &aim in aims {
            pose(&mut a, aim);
            assert!(c.step(&a));
            let count = c.cadence.substeps();
            assert!(count >= 2);
            anchors.extend((1..=count).map(|k| last.lerp(aim, k as f32 / count as f32)));
            last = aim;
        }
        let trace = c.traced.take().unwrap().1;
        assert_eq!(trace.len(), anchors.len());
        trace.iter().map(|p| p.z).zip(anchors).collect()
    }

    #[test]
    fn a_held_pin_is_bounded_and_released_against_its_anchor_mid_step() {
        // The anchor leaves a held pin farther behind in the middle of a step.
        let seen = step_a_pin(&[-0.028, -0.07]);
        for (k, &(pin, anchor)) in seen.iter().enumerate() {
            assert!(
                (pin - anchor).abs() <= MAX_PIN_LAG_M + 1e-6,
                "substep {k}: {pin} for {anchor}"
            );
        }
        assert!(seen[0].0 > 0., "never held");
        // Held for the whole run, then released by the first substep of a step
        // that moves the anchor again.
        let seen = step_a_pin(&[-0.028, -0.028, -0.028, -0.028, -0.029]);
        let held = MAX_PIN_HOLD_SUBSTEPS as usize;
        for &(pin, _) in &seen[..held] {
            assert!((pin - 0.02).abs() < 1e-6, "not held: {pin}");
        }
        let (pin, anchor) = seen[held];
        assert!(
            (pin - anchor).abs() < 1e-6,
            "released to {pin}, not {anchor}"
        );
    }

    #[test]
    fn double_sided_authored_hull_normals_do_not_normalize_rounding() {
        // A tilted, gently curved sheet, drawn again with rotated winding.
        const SIDE: usize = 5;
        let grid: Vec<Vec3> = (0..SIDE * SIDE)
            .map(|i| {
                let (x, y) = ((i % SIDE) as f32 * 0.0137, (i / SIDE) as f32 * 0.0171);
                Vec3::new(x + 0.31 * y, -y, 0.43 * x + 0.27 * y + 2. * x * y)
            })
            .collect();
        let count = grid.len();
        let positions = [grid.as_slice(), &grid].concat();
        let normals = [vec![Vec3::Z; count], vec![Vec3::NEG_Z; count]].concat();
        let pins: Vec<bool> = (0..2 * count).map(|i| i % count < SIDE).collect();
        let mut indices = Vec::new();
        for i in (0..count - SIDE).filter(|i| i % SIDE < SIDE - 1) {
            for [a, b, c] in [[i, i + SIDE, i + 1], [i + 1, i + SIDE, i + SIDE + 1]] {
                indices.extend([a, b, c, c + count, b + count, a + count]);
            }
        }
        let t = Topology::new(&positions, Some(&normals), &indices, &pins, |p| p).unwrap();
        let (flat, hull) = uploaded_normals(t);
        let mut residues = 0;
        for v in 0..count {
            let (front, back) = (flat[v], flat[v + count]);
            assert!(front.dot(back) < -0.999, "{v}: {front} {back}");
            residues += usize::from(front + back != Vec3::ZERO);
            assert_eq!((hull[v], hull[v + count]), (front, back), "{v}");
        }
        assert!(residues > 0, "the sheet must leave something to reject");
    }

    // The shading and hull normals written for one garment at its rest shape.
    fn uploaded_normals(t: Topology) -> (Vec<Vec3>, Vec<Vec3>) {
        let mut c = Cloth::tailored([(Layer::Jacket, 1, &t)]);
        c.old = Some(threadfit::envelope(&standing(), &c.shifts));
        c.display = c.nodes.iter().map(|n| n.local).collect();
        let count = t.node_of.len();
        let mut meshes = Assets::<Mesh>::default();
        let mut mesh = Mesh::new(
            PrimitiveTopology::TriangleList,
            RenderAssetUsages::default(),
        );
        mesh.insert_attribute(Mesh::ATTRIBUTE_POSITION, vec![[0_f32; 3]; count]);
        mesh.insert_attribute(Mesh::ATTRIBUTE_NORMAL, vec![[0_f32; 3]; count]);
        mesh.insert_attribute(silk::ATTRIBUTE_HULL_NORMAL, vec![[0_f32; 3]; count]);
        let surface = Surface {
            draws: vec![],
            mesh: meshes.add(mesh),
            nodes: 0..t.rest.len(),
            upload: Mutex::new(Upload {
                last: None,
                normals: vec![[0.; 3]; t.group_node.len()],
                hull: vec![[0.; 3]; t.rest.len()],
            }),
            node_of: t.node_of,
            indices: t.indices,
            group_of: t.group_of,
            group_node: t.group_node,
        };
        assert!(c.upload_surface(&surface, &mut meshes, Affine3A::IDENTITY));
        let mesh = meshes.get(&surface.mesh).unwrap();
        let rows = |id| -> Vec<Vec3> {
            let rows = mesh
                .attribute(id)
                .and_then(VertexAttributeValues::as_float3);
            rows.unwrap().iter().copied().map(Vec3::from).collect()
        };
        (
            rows(Mesh::ATTRIBUTE_NORMAL.id),
            rows(silk::ATTRIBUTE_HULL_NORMAL.id),
        )
    }

    #[test]
    fn authored_hull_normals_stay_welded_across_a_hard_edge() {
        // Two faces at a right angle that share an edge with split vertices.
        let positions = [
            Vec3::ZERO,
            Vec3::X,
            Vec3::NEG_Y,
            Vec3::ZERO,
            Vec3::X,
            Vec3::NEG_Z,
        ];
        let normals = [Vec3::Z, Vec3::Z, Vec3::Z, Vec3::Y, Vec3::Y, Vec3::Y];
        let pins = [true, true, false, true, true, false];
        let t = Topology::new(
            &positions,
            Some(&normals),
            &[0, 2, 1, 3, 4, 5],
            &pins,
            |p| p,
        )
        .unwrap();
        let (flat, hull) = uploaded_normals(t);
        for (a, b) in [(0, 3), (1, 4)] {
            assert!(flat[a].dot(flat[b]).abs() < 1e-6);
            assert_eq!(hull[a], hull[b]);
            assert!(hull[a].abs_diff_eq((flat[a] + flat[b]).normalize(), 1e-6));
        }
        assert_eq!((hull[2], hull[5]), (flat[2], flat[5]));
    }

    #[test]
    #[ignore = "benchmark: run by name with --nocapture, --release for the recorded figure"]
    fn authored_step_cost_at_the_node_cap() {
        const WIDE: usize = 40;
        const HIGH: usize = MAX_AUTHORED_NODES / WIDE;
        // A skirt tube at the pattern's size, so body contact does real work.
        let positions: Vec<Vec3> = (0..WIDE * HIGH)
            .map(|i| {
                let turn = (i % WIDE) as f32 / WIDE as f32 * std::f32::consts::TAU;
                let row = (i / WIDE) as f32 / (HIGH - 1) as f32;
                let radius = 0.17 + 0.09 * row;
                Vec3::new(turn.sin() * radius, 0.05 - 0.5 * row, turn.cos() * radius)
            })
            .collect();
        let indices: Vec<usize> = (0..(HIGH - 1) * WIDE)
            .flat_map(|a| {
                let next = a - a % WIDE + (a + 1) % WIDE;
                [a, a + WIDE, next, next, a + WIDE, next + WIDE]
            })
            .collect();
        let pins: Vec<bool> = (0..WIDE * HIGH).map(|i| i < WIDE).collect();
        let t = Topology::new(&positions, None, &indices, &pins, |p| p).unwrap();
        assert_eq!(t.nodes(), MAX_AUTHORED_NODES);
        let mut c = Cloth::tailored([(Layer::Skirt, 0, &t)]);
        c.reseed(&standing());
        const STEPS: usize = 240;
        let (mut step, mut show, mut worst) = (0., 0., 0_f64);
        for i in 0..STEPS {
            let a = kicked(0.6 * (i as f32 * H * 8.).sin());
            let began = std::time::Instant::now();
            assert!(c.step(&a));
            let stepped = began.elapsed().as_secs_f64();
            c.prepare_display(&a, false);
            let total = began.elapsed().as_secs_f64();
            step += stepped;
            show += total - stepped;
            worst = worst.max(total);
        }
        let ms = 1000. / STEPS as f64;
        println!(
            "{} nodes, {} faces, {STEPS} steps: step {:.2} ms, display {:.2} ms, worst both {:.2} ms",
            c.nodes.len(),
            c.faces.len(),
            step * ms,
            show * ms,
            worst * 1000.,
        );
    }

    #[test]
    fn authored_cloth_steps_stay_finite_and_tethered_without_allocating() {
        let (positions, indices, pins) = sheet(5);
        let t = Topology::new(&positions, None, &indices, &pins, |p| p - Vec3::Y).unwrap();
        let run = || {
            let mut c = Cloth::tailored([(Layer::Skirt, 0, &t), (Layer::Scarf, 1, &t)]);
            c.reseed(&standing());
            for i in 0..240 {
                let a = kicked(0.6 * (i as f32 * H * 8.).sin());
                c.wind = Vec3::new(3., 0., -6.);
                assert!(c.step(&a));
                c.prepare_display(&a, true);
            }
            c
        };
        let c = run();
        assert_eq!(c.nodes.len(), 50);
        assert!(c.display.iter().all(|p| p.is_finite()));
        assert!(
            c.nodes
                .iter()
                .any(|n| n.free && n.p.distance(n.target) > 0.001)
        );
        for tether in &c.tethers {
            let length = c.display[tether.node].distance(c.display[tether.pin]);
            assert!(length <= tether.length * 1.1 + 0.001, "{length}");
        }
        let bits = |c: &Cloth| -> Vec<_> {
            c.display
                .iter()
                .map(|p| p.to_array().map(f32::to_bits))
                .collect()
        };
        assert_eq!(bits(&c), bits(&run()), "same inputs give the same pose");
        let mut c = c;
        assert_eq!(
            crate::heap::allocs(|| {
                for _ in 0..120 {
                    assert!(c.step(&standing()));
                    c.prepare_display(&standing(), true);
                }
            }),
            0
        );
    }
}
