//! Vertex-cache order and distance tiers for avatar and prop meshes.
//!
//! Tiers draw a subset of the source vertices, copied bit for bit, so skins,
//! morph targets and custom attributes such as `_SOFT_*` need no conversion.
//! Drawing only: nothing here reads or writes the region journal.
use crate::{
    Chase,
    paint::Paint,
    secondary::{render::Skin, soft_tissue::upload_bytes},
};
use bevy::{
    camera::visibility::VisibilityRange,
    math::{DMat3, DVec3},
    mesh::{
        Indices, PrimitiveTopology, VertexAttributeValues, morph::MorphAttributes,
        skinning::SkinnedMesh,
    },
    platform::collections::{HashMap, hash_map::Entry},
    prelude::*,
    tasks::{AsyncComputeTaskPool, Task, block_on, futures::check_ready},
};
use bevy_vrm1::prelude::{Initialized, MToonMaterial, VrmHandle, VrmHeadOnly};
use std::{
    cmp::Reverse,
    collections::{BinaryHeap, VecDeque},
    hash::{Hash, Hasher},
};

/// Where the medium and the far tier begin, in metres from the camera.
const TIER_START_M: [f32; 2] = [14., 32.];
/// A coarser tier waits this much longer, so a body on the line never flickers
/// and nothing nearer than [`TIER_START_M`] loses detail.
const HYSTERESIS_M: f32 = 2.;
/// The follow camera's vertical field of view. A longer lens counts as nearer.
const REFERENCE_FOV_DEG: f32 = 55.;

/// What each tier aims for. It stops at the triangle share or at the error,
/// whichever comes first. A 1080p pixel covers 13 mm at 14 m and 31 mm at 32 m.
const GOALS: [Goal; 2] = [
    Goal {
        share: 0.25,
        error_m: 0.004,
    },
    Goal {
        share: 0.06,
        error_m: 0.012,
    },
];
/// Smaller meshes cost less to draw than to swap.
const MIN_LOD_TRIANGLES: usize = 256;
/// A tier must drop at least this share of the tier before it.
const MIN_TIER_SAVING: f64 = 0.2;
/// Larger world meshes are ground, water or walls that the camera stands in.
const MAX_PROP_RADIUS_M: f32 = 8.;

/// Largest turn of a triangle's normal in one step: 60 degrees.
const MIN_TURN_COS: f64 = 0.5;
/// Metres of error per metre of edge between two fully different skin weights.
const SKIN_ERROR: f64 = 0.25;
/// Metres of error per metre between two vertices' morph displacements.
const MORPH_ERROR: f64 = 0.5;
/// Prefers short edges where the surface is flat, in metres per metre.
const LENGTH_ERROR: f64 = 1e-3;

/// Vertices in the modelled cache while ordering, as in Forsyth's article.
const ORDER_CACHE: usize = 32;
/// Vertices in the first-in-first-out cache behind the reported ratios.
#[cfg(test)]
const REPORT_CACHE: usize = 16;

/// Triangles copied for background work per frame.
const START_TRIANGLES: usize = 100_000;
const MAX_JOBS: usize = 4;
/// Reserve a completion slot for every running job, even during an upload backlog.
const MAX_COMPLETED_JOBS: usize = MAX_JOBS * 2;
const MAX_UPLOAD_BYTES_PER_FRAME: u64 = 4 * 1024 * 1024;

#[derive(Clone, Copy)]
struct Goal {
    share: f64,
    error_m: f64,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
enum Tier {
    Near,
    Medium,
    Far,
}

impl Tier {
    const ALL: [Self; 3] = [Self::Near, Self::Medium, Self::Far];

    /// The tier for a distance, given the previous distance decision.
    fn at(self, distance_m: f32) -> Self {
        if !distance_m.is_finite() {
            return self;
        }
        let past = |slack: f32| {
            TIER_START_M
                .iter()
                .filter(|&&m| distance_m >= m + slack)
                .count()
        };
        // Finer at once, coarser only past the band.
        let (finest, coarsest) = (Self::ALL[past(HYSTERESIS_M)], Self::ALL[past(0.)]);
        self.clamp(finest, coarsest)
    }
}

/// The triangle corners of a mesh this module can work on. `None` leaves strips,
/// broken indices, uneven attributes and meshes already sent to the GPU alone.
fn corners(mesh: &Mesh) -> Option<Vec<u32>> {
    let Ok(VertexAttributeValues::Float32x3(at)) = mesh.try_attribute(Mesh::ATTRIBUTE_POSITION)
    else {
        return None;
    };
    let count = u32::try_from(at.len()).ok()?;
    let mut attributes = mesh.try_attributes().ok()?;
    let corners: Vec<u32> = match mesh.try_indices_option().ok()? {
        Some(indices) => indices.iter().map(|i| i as u32).collect(),
        None => (0..count).collect(),
    };
    (mesh.primitive_topology() == PrimitiveTopology::TriangleList
        && !corners.is_empty()
        && corners.len().is_multiple_of(3)
        && corners.iter().all(|&i| i < count)
        && at.iter().flatten().all(|x| x.is_finite())
        && attributes.all(|(_, values)| values.len() == at.len())
        && morphs(mesh).is_none_or(|m| m.len().is_multiple_of(at.len())))
    .then_some(corners)
}

fn morphs(mesh: &Mesh) -> Option<&[MorphAttributes]> {
    mesh.try_morph_targets()
        .ok()
        .map(Vec::as_slice)
        .filter(|m| !m.is_empty())
}

/// Same-sized rows of bytes, one per vertex.
struct Rows<'a> {
    bytes: std::borrow::Cow<'a, [u8]>,
    stride: usize,
}

impl<'a> Rows<'a> {
    fn attribute(values: &'a VertexAttributeValues) -> Self {
        let bytes = values.get_bytes();
        Self {
            bytes: bytes.into(),
            stride: bytes.len() / values.len().max(1),
        }
    }

    /// Every target's displacement of a vertex, side by side.
    fn morph(mesh: &Mesh, whole: bool) -> Option<Self> {
        let targets = morphs(mesh)?;
        let count = mesh.count_vertices();
        let mut bytes = Vec::new();
        for v in 0..count {
            for m in targets[v..].iter().step_by(count) {
                let parts = [m.position, m.normal, m.tangent];
                for part in &parts[..if whole { 3 } else { 1 }] {
                    bytes.extend(part.to_array().into_iter().flat_map(f32::to_ne_bytes));
                }
            }
        }
        Some(Self {
            stride: bytes.len() / count,
            bytes: bytes.into(),
        })
    }
}

struct Row<'a> {
    rows: &'a [Rows<'a>],
    index: usize,
}

impl Row<'_> {
    fn parts(&self) -> impl Iterator<Item = &[u8]> {
        self.rows
            .iter()
            .map(|r| &r.bytes[self.index * r.stride..][..r.stride])
    }
}

impl Hash for Row<'_> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.parts().for_each(|part| state.write(part));
    }
}

impl PartialEq for Row<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.parts().eq(other.parts())
    }
}

impl Eq for Row<'_> {}

/// The first vertex with the same bytes, for each vertex.
fn first_equal(rows: &[Rows], count: usize) -> Vec<u32> {
    let mut seen = HashMap::with_capacity(count);
    (0..count as u32)
        .map(|v| {
            let index = v as usize;
            *seen.entry(Row { rows, index }).or_insert(v)
        })
        .collect()
}

/// The first vertex that equals each vertex in every attribute and morph target.
fn weld(mesh: &Mesh) -> Vec<u32> {
    let rows: Vec<_> = mesh
        .attributes()
        .map(|(_, values)| Rows::attribute(values))
        .chain(Rows::morph(mesh, true))
        .collect();
    first_equal(&rows, mesh.count_vertices())
}

/// Tom Forsyth's "Linear-Speed Vertex Cache Optimisation" (2006), written from
/// the article. Triangles keep their winding and first corner. The old order
/// stays if the new one is no better.
fn cache_order(corners: &[u32], vertices: usize) -> Vec<u32> {
    let faces = corners.len() / 3;
    let mut start = vec![0_u32; vertices + 1];
    for &v in corners {
        start[v as usize + 1] += 1;
    }
    // Triangles still to draw around each vertex sit at the front of its range.
    let mut left: Vec<u32> = start[1..].to_vec();
    for v in 0..vertices {
        start[v + 1] += start[v];
    }
    let mut around = vec![0_u32; corners.len()];
    let mut next = start.clone();
    for (i, &v) in corners.iter().enumerate() {
        around[next[v as usize] as usize] = (i / 3) as u32;
        next[v as usize] += 1;
    }
    let score = |place: Option<usize>, left: u32| -> f32 {
        if left == 0 {
            return -1.;
        }
        let recent = match place {
            Some(0..3) => 0.75,
            Some(i) if i < ORDER_CACHE => {
                let fresh = 1. - (i - 3) as f32 / (ORDER_CACHE - 3) as f32;
                fresh * fresh.sqrt()
            }
            _ => 0.,
        };
        recent + 2. / (left as f32).sqrt()
    };
    let mut worth: Vec<f32> = left.iter().map(|&n| score(None, n)).collect();
    let mut drawn = vec![false; faces];
    let mut order = Vec::with_capacity(corners.len());
    let mut cache: Vec<u32> = Vec::with_capacity(ORDER_CACHE + 3);
    let mut last: Vec<u32> = Vec::with_capacity(ORDER_CACHE + 3);
    let mut cursor = 0;
    let mut best = None;
    for _ in 0..faces {
        let face = best.take().unwrap_or_else(|| {
            while drawn[cursor] {
                cursor += 1;
            }
            cursor
        });
        drawn[face] = true;
        let corner = &corners[face * 3..][..3];
        order.extend_from_slice(corner);
        std::mem::swap(&mut cache, &mut last);
        cache.clear();
        for &v in corner {
            let n = &mut left[v as usize];
            let range = start[v as usize] as usize..;
            let live = &mut around[range][..*n as usize];
            if let Some(i) = live.iter().position(|&f| f as usize == face) {
                live.swap(i, *n as usize - 1);
                *n -= 1;
            }
            if !cache.contains(&v) {
                cache.push(v);
            }
        }
        let fresh = cache.len();
        for &v in &last {
            if !cache[..fresh].contains(&v) {
                cache.push(v);
            }
        }
        for (i, &v) in cache.iter().enumerate() {
            worth[v as usize] = score(Some(i), left[v as usize]);
        }
        cache.truncate(ORDER_CACHE);
        let mut top = f32::NEG_INFINITY;
        for &v in &cache {
            let v = v as usize;
            for &f in &around[start[v] as usize..][..left[v] as usize] {
                let f = f as usize;
                let sum: f32 = corners[f * 3..][..3]
                    .iter()
                    .map(|&v| worth[v as usize])
                    .sum();
                if sum > top {
                    top = sum;
                    best = Some(f);
                }
            }
        }
    }
    if misses(&order, vertices, ORDER_CACHE / 2) < misses(corners, vertices, ORDER_CACHE / 2) {
        order
    } else {
        corners.to_vec()
    }
}

/// Vertices shaded with a first-in-first-out cache of `size`.
fn misses(corners: &[u32], vertices: usize, size: usize) -> usize {
    let mut stamp = vec![0; vertices];
    let mut clock = size + 1;
    let first = clock;
    for &v in corners {
        let stamp = &mut stamp[v as usize];
        if clock - *stamp > size {
            *stamp = clock;
            clock += 1;
        }
    }
    clock - first
}

/// A mesh with only the vertices its corners use, in the order they are used.
fn compact(source: &Mesh, corners: &[u32]) -> Mesh {
    const UNUSED: u32 = u32::MAX;
    let count = source.count_vertices();
    let mut place = vec![UNUSED; count];
    let mut kept = Vec::new();
    let corners: Vec<u32> = corners
        .iter()
        .map(|&v| {
            let place = &mut place[v as usize];
            if *place == UNUSED {
                *place = kept.len() as u32;
                kept.push(v);
            }
            *place
        })
        .collect();
    let mut mesh = source.clone();
    if let Some(targets) = morphs(source) {
        let rows = targets.chunks_exact(count);
        let targets = rows.flat_map(|row| kept.iter().map(|&v| row[v as usize]));
        mesh.set_morph_targets(targets.collect());
    }
    // Bevy copies every attribute format by index here and drops the indices.
    mesh.insert_indices(Indices::U32(kept));
    mesh.duplicate_vertices();
    let wide = mesh.count_vertices() > usize::from(u16::MAX);
    mesh.insert_indices(same_width(corners, wide));
    mesh
}

fn same_width(corners: Vec<u32>, wide: bool) -> Indices {
    if wide {
        Indices::U32(corners)
    } else {
        Indices::U16(corners.into_iter().map(|i| i as u16).collect())
    }
}

/// Sum of squared distances to a set of planes. Its root is at least the
/// distance to the farthest one.
#[derive(Clone, Copy)]
struct Planes {
    a: DMat3,
    b: DVec3,
    c: f64,
}

impl Planes {
    /// The default matrix is the identity, not zero.
    const NONE: Self = Self {
        a: DMat3::ZERO,
        b: DVec3::ZERO,
        c: 0.,
    };

    fn through(at: DVec3, normal: DVec3) -> Self {
        let d = -normal.dot(at);
        Self {
            a: DMat3::from_cols(normal * normal.x, normal * normal.y, normal * normal.z),
            b: normal * d,
            c: d * d,
        }
    }

    fn add(&mut self, other: &Self) {
        self.a += other.a;
        self.b += other.b;
        self.c += other.c;
    }

    fn distance(&self, at: DVec3) -> f64 {
        (at.dot(self.a * at) + 2. * self.b.dot(at) + self.c)
            .max(0.)
            .sqrt()
    }
}

const DEAD: [u32; 3] = [u32::MAX; 3];

/// Triangles over points. A point is every vertex that shares a place, a skin
/// and its morph displacements, so a texture seam is one point with two vertices
/// and closed lips are two points.
struct Shape {
    point: Vec<u32>,
    at: Vec<DVec3>,
    /// Joint and weight pairs per point.
    skin: Vec<[(u16, f32); 4]>,
    /// Morph displacements per point, one after the other.
    morph: Vec<Vec3>,
    faces: Vec<[u32; 3]>,
    live: usize,
    around: Vec<Vec<u32>>,
    planes: Vec<Planes>,
    /// Collapses that touched a point. Stale queue entries carry an old one.
    edits: Vec<u32>,
}

/// Cost, both points and their edit counts. Ties break on the point numbers.
type Step = Reverse<(u64, u32, u32, u32, u32)>;

impl Shape {
    fn new(mesh: &Mesh, corners: &[u32]) -> Self {
        let count = mesh.count_vertices();
        let Some(VertexAttributeValues::Float32x3(place)) =
            mesh.attribute(Mesh::ATTRIBUTE_POSITION)
        else {
            unreachable!("corners() checked the positions")
        };
        let joints = mesh.attribute(Mesh::ATTRIBUTE_JOINT_INDEX);
        let weights = mesh.attribute(Mesh::ATTRIBUTE_JOINT_WEIGHT);
        let mut rows = vec![Rows::attribute(
            mesh.attribute(Mesh::ATTRIBUTE_POSITION).unwrap(),
        )];
        rows.extend(joints.into_iter().chain(weights).map(Rows::attribute));
        rows.extend(Rows::morph(mesh, false));
        let first = first_equal(&rows, count);
        let mut point = vec![0; count];
        let mut keys = Vec::new();
        for v in 0..count {
            point[v] = if first[v] as usize == v {
                keys.push(v);
                keys.len() as u32 - 1
            } else {
                point[first[v] as usize]
            };
        }
        let skin = match (joints, weights) {
            (
                Some(VertexAttributeValues::Uint16x4(joints)),
                Some(VertexAttributeValues::Float32x4(weights)),
            ) => keys
                .iter()
                .map(|&v| std::array::from_fn(|i| (joints[v][i], weights[v][i])))
                .collect(),
            _ => Vec::new(),
        };
        let targets = morphs(mesh).unwrap_or_default();
        let morph = keys
            .iter()
            .flat_map(|&v| targets.iter().skip(v).step_by(count).map(|m| m.position))
            .collect();
        let at: Vec<_> = keys
            .iter()
            .map(|&v| Vec3::from(place[v]).as_dvec3())
            .collect();
        let faces: Vec<[u32; 3]> = corners
            .as_chunks()
            .0
            .iter()
            .copied()
            .filter(|f: &[u32; 3]| {
                let [a, b, c] = f.map(|v| point[v as usize]);
                a != b && b != c && c != a
            })
            .collect();
        let mut shape = Self {
            around: vec![Vec::new(); at.len()],
            planes: vec![Planes::NONE; at.len()],
            edits: vec![0; at.len()],
            live: faces.len(),
            point,
            at,
            skin,
            morph,
            faces,
        };
        shape.measure();
        shape
    }

    fn points(&self, face: u32) -> [u32; 3] {
        self.faces[face as usize].map(|v| self.point[v as usize])
    }

    fn normal(&self, [a, b, c]: [u32; 3]) -> DVec3 {
        let [a, b, c] = [a, b, c].map(|p| self.at[p as usize]);
        (b - a).cross(c - a)
    }

    /// Gathers the faces and planes around each point. Open edges and texture
    /// seams also hold a plane that stands on the edge, so outlines stay put.
    fn measure(&mut self) {
        let mut edges: HashMap<(u32, u32), (u32, u32)> = HashMap::new();
        let mut held = vec![true; self.faces.len() * 3];
        for f in 0..self.faces.len() as u32 {
            for p in self.points(f) {
                self.around[p as usize].push(f);
            }
            let vertex = self.faces[f as usize];
            for i in 0..3 {
                let (a, b) = (vertex[i], vertex[(i + 1) % 3]);
                let slot = f * 3 + i as u32;
                // A smooth edge meets the same two vertices the other way round.
                if let Entry::Occupied(twin) = edges.entry((b, a)) {
                    let (_, other) = twin.remove();
                    held[other as usize] = false;
                    held[slot as usize] = false;
                } else {
                    edges.insert((a, b), (f, slot));
                }
            }
        }
        for f in 0..self.faces.len() as u32 {
            let points = self.points(f);
            let Some(normal) = self.normal(points).try_normalize() else {
                continue;
            };
            let face = Planes::through(self.at[points[0] as usize], normal);
            for p in points {
                self.planes[p as usize].add(&face);
            }
            for i in 0..3 {
                let (a, b) = (points[i], points[(i + 1) % 3]);
                let from = self.at[a as usize];
                let along = self.at[b as usize] - from;
                if held[f as usize * 3 + i]
                    && let Some(side) = along.cross(normal).try_normalize()
                {
                    let edge = Planes::through(from, side);
                    self.planes[a as usize].add(&edge);
                    self.planes[b as usize].add(&edge);
                }
            }
        }
    }

    /// The points next to `p` and how many triangles share each edge.
    fn ring(&self, p: u32, ring: &mut Vec<(u32, u32)>) {
        ring.clear();
        for &f in &self.around[p as usize] {
            for q in self.points(f) {
                if q == p {
                    continue;
                }
                match ring.iter_mut().find(|(n, _)| *n == q) {
                    Some((_, shared)) => *shared += 1,
                    None => ring.push((q, 1)),
                }
            }
        }
    }

    /// Metres that the drawn surface may move when `p` slides onto `q`.
    fn cost(&self, p: u32, q: u32) -> f64 {
        let (p, q) = (p as usize, q as usize);
        let mut planes = self.planes[p];
        planes.add(&self.planes[q]);
        let length = self.at[p].distance(self.at[q]);
        let bend = if self.skin.is_empty() {
            0.
        } else {
            let share = |skin: &[(u16, f32); 4], joint| -> f32 {
                skin.iter().filter(|s| s.0 == joint).map(|s| s.1).sum()
            };
            let (a, b) = (&self.skin[p], &self.skin[q]);
            // Weights sum to one, so what one side gains the other loses.
            let lost: f32 = (0..4)
                .filter(|&i| !a[..i].iter().any(|s| s.0 == a[i].0))
                .map(|i| (share(a, a[i].0) - share(b, a[i].0)).max(0.))
                .sum();
            f64::from(lost)
        };
        let targets = self.morph.len() / self.at.len();
        let morph = self.morph[p * targets..][..targets]
            .iter()
            .zip(&self.morph[q * targets..][..targets])
            .map(|(a, b)| a.distance(*b))
            .fold(0., f32::max);
        planes.distance(self.at[q])
            + length * (SKIN_ERROR * bend + LENGTH_ERROR)
            + MORPH_ERROR * f64::from(morph)
    }

    /// Whether `p` can slide onto `q` without a hole, a fold or a torn seam.
    /// Fills in which vertex of `q` replaces each vertex of `p`.
    fn fits(&self, p: u32, q: u32, scratch: &mut Scratch) -> bool {
        let Scratch { ring, other, swap } = scratch;
        self.ring(p, ring);
        let Some(&(_, shared)) = ring.iter().find(|(n, _)| *n == q) else {
            return false;
        };
        let open = ring.iter().filter(|(_, n)| *n == 1).count();
        if ring.iter().any(|(_, n)| *n > 2) || !matches!(open, 0 | 2) || (open == 2 && shared != 1)
        {
            return false;
        }
        self.ring(q, other);
        let common = ring
            .iter()
            .filter(|(n, _)| other.iter().any(|(m, _)| m == n))
            .count();
        if common != shared as usize {
            return false;
        }
        swap.clear();
        for &f in &self.around[p as usize] {
            let points = self.points(f);
            let Some(j) = points.iter().position(|&n| n == q) else {
                continue;
            };
            let i = points.iter().position(|&n| n == p).unwrap();
            let face = self.faces[f as usize];
            match swap.iter().find(|(from, _)| *from == face[i]) {
                Some((_, to)) if *to != face[j] => return false,
                Some(_) => {}
                None => swap.push((face[i], face[j])),
            }
        }
        self.around[p as usize].iter().all(|&f| {
            let points = self.points(f);
            if points.contains(&q) {
                return true;
            }
            let i = points.iter().position(|&n| n == p).unwrap();
            let before = self.normal(points);
            let mut moved = points;
            moved[i] = q;
            let after = self.normal(moved);
            let vertex = self.faces[f as usize][i];
            swap.iter().any(|(from, _)| *from == vertex)
                && after.dot(before) > MIN_TURN_COS * after.length() * before.length()
                && self.morphs_hold(points, moved, before, after)
        })
    }

    /// Whether the moved triangle also keeps its side with any one morph target
    /// fully on. A target that already turns the triangle over, or flattens it,
    /// is the source's own shape and is not held. Partial and combined weights
    /// are not checked.
    fn morphs_hold(&self, from: [u32; 3], to: [u32; 3], before: DVec3, after: DVec3) -> bool {
        let targets = self.morph.len() / self.at.len();
        let delta = |p: u32, t: usize| self.morph[p as usize * targets + t];
        let normal = |face: [u32; 3], t| {
            let [a, b, c] = face.map(|p| self.at[p as usize] + delta(p, t).as_dvec3());
            (b - a).cross(c - a)
        };
        (0..targets).all(|t| {
            // A target that moves no corner leaves the check above.
            if from.iter().chain(&to).all(|&p| delta(p, t) == Vec3::ZERO) {
                return true;
            }
            let was = normal(from, t);
            if was.dot(before) <= 0. {
                return true;
            }
            let now = normal(to, t);
            now.dot(after) > 0. && now.dot(was) > MIN_TURN_COS * now.length() * was.length()
        })
    }

    fn slide(&mut self, p: u32, q: u32, swap: &[(u32, u32)]) {
        for f in std::mem::take(&mut self.around[p as usize]) {
            if self.points(f).contains(&q) {
                for n in self.points(f) {
                    self.around[n as usize].retain(|&g| g != f);
                }
                self.faces[f as usize] = DEAD;
                self.live -= 1;
                continue;
            }
            for v in &mut self.faces[f as usize] {
                if let Some((_, to)) = swap.iter().find(|(from, _)| from == v) {
                    *v = *to;
                }
            }
            self.around[q as usize].push(f);
        }
        let planes = self.planes[p as usize];
        self.planes[q as usize].add(&planes);
        self.edits[p as usize] += 1;
        self.edits[q as usize] += 1;
    }

    fn corners(&self) -> Vec<u32> {
        let live = self.faces.iter().filter(|f| **f != DEAD);
        live.flatten().copied().collect()
    }
}

#[derive(Default)]
struct Scratch {
    ring: Vec<(u32, u32)>,
    other: Vec<(u32, u32)>,
    swap: Vec<(u32, u32)>,
}

/// Slides points onto their neighbours, cheapest first, with Garland and
/// Heckbert's quadric error metric (1997). Points never move, so the corners it
/// returns for each goal all name source vertices.
fn simplify(mesh: &Mesh, corners: &[u32]) -> [Vec<u32>; GOALS.len()] {
    let mut shape = Shape::new(mesh, corners);
    let full = (corners.len() / 3) as f64;
    let limit = GOALS[GOALS.len() - 1].error_m;
    let mut queue = BinaryHeap::<Step>::new();
    let mut scratch = Scratch::default();
    let offer = |shape: &Shape, queue: &mut BinaryHeap<Step>, p: u32, q: u32| {
        let cost = shape.cost(p, q);
        if cost <= limit {
            let edits = [p, q].map(|n| shape.edits[n as usize]);
            // The bits of a positive float sort like its value.
            queue.push(Reverse((cost.to_bits(), p, q, edits[0], edits[1])));
        }
    };
    for p in 0..shape.at.len() as u32 {
        shape.ring(p, &mut scratch.ring);
        for &(q, _) in &scratch.ring {
            offer(&shape, &mut queue, p, q);
        }
    }
    GOALS.map(|goal| {
        while shape.live as f64 > full * goal.share
            && let Some(&Reverse((cost, p, q, a, b))) = queue.peek()
            && f64::from_bits(cost) <= goal.error_m
        {
            queue.pop();
            let stale = [a, b] != [p, q].map(|n| shape.edits[n as usize]);
            if stale || !shape.fits(p, q, &mut scratch) {
                continue;
            }
            shape.slide(p, q, &scratch.swap);
            shape.ring(q, &mut scratch.ring);
            for &(n, _) in &scratch.ring {
                offer(&shape, &mut queue, q, n);
                offer(&shape, &mut queue, n, q);
            }
        }
        shape.corners()
    })
}

/// The medium and far meshes. `None` where a tier would save too little.
fn build_tiers(mesh: &Mesh, keep_order: bool) -> Option<[Option<Mesh>; 2]> {
    let corners = corners(mesh).filter(|c| c.len() / 3 >= MIN_LOD_TRIANGLES)?;
    let same = weld(mesh);
    let corners: Vec<u32> = corners.iter().map(|&v| same[v as usize]).collect();
    let mut before = corners.len();
    Some(simplify(mesh, &corners).map(|tier| {
        let small = tier.len() as f64 <= before as f64 * (1. - MIN_TIER_SAVING);
        (small && !tier.is_empty()).then(|| {
            before = tier.len();
            let tier = if keep_order {
                tier
            } else {
                cache_order(&tier, mesh.count_vertices())
            };
            compact(mesh, &tier)
        })
    }))
}

/// The near mesh in vertex-cache order. A skinned mesh keeps its vertex buffer,
/// because soft tissue and cloth hold vertex numbers. Its corners still share
/// equal vertices. Any other mesh also loses its unused vertices.
fn order_near(mesh: &Mesh) -> Option<Mesh> {
    let corners = corners(mesh)?;
    let count = mesh.count_vertices();
    let same = weld(mesh);
    let shared: Vec<u32> = corners.iter().map(|&v| same[v as usize]).collect();
    let order = cache_order(&shared, count);
    let skinned = mesh.contains_attribute(Mesh::ATTRIBUTE_JOINT_INDEX);
    let ordered = if skinned {
        if order == corners {
            return None;
        }
        let mut mesh = mesh.clone();
        let wide = !matches!(mesh.indices(), Some(Indices::U16(_)));
        mesh.insert_indices(same_width(order, wide));
        mesh
    } else {
        compact(mesh, &order)
    };
    (ordered != *mesh).then_some(ordered)
}

struct Record {
    keep_order: bool,
    /// The near mesh has its final triangle order.
    ordered: bool,
    tiers: Tiers,
    triangles: usize,
    /// Farthest vertex from the entity's origin, in metres before its scale.
    radius_m: f32,
}

enum Tiers {
    Unasked,
    Asked,
    /// `None` draws the next finer tier.
    Ready([Option<Handle<Mesh>>; 2]),
}

enum Job {
    Order {
        source: Option<Indices>,
        task: Task<Option<Mesh>>,
    },
    Tiers(Task<Option<[Option<Mesh>; 2]>>),
}

// Store both tiers inline so moving a result into the bounded FIFO never allocates.
#[allow(clippy::large_enum_variant)]
enum Completed {
    Order {
        source: Option<Indices>,
        ordered: Option<Mesh>,
    },
    Tiers([Option<Mesh>; 2]),
}

type CompletedQueue = VecDeque<(AssetId<Mesh>, Completed)>;

impl Completed {
    /// A tier pair is indivisible. The first upload can exceed the frame budget
    /// so even the largest primitive eventually leaves the front of the FIFO.
    fn publish(
        &mut self,
        id: AssetId<Mesh>,
        records: &mut HashMap<AssetId<Mesh>, Record>,
        meshes: &mut Assets<Mesh>,
        uploaded: &mut u64,
    ) -> bool {
        let (Some(record), Some(live)) = (records.get_mut(&id), meshes.get(id)) else {
            return true;
        };
        let mut admit = |bytes: u64| {
            if *uploaded != 0 && bytes > MAX_UPLOAD_BYTES_PER_FRAME.saturating_sub(*uploaded) {
                return false;
            }
            *uploaded += bytes;
            true
        };
        match self {
            Self::Order { source, ordered } => {
                let Some(result) = ordered else {
                    record.ordered = true;
                    return true;
                };
                if live.try_indices_option().ok() != Some(source.as_ref()) {
                    record.ordered = false;
                    return true;
                }
                // Bevy re-uploads the whole asset. For skins, keep the live
                // vertices and morphs, and replace only the index buffer.
                let skinned = live.contains_attribute(Mesh::ATTRIBUTE_JOINT_INDEX);
                let bytes = if skinned {
                    let index_bytes =
                        |mesh: &Mesh| mesh.get_index_buffer_bytes().map_or(0, |b| b.len() as u64);
                    upload_bytes(live) - index_bytes(live) + index_bytes(result)
                } else {
                    upload_bytes(result)
                };
                if !admit(bytes) {
                    return false;
                }
                let mut mesh = meshes.get_mut(id).unwrap();
                if skinned {
                    if let Ok(Some(indices)) = result.try_remove_indices() {
                        mesh.insert_indices(indices);
                    }
                } else {
                    *mesh = ordered.take().unwrap();
                }
                record.ordered = true;
            }
            Self::Tiers(made) => {
                if !admit(made.iter().flatten().map(upload_bytes).sum()) {
                    return false;
                }
                record.tiers = Tiers::Ready(
                    std::mem::take(made).map(|tier| tier.map(|mesh| meshes.add(mesh))),
                );
            }
        }
        true
    }
}

#[derive(Clone, Copy)]
enum Wish {
    Order,
    Tiers,
}

/// What is known about each source mesh. Bodies that share a mesh share this.
#[derive(Resource, Default)]
struct Library {
    /// Finish work in the frame that asks for it, so captures repeat.
    blocking: bool,
    records: HashMap<AssetId<Mesh>, Record>,
    wishes: VecDeque<(AssetId<Mesh>, Wish)>,
    jobs: Vec<(AssetId<Mesh>, Job)>,
    completed: CompletedQueue,
}

impl Library {
    /// Records a mesh on first sight and asks for its near order.
    fn meet(&mut self, id: AssetId<Mesh>, mesh: &Mesh, keep_order: bool) -> &Record {
        let wishes = &mut self.wishes;
        self.records.entry(id).or_insert_with(|| {
            if !keep_order {
                wishes.push_back((id, Wish::Order));
            }
            let radius_m = match mesh.try_attribute(Mesh::ATTRIBUTE_POSITION) {
                Ok(VertexAttributeValues::Float32x3(at)) => at
                    .iter()
                    .map(|&p| Vec3::from(p).length())
                    .fold(0., f32::max),
                _ => 0.,
            };
            Record {
                keep_order,
                ordered: keep_order,
                tiers: Tiers::Unasked,
                triangles: triangles(mesh),
                radius_m,
            }
        })
    }

    /// Whether every part has its tiers. Asks for the missing ones once.
    fn ready(&mut self, parts: &[Part]) -> bool {
        let mut ready = true;
        for part in parts {
            let id = part.near.id();
            let record = self.records.entry(id).or_insert_with(|| Record {
                keep_order: true,
                ordered: true,
                tiers: Tiers::Unasked,
                triangles: 0,
                radius_m: 0.,
            });
            if matches!(record.tiers, Tiers::Unasked) {
                record.tiers = Tiers::Asked;
                self.wishes.push_back((id, Wish::Tiers));
            }
            ready &= matches!(record.tiers, Tiers::Ready(_));
        }
        ready
    }

    fn handle<'a>(&'a self, near: &'a Handle<Mesh>, tier: Tier) -> &'a Handle<Mesh> {
        let made = match self.records.get(&near.id()) {
            Some(Record {
                tiers: Tiers::Ready(made),
                ..
            }) => &made[..tier as usize],
            _ => &[],
        };
        made.iter().rev().flatten().next().unwrap_or(near)
    }
}

fn triangles(mesh: &Mesh) -> usize {
    match mesh.try_indices_option() {
        Ok(Some(indices)) => indices.len() / 3,
        _ => mesh.count_vertices() / 3,
    }
}

struct Part {
    entity: Entity,
    near: Handle<Mesh>,
}

/// Meshes that change tier together: an avatar with its ink hulls, or one prop.
#[derive(Component)]
struct Detail {
    parts: Vec<Part>,
    radius_m: f32,
    // A temporary Near mesh during publication must not reset hysteresis.
    intended: Tier,
    shown: Tier,
}

/// Set `blocking` for captures, so no mesh changes between two stills.
pub(crate) struct MeshLodPlugin {
    pub blocking: bool,
}

impl Plugin for MeshLodPlugin {
    fn build(&self, app: &mut App) {
        app.insert_resource(Library {
            blocking: self.blocking,
            completed: CompletedQueue::with_capacity(MAX_COMPLETED_JOBS),
            ..default()
        })
        .add_systems(
            Last,
            // A new mesh reaches the GPU in the frame after `work` adds it, so
            // `switch` runs first and never shows it early.
            (forget, adopt_avatars, adopt_late, adopt_props, switch, work).chain(),
        );
    }
}

type SkinnedPart = (
    Entity,
    &'static Mesh3d,
    Option<&'static MeshMaterial3d<MToonMaterial>>,
);
type OnBody = (
    With<SkinnedMesh>,
    Without<VisibilityRange>,
    Without<VrmHeadOnly>,
);

type NewAvatar = (With<VrmHandle>, Without<Detail>);

fn blends(material: Option<&MeshMaterial3d<MToonMaterial>>, toon: &Assets<MToonMaterial>) -> bool {
    let mode = material
        .and_then(|m| toon.get(&m.0))
        .map_or(AlphaMode::Opaque, |m| m.alpha_mode);
    !matches!(mode, AlphaMode::Opaque | AlphaMode::Mask(_))
}

/// Takes in an avatar one frame after it is ready. By then soft tissue has put
/// its own copy of the masked mesh in place.
fn adopt_avatars(
    mut commands: Commands,
    roots: Query<(Entity, Ref<Initialized>), NewAvatar>,
    children: Query<&Children>,
    drawn: Query<SkinnedPart, OnBody>,
    toon: Res<Assets<MToonMaterial>>,
    meshes: Res<Assets<Mesh>>,
    mut library: ResMut<Library>,
) {
    for (root, ready) in &roots {
        if ready.is_added() {
            continue;
        }
        let mut parts = Vec::new();
        // Blended surfaces need their triangles in the authored order. An ink
        // hull draws the same mesh, so look at the blended parts first.
        for blended in [true, false] {
            for (entity, mesh, material) in
                drawn.iter_many(children.iter_descendants(root)).flatten()
            {
                if blends(material, &toon) == blended
                    && let Some(source) = meshes.get(&mesh.0)
                {
                    library.meet(mesh.0.id(), source, blended);
                    parts.push(Part {
                        entity,
                        near: mesh.0.clone(),
                    });
                }
            }
        }
        commands.entity(root).try_insert(Detail {
            parts,
            radius_m: 0.,
            intended: Tier::Near,
            shown: Tier::Near,
        });
    }
}

/// A mesh handle can precede its asset. Keep the retry on the part itself so
/// despawning it also cancels the retry.
#[derive(Component)]
struct AwaitingLodMesh;

type LatePart = (OnBody, Or<(Added<Mesh3d>, With<AwaitingLodMesh>)>);

/// Garments and hulls that arrive after their avatar.
fn adopt_late(
    mut commands: Commands,
    parts: Query<(SkinnedPart, Has<AwaitingLodMesh>), LatePart>,
    parents: Query<&ChildOf>,
    mut details: Query<&mut Detail>,
    toon: Res<Assets<MToonMaterial>>,
    meshes: Res<Assets<Mesh>>,
    mut library: ResMut<Library>,
) {
    for ((entity, mesh, material), waiting) in &parts {
        let Some(source) = meshes.get(&mesh.0) else {
            if !waiting {
                commands.entity(entity).try_insert(AwaitingLodMesh);
            }
            continue;
        };
        if waiting {
            commands.entity(entity).remove::<AwaitingLodMesh>();
        }
        let root = parents
            .iter_ancestors(entity)
            .find(|&e| details.contains(e));
        if let Some(root) = root
            && let Ok(mut detail) = details.get_mut(root)
            && detail.parts.iter().all(|part| part.entity != entity)
        {
            // A hull can arrive with a copy of its parent's currently drawn
            // handle. Keep the original near handle for the return trip.
            let near = detail
                .parts
                .iter()
                .find(|part| library.handle(&part.near, detail.shown) == &mesh.0)
                .map(|part| part.near.clone())
                .unwrap_or_else(|| {
                    library.meet(mesh.0.id(), source, blends(material, &toon));
                    mesh.0.clone()
                });
            detail.parts.push(Part { entity, near });
        }
    }
}

type LoneProp = (
    Added<Mesh3d>,
    With<MeshMaterial3d<Paint>>,
    Without<SkinnedMesh>,
    Without<VisibilityRange>,
);

fn adopt_props(
    mut commands: Commands,
    added: Query<(Entity, &Mesh3d), LoneProp>,
    meshes: Res<Assets<Mesh>>,
    mut library: ResMut<Library>,
) {
    for (entity, mesh) in &added {
        let Some(source) = meshes.get(&mesh.0) else {
            continue;
        };
        let record = library.meet(mesh.0.id(), source, false);
        if record.triangles >= MIN_LOD_TRIANGLES && record.radius_m <= MAX_PROP_RADIUS_M {
            commands.entity(entity).try_insert(Detail {
                parts: vec![Part {
                    entity,
                    near: mesh.0.clone(),
                }],
                radius_m: record.radius_m,
                intended: Tier::Near,
                shown: Tier::Near,
            });
        }
    }
}

/// Swaps handles when a body changes tier. A body that stays in its tier costs
/// one distance and writes nothing. A swap copies reference-counted handles.
fn switch(
    camera: Query<(&GlobalTransform, &Projection), With<Chase>>,
    mut details: Query<(&GlobalTransform, &mut Detail, Has<Skin>)>,
    mut drawn: Query<&mut Mesh3d>,
    mut library: ResMut<Library>,
) {
    let camera = camera.single().ok();
    let zoom = match camera.map(|(_, projection)| projection) {
        Some(Projection::Perspective(lens)) => {
            let reference = (REFERENCE_FOV_DEG.to_radians() / 2.).tan();
            ((lens.fov / 2.).tan() / reference).min(1.)
        }
        _ => 1.,
    };
    for (at, mut detail, simulated) in &mut details {
        // The cloth solver's shader reads tables by vertex number.
        let mut wanted = if simulated {
            Tier::Near
        } else if let Some((eye, _)) = camera {
            let reach_m = detail.radius_m * at.scale().abs().max_element();
            let distance_m =
                (eye.translation().distance(at.translation()) - reach_m).max(0.) * zoom;
            detail.intended.at(distance_m)
        } else {
            detail.intended
        };
        if wanted != detail.intended {
            detail.intended = wanted;
        }
        // adopt_late invalidates the group even when the camera stands still.
        if wanted == detail.shown && (wanted == Tier::Near || !detail.is_changed()) {
            continue;
        }
        let Detail { parts, shown, .. } = &mut *detail;
        // Whatever is drawn that this module did not place is the near mesh.
        for part in parts.iter_mut() {
            if let Ok(mesh) = drawn.get(part.entity)
                && mesh.0 != *library.handle(&part.near, *shown)
            {
                part.near = mesh.0.clone();
            }
        }
        if wanted != Tier::Near && !library.ready(parts) {
            if *shown == Tier::Near {
                continue;
            }
            wanted = Tier::Near;
        }
        for part in parts.iter() {
            let target = library.handle(&part.near, wanted);
            if let Ok(mut mesh) = drawn.get_mut(part.entity)
                && mesh.0 != *target
            {
                mesh.0 = target.clone();
            }
        }
        *shown = wanted;
    }
}

/// Starts wished-for work on the background pool and stores what is finished.
fn work(mut library: ResMut<Library>, mut meshes: ResMut<Assets<Mesh>>) {
    if library.wishes.is_empty() && library.jobs.is_empty() && library.completed.is_empty() {
        return;
    }
    let library = &mut *library;
    let mut started = 0;
    while (library.blocking
        || library.jobs.len() < MAX_JOBS
            && library.jobs.len() + library.completed.len() < MAX_COMPLETED_JOBS
            && started < START_TRIANGLES)
        && let Some((id, wish)) = library.wishes.pop_front()
    {
        let Some(record) = library.records.get_mut(&id) else {
            continue;
        };
        let Some(source) = meshes.get(id).cloned() else {
            record.tiers = Tiers::Ready([None, None]);
            continue;
        };
        started += triangles(&source);
        let pool = AsyncComputeTaskPool::get();
        let (keep_order, ordered) = (record.keep_order, record.ordered);
        let job = match wish {
            Wish::Order => Job::Order {
                source: source.try_indices_option().ok().flatten().cloned(),
                task: pool.spawn(async move { order_near(&source) }),
            },
            // Collapses depend on the triangle order, so a tier always starts
            // from the ordered mesh, even if that job is still running.
            Wish::Tiers => Job::Tiers(pool.spawn(async move {
                let first = if ordered { None } else { order_near(&source) };
                build_tiers(first.as_ref().unwrap_or(&source), keep_order)
            })),
        };
        library.jobs.push((id, job));
    }
    let Library {
        blocking,
        records,
        jobs,
        completed,
        ..
    } = library;
    jobs.retain_mut(|(id, job)| {
        let mut result = match job {
            Job::Order { source, task } => {
                let Some(ordered) = finish(task, *blocking) else {
                    return true;
                };
                Completed::Order {
                    source: source.take(),
                    ordered,
                }
            }
            Job::Tiers(task) => {
                let Some(made) = finish(task, *blocking) else {
                    return true;
                };
                Completed::Tiers(made.unwrap_or_default())
            }
        };
        if *blocking {
            // Captures settle every job in submission order in this frame.
            result.publish(*id, records, &mut meshes, &mut 0);
        } else {
            completed.push_back((*id, result));
        }
        false
    });

    let mut uploaded = 0;
    while let Some((id, result)) = completed.front_mut()
        && result.publish(*id, records, &mut meshes, &mut uploaded)
    {
        completed.pop_front();
    }
}

fn finish<T>(task: &mut Task<T>, blocking: bool) -> Option<T> {
    if blocking {
        Some(block_on(task))
    } else {
        check_ready(task)
    }
}

/// Drops the tiers of a mesh that nothing draws any more.
fn forget(mut events: MessageReader<AssetEvent<Mesh>>, mut library: ResMut<Library>) {
    let mut removed = false;
    for event in events.read() {
        if let AssetEvent::Removed { id } = event {
            removed |= library.records.remove(id).is_some();
        }
    }
    // A despawn can retire many primitives at once. Scan each queue only once.
    if removed {
        let Library {
            records,
            wishes,
            jobs,
            completed,
            ..
        } = &mut *library;
        wishes.retain(|(id, _)| records.contains_key(id));
        jobs.retain(|(id, _)| records.contains_key(id));
        completed.retain(|(id, _)| records.contains_key(id));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::{
        gltf::gltf::{self, Gltf, Semantic, accessor},
        mesh::{MeshVertexAttribute, VertexFormat},
    };
    use std::{collections::HashSet, path::Path};

    const SOFT: MeshVertexAttribute =
        MeshVertexAttribute::new("_SOFT_TEST", 7_001, VertexFormat::Float32);

    /// A skinned tube with a texture seam, two morph targets and a soft mask.
    /// `spare` vertices belong to no triangle.
    fn tube(rings: u32, sides: u32, spare: usize) -> Mesh {
        let (mut at, mut normal, mut uv) = (Vec::new(), Vec::new(), Vec::new());
        let (mut joint, mut weight, mut soft) = (Vec::new(), Vec::new(), Vec::new());
        let mut morph = [Vec::new(), Vec::new()];
        for r in 0..=rings {
            let up = r as f32 / rings as f32;
            for s in 0..=sides {
                // The last column repeats the first with another texture side.
                let turn = (s % sides) as f32 / sides as f32 * std::f32::consts::TAU;
                let out = Vec3::new(turn.cos(), 0., turn.sin());
                at.push((out * 0.1 + Vec3::Y * up).to_array());
                normal.push(out.to_array());
                uv.push([s as f32 / sides as f32, up]);
                joint.push([3_u16, 4, 0, 0]);
                weight.push([1. - up, up, 0., 0.]);
                soft.push(up * up);
                for (i, target) in morph.iter_mut().enumerate() {
                    target.push(MorphAttributes {
                        position: out * up * 0.01 * (i + 1) as f32,
                        normal: Vec3::Y * up,
                        ..default()
                    });
                }
            }
        }
        for i in 0..spare {
            at.push([9., i as f32, 9.]);
            normal.push([0., 1., 0.]);
            uv.push([0.; 2]);
            joint.push([0; 4]);
            weight.push([1., 0., 0., 0.]);
            soft.push(0.);
            morph
                .iter_mut()
                .for_each(|t| t.push(MorphAttributes::default()));
        }
        let mut corners = Vec::new();
        for r in 0..rings {
            for s in 0..sides {
                let (a, b) = (r * (sides + 1) + s, (r + 1) * (sides + 1) + s);
                corners.extend([a, b, a + 1, a + 1, b, b + 1]);
            }
        }
        scatter(&mut corners);
        let mut mesh = Mesh::new(PrimitiveTopology::TriangleList, default())
            .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, at)
            .with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, normal)
            .with_inserted_attribute(Mesh::ATTRIBUTE_UV_0, uv)
            .with_inserted_attribute(
                Mesh::ATTRIBUTE_JOINT_INDEX,
                VertexAttributeValues::Uint16x4(joint),
            )
            .with_inserted_attribute(Mesh::ATTRIBUTE_JOINT_WEIGHT, weight)
            .with_inserted_attribute(SOFT, soft)
            .with_inserted_indices(Indices::U32(corners));
        mesh.set_morph_targets(morph.concat());
        mesh.set_morph_target_names(vec!["blink".into(), "aa".into()]);
        mesh
    }

    /// Reorders triangles with a fixed pattern that a vertex cache cannot use.
    fn scatter(corners: &mut Vec<u32>) {
        let faces = corners.as_chunks::<3>().0.to_vec();
        let step = (0..).map(|i| 7_919 + i * 2);
        let step = step
            .into_iter()
            .find(|s| gcd(*s, faces.len()) == 1)
            .unwrap();
        *corners = (0..faces.len())
            .flat_map(|i| faces[i * step % faces.len()])
            .collect();
    }

    fn gcd(a: usize, b: usize) -> usize {
        if b == 0 { a } else { gcd(b, a % b) }
    }

    fn plain(mut mesh: Mesh) -> Mesh {
        mesh.remove_attribute(Mesh::ATTRIBUTE_JOINT_INDEX);
        mesh.remove_attribute(Mesh::ATTRIBUTE_JOINT_WEIGHT);
        mesh
    }

    /// Every byte of every vertex: attributes in id order, then morph targets.
    fn vertices(mesh: &Mesh) -> Vec<Vec<u8>> {
        let rows: Vec<_> = mesh
            .attributes()
            .map(|(_, values)| Rows::attribute(values))
            .chain(Rows::morph(mesh, true))
            .collect();
        (0..mesh.count_vertices())
            .map(|index| {
                Row { rows: &rows, index }
                    .parts()
                    .flatten()
                    .copied()
                    .collect()
            })
            .collect()
    }

    /// The drawn triangles as vertex bytes, turned to a fixed first corner and
    /// sorted, so only winding and content count.
    fn surface(mesh: &Mesh) -> Vec<[Vec<u8>; 3]> {
        let vertices = vertices(mesh);
        let mut faces: Vec<_> = corners(mesh)
            .unwrap()
            .as_chunks::<3>()
            .0
            .iter()
            .map(|face| {
                let mut face = face.map(|v| vertices[v as usize].clone());
                let first = (0..3).min_by_key(|&i| face[i].clone()).unwrap();
                face.rotate_left(first);
                face
            })
            .collect();
        faces.sort_unstable();
        faces
    }

    fn formats(mesh: &Mesh) -> Vec<(&'static str, VertexFormat)> {
        mesh.attributes().map(|(a, _)| (a.name, a.format)).collect()
    }

    /// `(ACMR, ATVR)`: shaded vertices per triangle and per used vertex.
    fn ratios(mesh: &Mesh) -> (f64, f64) {
        let corners = corners(mesh).unwrap();
        let shaded = misses(&corners, mesh.count_vertices(), REPORT_CACHE) as f64;
        let used = corners.iter().collect::<HashSet<_>>().len() as f64;
        (shaded * 3. / corners.len() as f64, shaded / used)
    }

    /// A tier draws whole source vertices with nothing converted or dropped.
    fn assert_subset(source: &Mesh, tier: &Mesh) {
        assert_eq!(formats(source), formats(tier));
        assert_eq!(
            source.try_morph_target_names().ok(),
            tier.try_morph_target_names().ok()
        );
        let per_vertex = |m: &Mesh| morphs(m).map_or(0, <[_]>::len) / m.count_vertices();
        assert_eq!(per_vertex(source), per_vertex(tier));
        let known: HashSet<_> = vertices(source).into_iter().collect();
        assert!(vertices(tier).iter().all(|v| known.contains(v)));
        let used: HashSet<_> = corners(tier).unwrap().into_iter().collect();
        assert_eq!(used.len(), tier.count_vertices());
    }

    #[test]
    fn a_skinned_mesh_keeps_its_vertex_buffer_and_every_triangle() {
        let source = tube(40, 24, 5);
        let near = order_near(&source).unwrap();
        assert_eq!(vertices(&source), vertices(&near));
        assert_eq!(formats(&source), formats(&near));
        assert_eq!(surface(&source), surface(&near));
        assert!(matches!(near.indices(), Some(Indices::U32(_))));
        let (before, after) = (ratios(&source).0, ratios(&near).0);
        assert!(after < 0.8 && before > 1.5, "ACMR {before} -> {after}");
        assert!(order_near(&near).is_none_or(|again| ratios(&again).0 < after));
    }

    #[test]
    fn a_prop_loses_duplicate_and_unused_vertices_only() {
        let source = plain(tube(40, 24, 5));
        let mut loose = source.clone();
        loose.duplicate_vertices();
        // Bevy leaves the morph targets behind.
        let drawn = corners(&source).unwrap();
        let rows = morphs(&source).unwrap().chunks(source.count_vertices());
        let rows = rows.flat_map(|row| drawn.iter().map(|&v| row[v as usize]));
        loose.set_morph_targets(rows.collect());
        let near = order_near(&loose).unwrap();
        assert_eq!(surface(&source), surface(&near));
        assert_eq!(near.count_vertices() + 5, source.count_vertices());
        assert_eq!(formats(&source), formats(&near));
        assert!(matches!(near.indices(), Some(Indices::U16(_))));
        assert!(ratios(&loose).0 > 2.9 && ratios(&near).0 < 0.8);
    }

    #[test]
    fn tiers_copy_skins_morphs_and_soft_masks_bit_for_bit() {
        let source = tube(80, 48, 5);
        let tiers = build_tiers(&source, false).unwrap();
        let mut last = triangles(&source);
        for tier in tiers.iter().flatten() {
            assert_subset(&source, tier);
            assert!(tier.contains_attribute(SOFT));
            assert!(tier.contains_attribute(Mesh::ATTRIBUTE_JOINT_WEIGHT));
            assert!(triangles(tier) < last);
            last = triangles(tier);
        }
        assert!(tiers[0].is_some());
        assert!(last < triangles(&source) / 3, "{last}");
        assert_eq!(tiers, build_tiers(&source, false).unwrap());
    }

    #[test]
    fn tiers_stay_near_the_surface_and_close_the_texture_seam() {
        let source = plain(tube(80, 48, 0));
        for (tier, goal) in build_tiers(&source, false).unwrap().iter().zip(GOALS) {
            let Some(tier) = tier else { continue };
            let corners = corners(tier).unwrap();
            let Some(VertexAttributeValues::Float32x3(at)) =
                tier.attribute(Mesh::ATTRIBUTE_POSITION)
            else {
                panic!("no positions")
            };
            let mut edges: HashMap<[[u32; 3]; 2], i32> = HashMap::new();
            for face in corners.as_chunks::<3>().0 {
                let p = face.map(|v| Vec3::from(at[v as usize]));
                let mid = (p[0] + p[1] + p[2]) / 3.;
                let sag = 0.1 - mid.with_y(0.).length();
                assert!(sag < goal.error_m as f32 * 2., "{sag} m");
                for i in 0..3 {
                    let [a, b] = [p[i], p[(i + 1) % 3]].map(|p| p.to_array().map(f32::to_bits));
                    *edges.entry([a.min(b), a.max(b)]).or_default() += if a < b { 1 } else { -1 };
                }
            }
            // Only the two round rims may stay open.
            let open: Vec<_> = edges.iter().filter(|(_, n)| **n != 0).collect();
            assert!(!open.is_empty());
            for (edge, _) in open {
                let rim = edge.map(|p| f32::from_bits(p[1]));
                assert!(rim == [0.; 2] || rim == [1.; 2], "hole at {rim:?}");
            }
        }
    }

    #[test]
    fn broken_and_empty_meshes_are_left_alone() {
        let whole = tube(40, 24, 0);
        let with = |indices| whole.clone().with_inserted_indices(indices);
        let mut nan = whole.clone();
        if let Some(VertexAttributeValues::Float32x3(at)) =
            nan.attribute_mut(Mesh::ATTRIBUTE_POSITION)
        {
            at[3][1] = f32::NAN;
        }
        let empty = Mesh::new(PrimitiveTopology::TriangleList, default());
        let strip = Mesh::new(PrimitiveTopology::TriangleStrip, default())
            .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, vec![[0_f32; 3]; 900]);
        for mesh in [
            empty,
            strip,
            nan,
            with(Indices::U32(Vec::new())),
            with(Indices::U32(vec![0, 1])),
            with(Indices::U32(vec![0, 1, u32::MAX])),
        ] {
            assert!(corners(&mesh).is_none());
            assert!(order_near(&mesh).is_none());
            assert!(build_tiers(&mesh, false).is_none());
        }
        // Triangles without area have no surface to keep and must not panic.
        let flat = with(Indices::U32([4, 4, 5].repeat(MIN_LOD_TRIANGLES)));
        assert!(order_near(&flat).is_none_or(|m| surface(&m) == surface(&flat)));
        assert_eq!(build_tiers(&flat, false), Some([None, None]));
    }

    #[test]
    fn a_tier_changes_past_the_band_and_never_inside_it() {
        use Tier::*;
        for (from, m, to) in [
            (Near, 0., Near),
            (Near, 15.9, Near),
            (Near, 16., Medium),
            (Medium, 14., Medium),
            (Medium, 13.9, Near),
            (Medium, 33.9, Medium),
            (Medium, 34., Far),
            (Far, 32., Far),
            (Far, 31.9, Medium),
            (Far, 3., Near),
            (Near, 90., Far),
            (Medium, f32::NAN, Medium),
        ] {
            assert_eq!(from.at(m), to, "{from:?} at {m} m");
        }
        // Walking on the line changes nothing after the first step.
        let mut tier = Near;
        let mut changes = 0;
        for i in 0..100 {
            let next = tier.at(TIER_START_M[0] + if i % 2 == 0 { 1.9 } else { 0.1 });
            changes += u32::from(next != tier);
            tier = next;
        }
        assert_eq!(changes, 0);
    }

    #[derive(Resource, Default)]
    struct Writes(usize);

    fn stage(blocking: bool) -> App {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default()))
            .init_asset::<Mesh>()
            .init_asset::<MToonMaterial>()
            .init_asset::<Paint>()
            .init_resource::<Writes>()
            .add_plugins(MeshLodPlugin { blocking })
            .add_systems(
                Last,
                (|mut writes: ResMut<Writes>, changed: Query<(), Changed<Mesh3d>>| {
                    writes.0 += changed.iter().count();
                })
                .after(work),
            );
        app.world_mut().spawn((
            GlobalTransform::default(),
            Projection::Perspective(PerspectiveProjection {
                fov: REFERENCE_FOV_DEG.to_radians(),
                ..default()
            }),
            Chase {
                yaw: 0.,
                distance: 5.,
            },
        ));
        app
    }

    fn body(app: &mut App, mesh: Mesh) -> (Entity, [Entity; 2], Handle<Mesh>) {
        let world = app.world_mut();
        let near = world.resource_mut::<Assets<Mesh>>().add(mesh);
        let root = world
            .spawn((
                GlobalTransform::default(),
                VrmHandle(Handle::default()),
                Initialized,
            ))
            .id();
        // A part and its ink hull draw one mesh.
        let part = world
            .spawn((
                Mesh3d(near.clone()),
                SkinnedMesh::default(),
                MeshMaterial3d::<MToonMaterial>::default(),
                ChildOf(root),
            ))
            .id();
        let hull = world
            .spawn((Mesh3d(near.clone()), SkinnedMesh::default(), ChildOf(part)))
            .id();
        (root, [part, hull], near)
    }

    fn stand(app: &mut App, root: Entity, m: f32) {
        let at = GlobalTransform::from_xyz(0., 0., -m);
        *app.world_mut().get_mut::<GlobalTransform>(root).unwrap() = at;
        for _ in 0..3 {
            app.update();
        }
    }

    fn shown(app: &App, entity: Entity) -> Handle<Mesh> {
        app.world().get::<Mesh3d>(entity).unwrap().0.clone()
    }

    /// A single float attribute gives the fixture an exact upload size.
    fn payload(bytes: u64) -> Mesh {
        assert!(bytes.is_multiple_of(4));
        Mesh::new(PrimitiveTopology::TriangleList, default())
            .with_inserted_attribute(SOFT, vec![0_f32; bytes as usize / 4])
    }

    fn stage_tiers(app: &mut App, near: &Handle<Mesh>, made: [Option<Mesh>; 2]) {
        let world = app.world_mut();
        world.resource_scope(|world, mut library: Mut<Library>| {
            let mesh = world.resource::<Assets<Mesh>>().get(near).unwrap();
            library.meet(near.id(), mesh, true);
            library.records.get_mut(&near.id()).unwrap().tiers = Tiers::Asked;
            library
                .completed
                .push_back((near.id(), Completed::Tiers(made)));
        });
    }

    #[test]
    fn uploads_stop_at_four_mib_and_an_oversized_pair_gets_its_own_frame() {
        let mut app = stage(false);
        let [skin, fill, next, large, last] = std::array::from_fn(|_| {
            app.world_mut()
                .resource_mut::<Assets<Mesh>>()
                .add(tube(2, 3, 0))
        });
        let source = tube(2, 3, 0);
        let mut ordered = source.clone();
        ordered.insert_indices(Indices::U32(vec![0, 1, 2]));
        let indices = ordered.get_index_buffer_bytes().unwrap().as_ptr();
        // 12 vertices (position, normal, UV, joints, weights, soft mask),
        // two morph targets and the replacement u32 indices.
        let skin_bytes = 12 * 60 + 24 * size_of::<MorphAttributes>() as u64 + 3 * 4;
        let mut library = app.world_mut().resource_mut::<Library>();
        library.meet(skin.id(), &source, true);
        library.completed.push_back((
            skin.id(),
            Completed::Order {
                source: source.indices().cloned(),
                ordered: Some(ordered),
            },
        ));
        let budget = MAX_UPLOAD_BYTES_PER_FRAME;
        assert_eq!(budget, 4 * 1024 * 1024);
        stage_tiers(&mut app, &fill, [Some(payload(budget - skin_bytes)), None]);
        // Even a four-byte underestimate would let this job through.
        stage_tiers(&mut app, &next, [Some(payload(4)), None]);
        stage_tiers(&mut app, &large, [Some(payload(budget)), Some(payload(4))]);
        stage_tiers(&mut app, &last, [Some(payload(4)), None]);
        app.update();
        let meshes = app.world().resource::<Assets<Mesh>>();
        assert_eq!(
            meshes
                .get(&skin)
                .unwrap()
                .get_index_buffer_bytes()
                .unwrap()
                .as_ptr(),
            indices
        );
        assert_eq!(meshes.len(), 6);
        assert_eq!(app.world().resource::<Library>().completed.len(), 3);
        app.update();
        assert_eq!(app.world().resource::<Assets<Mesh>>().len(), 7);
        assert_eq!(app.world().resource::<Library>().completed.len(), 2);
        app.update();
        assert_eq!(app.world().resource::<Assets<Mesh>>().len(), 9);
        assert_eq!(app.world().resource::<Library>().completed.len(), 1);
        app.update();
        assert_eq!(app.world().resource::<Assets<Mesh>>().len(), 10);
        assert!(app.world().resource::<Library>().completed.is_empty());
    }

    #[test]
    fn blocking_captures_finish_even_an_oversized_batch_immediately() {
        let mut app = stage(true);
        let sources: [_; MAX_COMPLETED_JOBS + 1] = std::array::from_fn(|_| {
            app.world_mut()
                .resource_mut::<Assets<Mesh>>()
                .add(payload(4))
        });
        let mut library = app.world_mut().resource_mut::<Library>();
        for (i, near) in sources.iter().enumerate() {
            library.meet(near.id(), &payload(4), true);
            let bytes = if i == 0 {
                MAX_UPLOAD_BYTES_PER_FRAME + 4
            } else {
                4
            };
            let task = AsyncComputeTaskPool::get()
                .spawn(async move { Some([Some(payload(bytes)), None]) });
            library.jobs.push((near.id(), Job::Tiers(task)));
        }
        app.update();
        let library = app.world().resource::<Library>();
        assert!(library.jobs.is_empty() && library.completed.is_empty());
        for near in &sources {
            assert_ne!(library.handle(near, Tier::Medium), near);
        }
    }

    #[test]
    fn running_jobs_reserve_slots_and_removal_purges_all_pending_work() {
        let mut app = stage(false);
        let sources: [_; MAX_COMPLETED_JOBS + 2] = std::array::from_fn(|_| {
            app.world_mut()
                .resource_mut::<Assets<Mesh>>()
                .add(payload(4))
        });
        for near in &sources[..MAX_COMPLETED_JOBS - 1] {
            stage_tiers(&mut app, near, [Some(payload(4)), None]);
        }
        let mut library = app.world_mut().resource_mut::<Library>();
        for near in &sources[MAX_COMPLETED_JOBS - 1..] {
            library.meet(near.id(), &payload(4), false);
        }
        app.update();
        // Only one slot was available when work started, even if its task
        // finished in the same frame.
        let library = app.world().resource::<Library>();
        assert_eq!(library.wishes.len(), 2);
        assert!(library.jobs.len() + library.completed.len() <= MAX_COMPLETED_JOBS);
        let dead = &sources[0];
        stage_tiers(&mut app, dead, [Some(payload(4)), None]);
        let mut library = app.world_mut().resource_mut::<Library>();
        library.wishes.push_back((dead.id(), Wish::Tiers));
        library.jobs.push((
            dead.id(),
            Job::Tiers(AsyncComputeTaskPool::get().spawn(std::future::pending())),
        ));
        app.world_mut()
            .resource_mut::<Assets<Mesh>>()
            .remove(dead.id());
        app.world_mut()
            .write_message(AssetEvent::Removed { id: dead.id() });
        let mut purge = IntoSystem::into_system(forget);
        purge.initialize(app.world_mut());
        purge.run((), app.world_mut()).unwrap();
        let library = app.world().resource::<Library>();
        assert!(!library.records.contains_key(&dead.id()));
        assert!(library.wishes.iter().all(|(id, _)| *id != dead.id()));
        assert!(library.jobs.iter().all(|(id, _)| *id != dead.id()));
        assert!(library.completed.is_empty());
        assert_eq!(library.wishes.len(), 2);
    }

    #[test]
    fn a_removed_source_cannot_publish_before_its_removal_event_arrives() {
        let mut app = stage(false);
        let world = app.world_mut();
        let source = world.resource_mut::<Assets<Mesh>>().add(payload(4));
        stage_tiers(&mut app, &source, [Some(payload(8)), Some(payload(4))]);
        let world = app.world_mut();
        world.resource_mut::<Assets<Mesh>>().remove(source.id());
        let mut work = IntoSystem::into_system(work);
        work.initialize(world);
        work.run((), world).unwrap();
        assert!(world.resource::<Assets<Mesh>>().is_empty());
        assert!(world.resource::<Library>().completed.is_empty());
    }

    #[test]
    fn late_garment_retries_a_delayed_asset_at_stationary_far_distance() {
        delayed_garment_at(40., 40., Tier::Far);
    }

    #[test]
    fn delayed_garment_preserves_far_at_33_m() {
        delayed_garment_at(40., 33., Tier::Far);
    }

    #[test]
    fn delayed_garment_preserves_medium_at_15_m() {
        delayed_garment_at(20., 15., Tier::Medium);
    }

    fn delayed_garment_at(start_m: f32, stationary_m: f32, tier: Tier) {
        let mut app = stage(true);
        let (root, [part, hull], near) = body(&mut app, tube(80, 48, 0));
        stand(&mut app, root, start_m);
        let coarse = shown(&app, part);
        assert_ne!(coarse, near);
        stand(&mut app, root, stationary_m);
        assert_eq!(shown(&app, part), coarse);
        assert_eq!(app.world().get::<Detail>(root).unwrap().shown, tier);

        let coat = app.world().resource::<Assets<Mesh>>().reserve_handle();
        let garment = app
            .world_mut()
            .spawn((Mesh3d(coat.clone()), SkinnedMesh::default(), ChildOf(root)))
            .id();
        let discarded = app
            .world_mut()
            .spawn((Mesh3d(coat.clone()), SkinnedMesh::default(), ChildOf(root)))
            .id();
        app.update();
        assert!(app.world().get::<AwaitingLodMesh>(discarded).is_some());
        app.world_mut().despawn(discarded);
        for _ in 0..2 {
            app.update();
            assert_eq!(shown(&app, part), coarse);
            assert_eq!(shown(&app, garment), coat);
            assert!(app.world().get::<AwaitingLodMesh>(garment).is_some());
        }
        app.world_mut()
            .resource_mut::<Assets<Mesh>>()
            .insert(coat.id(), tube(60, 48, 0))
            .unwrap();
        app.update();
        // Publication happens after switching. All parts wait together at Near.
        assert!(app.world().get::<AwaitingLodMesh>(garment).is_none());
        assert_eq!(shown(&app, part), near);
        assert_eq!(shown(&app, hull), near);
        assert_eq!(shown(&app, garment), coat);
        app.update();
        assert_eq!(shown(&app, part), coarse);
        assert_eq!(shown(&app, hull), coarse);
        assert_eq!(app.world().get::<Detail>(root).unwrap().shown, tier);
        let library = app.world().resource::<Library>();
        let Tiers::Ready(tiers) = &library.records[&coat.id()].tiers else {
            panic!("missing garment tiers");
        };
        assert_eq!(Some(shown(&app, garment)), tiers[tier as usize - 1]);
        assert_ne!(shown(&app, garment), coat);
        assert_eq!(app.world().get::<Detail>(root).unwrap().parts.len(), 3);
    }

    #[test]
    fn late_garment_and_hulls_never_split_a_group_across_upload_frames() {
        for (distance, tier) in [(20., Tier::Medium), (40., Tier::Far)] {
            let mut app = stage(false);
            let (root, [part, hull], near) = body(&mut app, payload(4));
            stage_tiers(&mut app, &near, [Some(payload(8)), Some(payload(4))]);
            stand(&mut app, root, distance);
            let coarse = shown(&app, part);
            assert_ne!(coarse, near);
            let attach = |app: &mut App, parent, handle| {
                app.world_mut()
                    .spawn((Mesh3d(handle), SkinnedMesh::default(), ChildOf(parent)))
                    .id()
            };
            let ready_hull = attach(&mut app, part, near.clone());
            let copied_hull = attach(&mut app, part, coarse.clone());
            app.update();
            let siblings = [part, hull, ready_hull, copied_hull];
            assert!(siblings.iter().all(|&e| shown(&app, e) == coarse));

            let [coat, trim] = std::array::from_fn(|_| {
                app.world_mut()
                    .resource_mut::<Assets<Mesh>>()
                    .add(payload(4))
            });
            let garment = attach(&mut app, root, coat.clone());
            let ink = attach(&mut app, garment, coat.clone());
            let edge = attach(&mut app, root, trim.clone());
            stage_tiers(
                &mut app,
                &coat,
                [
                    Some(payload(MAX_UPLOAD_BYTES_PER_FRAME - 4)),
                    Some(payload(4)),
                ],
            );
            stage_tiers(&mut app, &trim, [Some(payload(8)), Some(payload(4))]);
            for remaining in [1, 0] {
                app.update();
                assert_eq!(app.world().resource::<Library>().completed.len(), remaining);
                assert!(siblings.iter().all(|&e| shown(&app, e) == near));
                assert_eq!(shown(&app, garment), coat);
                assert_eq!(shown(&app, ink), coat);
                assert_eq!(shown(&app, edge), trim);
            }
            app.update();
            let library = app.world().resource::<Library>();
            assert!(siblings.iter().all(|&e| shown(&app, e) == coarse));
            for (e, source) in [(garment, &coat), (ink, &coat), (edge, &trim)] {
                assert_ne!(shown(&app, e), *source);
                assert_eq!(shown(&app, e), *library.handle(source, tier));
            }
            stand(&mut app, root, 5.);
            assert!(siblings.iter().all(|&e| shown(&app, e) == near));
        }
    }

    #[test]
    fn idle_work_crossings_and_completed_queue_wrap_do_not_allocate() {
        let mut app = stage(false);
        let (root, [part, hull], near) = body(&mut app, payload(4));
        stage_tiers(&mut app, &near, [Some(payload(8)), Some(payload(4))]);
        stand(&mut app, root, 5.);
        let world = app.world_mut();
        let mut switch = IntoSystem::into_system(switch);
        let mut work = IntoSystem::into_system(work);
        switch.initialize(world);
        work.initialize(world);
        switch.run((), world).unwrap();
        work.run((), world).unwrap();
        for (m, tier) in [
            (5., Tier::Near),
            (20., Tier::Medium),
            (40., Tier::Far),
            (5., Tier::Near),
        ] {
            *world.get_mut::<GlobalTransform>(root).unwrap() =
                GlobalTransform::from_xyz(0., 0., -m);
            assert_eq!(
                crate::heap::allocs(|| {
                    switch.run((), world).unwrap();
                    work.run((), world).unwrap();
                }),
                0
            );
            let expected = world.resource::<Library>().handle(&near, tier);
            for entity in [part, hull] {
                assert_eq!(&world.get::<Mesh3d>(entity).unwrap().0, expected);
            }
        }
        let queue = &mut world.resource_mut::<Library>().completed;
        assert_eq!(
            crate::heap::allocs(|| {
                for _ in 0..MAX_COMPLETED_JOBS {
                    queue.push_back((near.id(), Completed::Tiers([None, None])));
                }
                for _ in 0..4 * MAX_COMPLETED_JOBS {
                    let item = queue.pop_front().unwrap();
                    queue.push_back(item);
                }
            }),
            0
        );
    }

    #[test]
    fn a_body_and_its_hull_change_together_and_write_only_on_a_change() {
        let mut app = stage(true);
        let (root, [part, hull], near) = body(&mut app, tube(80, 48, 0));
        stand(&mut app, root, 5.);
        assert_eq!(
            [part, hull].map(|e| shown(&app, e)),
            [&near; 2].map(Clone::clone)
        );
        assert_eq!(app.world().resource::<Assets<Mesh>>().len(), 1);
        let mut counts = Vec::new();
        for m in [20., 40.] {
            stand(&mut app, root, m);
            let handle = shown(&app, part);
            assert_eq!(handle, shown(&app, hull));
            let meshes = app.world().resource::<Assets<Mesh>>();
            counts.push(triangles(meshes.get(&handle).unwrap()));
        }
        assert!(
            counts[0] > counts[1] && counts[0] < 80 * 48 * 2,
            "{counts:?}"
        );
        let before = app.world().resource::<Writes>().0;
        for m in [40., 33., 60.] {
            stand(&mut app, root, m);
        }
        assert_eq!(app.world().resource::<Writes>().0, before);
        stand(&mut app, root, 5.);
        assert_eq!(app.world().resource::<Writes>().0, before + 2);
        assert_eq!(
            [part, hull].map(|e| shown(&app, e)),
            [&near; 2].map(Clone::clone)
        );
    }

    /// The shader moves soft tissue from the baked weights of whichever mesh is
    /// drawn, so a tier that lost or changed them would freeze or tear.
    #[test]
    fn every_tier_moves_with_the_live_soft_tissue_offsets() {
        use crate::secondary::soft_tissue::{bake_by, shader_shift, vertex_attributes};
        let weights = |at: Vec3| std::array::from_fn(|r| (at.y * (r + 1) as f32 / 9.).min(1.));
        let mut source = tube(80, 48, 5);
        source.remove_attribute(SOFT);
        bake_by(&mut source, weights);
        let mut app = stage(true);
        let (root, [part, _], _) = body(&mut app, source.clone());
        let mut drawn = Vec::new();
        for m in [5., 20., 40.] {
            stand(&mut app, root, m);
            let handle = shown(&app, part);
            let meshes = app.world().resource::<Assets<Mesh>>();
            let mesh = meshes.get(&handle).unwrap();
            drawn.push(triangles(mesh));

            let layout = mesh.get_mesh_vertex_buffer_layout(&mut default());
            let read = vertex_attributes(&layout).unwrap().unwrap();
            let formats: Vec<_> = read.iter().map(|a| a.format).collect();
            use VertexFormat::{Unorm16x2, Unorm16x4};
            assert_eq!(formats, [Unorm16x4, Unorm16x4, Unorm16x2]);

            let rest = mesh.attribute(Mesh::ATTRIBUTE_POSITION).unwrap();
            for swing in [0.02, -0.05] {
                let live = std::array::from_fn(|r| Vec3::new(swing, 0., [swing, 0.][r % 2]));
                for (v, at) in rest.as_float3().unwrap().iter().enumerate() {
                    let pull = weights(Vec3::from(*at)).into_iter().zip(live);
                    let wanted: Vec3 = pull.map(|(w, offset)| w * offset).sum();
                    assert!(shader_shift(mesh, v, &live).distance(wanted) < 1e-5);
                }
            }
        }
        assert!(drawn[0] > drawn[1] && drawn[1] > drawn[2], "{drawn:?}");
    }

    #[test]
    fn background_building_shows_the_near_mesh_until_the_same_tiers_exist() {
        let sizes: [u32; MAX_JOBS + 2] = std::array::from_fn(|i| 60 + 4 * i as u32);
        let mut waiting = stage(true);
        let mut playing = stage(false);
        let crowds = [&mut waiting, &mut playing].map(|app| {
            sizes.map(|rows| {
                let made = body(app, tube(rows, 48, 0));
                let at = GlobalTransform::from_xyz(0., 0., -40.);
                *app.world_mut().get_mut::<GlobalTransform>(made.0).unwrap() = at;
                made
            })
        });
        for _ in 0..3 {
            waiting.update();
        }
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        loop {
            playing.update();
            let mut left = 0;
            for (_, [part, hull], near) in &crowds[1] {
                assert_eq!(shown(&playing, *part), shown(&playing, *hull));
                left += usize::from(shown(&playing, *part) == *near);
            }
            let library = playing.world().resource::<Library>();
            assert!(library.jobs.len() <= MAX_JOBS);
            assert!(library.jobs.len() + library.completed.len() <= MAX_COMPLETED_JOBS);
            if left == 0
                && library.jobs.is_empty()
                && library.wishes.is_empty()
                && library.completed.is_empty()
            {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "{left} bodies have no tiers"
            );
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        let mesh = |app: &App, handle: &Handle<Mesh>| {
            let meshes = app.world().resource::<Assets<Mesh>>();
            meshes.get(handle).unwrap().clone()
        };
        for (a, b) in crowds[0].iter().zip(&crowds[1]) {
            let near = mesh(&waiting, &a.2);
            let far = mesh(&waiting, &shown(&waiting, a.1[0]));
            assert!(near == mesh(&playing, &b.2), "near meshes differ");
            let other = mesh(&playing, &shown(&playing, b.1[0]));
            assert!(far == other, "far meshes differ");
            assert!(triangles(&far) < triangles(&near));
        }
    }

    #[test]
    fn a_swapped_near_mesh_is_kept() {
        let mut app = stage(true);
        let (root, [part, hull], _) = body(&mut app, tube(80, 48, 0));
        stand(&mut app, root, 5.);
        let posed = app
            .world_mut()
            .resource_mut::<Assets<Mesh>>()
            .add(tube(60, 48, 0));
        for entity in [part, hull] {
            app.world_mut().get_mut::<Mesh3d>(entity).unwrap().0 = posed.clone();
        }
        stand(&mut app, root, 40.);
        assert_ne!(shown(&app, part), posed);
        stand(&mut app, root, 5.);
        assert_eq!(
            [part, hull].map(|e| shown(&app, e)),
            [&posed; 2].map(Clone::clone)
        );
    }

    #[test]
    fn records_go_when_their_mesh_goes() {
        let mut app = stage(true);
        let (root, _, near) = body(&mut app, tube(80, 48, 0));
        stand(&mut app, root, 40.);
        assert_eq!(app.world().resource::<Library>().records.len(), 1);
        drop(near);
        app.world_mut().despawn(root);
        for _ in 0..4 {
            app.update();
        }
        assert!(app.world().resource::<Library>().records.is_empty());
        assert_eq!(app.world().resource::<Assets<Mesh>>().len(), 0);
    }

    #[test]
    fn a_dense_prop_gets_tiers_and_a_small_or_faded_one_does_not() {
        let mut app = stage(true);
        let prop = |app: &mut App, mesh: Mesh| {
            let world = app.world_mut();
            let mesh = world.resource_mut::<Assets<Mesh>>().add(mesh);
            let paint = MeshMaterial3d::<Paint>::default();
            let entity = world.spawn((GlobalTransform::default(), Mesh3d(mesh), paint));
            entity.id()
        };
        let dense = prop(&mut app, plain(tube(80, 48, 0)));
        let small = prop(&mut app, plain(tube(4, 6, 0)));
        let faded = prop(&mut app, plain(tube(80, 48, 0)));
        let range = VisibilityRange::abrupt(0., 90.);
        app.world_mut().entity_mut(faded).insert(range);
        app.update();
        let has = |app: &App, e| app.world().get::<Detail>(e).is_some();
        assert!(has(&app, dense) && !has(&app, small) && !has(&app, faded));
        let near = shown(&app, dense);
        stand(&mut app, dense, 40.);
        assert_ne!(shown(&app, dense), near);
    }

    /// A flat sheet of 3 mm cells whose one morph target twists its middle.
    /// Small triangles survive the twist. Wide ones can turn over.
    fn swirl(cells: u32) -> Mesh {
        const CELL_M: f32 = 0.003;
        const RADIUS_M: f32 = 0.06;
        const TWIST_RAD: f32 = 2.5;
        let middle = Vec2::splat(cells as f32 * CELL_M * 0.5);
        let (mut at, mut morph) = (Vec::new(), Vec::new());
        for y in 0..=cells {
            for x in 0..=cells {
                let p = Vec2::new(x as f32, y as f32) * CELL_M;
                at.push(p.extend(0.).to_array());
                let out = p - middle;
                let fall = (1. - out.length() / RADIUS_M).max(0.);
                let turned = Vec2::from_angle(TWIST_RAD * fall * fall).rotate(out);
                morph.push(MorphAttributes {
                    position: (turned - out).extend(0.),
                    ..default()
                });
            }
        }
        let mut corners = Vec::new();
        for y in 0..cells {
            for x in 0..cells {
                let a = y * (cells + 1) + x;
                let b = a + cells + 1;
                corners.extend([a, a + 1, b, a + 1, b + 1, b]);
            }
        }
        let mut mesh = Mesh::new(PrimitiveTopology::TriangleList, default())
            .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, at)
            .with_inserted_indices(Indices::U32(corners));
        mesh.set_morph_targets(morph);
        mesh
    }

    /// Triangle and target pairs where the target alone turns the triangle over.
    fn turned_over(mesh: &Mesh) -> usize {
        let Some(VertexAttributeValues::Float32x3(at)) = mesh.attribute(Mesh::ATTRIBUTE_POSITION)
        else {
            panic!("no positions")
        };
        let targets = morphs(mesh).unwrap();
        let corners = corners(mesh).unwrap();
        targets
            .chunks(at.len())
            .flat_map(|target| {
                corners.as_chunks::<3>().0.iter().filter(move |face| {
                    let normal = |weight: f32| {
                        let [a, b, c] = face.map(|v| {
                            let v = v as usize;
                            (Vec3::from(at[v]) + target[v].position * weight).as_dvec3()
                        });
                        (b - a).cross(c - a)
                    };
                    normal(1.).dot(normal(0.)) <= 0.
                })
            })
            .count()
    }

    #[test]
    fn tiers_add_no_triangle_that_a_morph_target_turns_over() {
        let source = swirl(48);
        assert_eq!(turned_over(&source), 0);
        let tiers = build_tiers(&source, false).unwrap();
        for tier in tiers.iter().flatten() {
            assert_subset(&source, tier);
            assert_eq!(turned_over(tier), 0);
        }
        // Holding the morphed shape still leaves room to simplify.
        let far = tiers[1].as_ref().or(tiers[0].as_ref()).unwrap();
        assert!(
            triangles(far) * 2 < triangles(&source),
            "{}",
            triangles(far)
        );
        assert_eq!(tiers, build_tiers(&source, false).unwrap());
    }

    /// The bundled avatar's primitives as Bevy meshes, with every attribute.
    fn avatar(file: &str) -> Vec<Mesh> {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../assets/avatars")
            .join(file);
        let model = Gltf::open(path).unwrap();
        let data = model.blob.as_deref().unwrap();
        let parts = model.meshes().flat_map(|m| m.primitives());
        parts.map(|part| primitive(&part, data)).collect()
    }

    fn primitive(part: &gltf::Primitive, data: &[u8]) -> Mesh {
        let reader = part.reader(|_| Some(data));
        let mut mesh = Mesh::new(PrimitiveTopology::TriangleList, default())
            .with_inserted_attribute(
                Mesh::ATTRIBUTE_POSITION,
                reader.read_positions().unwrap().collect::<Vec<_>>(),
            )
            .with_inserted_attribute(
                Mesh::ATTRIBUTE_NORMAL,
                reader.read_normals().unwrap().collect::<Vec<_>>(),
            )
            .with_inserted_attribute(
                Mesh::ATTRIBUTE_UV_0,
                reader
                    .read_tex_coords(0)
                    .unwrap()
                    .into_f32()
                    .collect::<Vec<_>>(),
            )
            .with_inserted_attribute(
                Mesh::ATTRIBUTE_JOINT_INDEX,
                VertexAttributeValues::Uint16x4(
                    reader.read_joints(0).unwrap().into_u16().collect(),
                ),
            )
            .with_inserted_attribute(
                Mesh::ATTRIBUTE_JOINT_WEIGHT,
                reader
                    .read_weights(0)
                    .unwrap()
                    .into_f32()
                    .collect::<Vec<_>>(),
            )
            .with_inserted_indices(match reader.read_indices().unwrap() {
                gltf::mesh::util::ReadIndices::U32(all) => Indices::U32(all.collect()),
                narrow => Indices::U16(narrow.into_u32().map(|i| i as u16).collect()),
            });
        let mut masks = 0;
        for (name, values) in part.attributes() {
            if let Semantic::Extras(name) = name {
                assert!(name.starts_with("SOFT_"), "{name}");
                let mask = MeshVertexAttribute::new("_SOFT", 7_100 + masks, VertexFormat::Float32);
                let values = accessor::Iter::<f32>::new(values, |_| Some(data)).unwrap();
                mesh.insert_attribute(mask, values.collect::<Vec<_>>());
                masks += 1;
            }
        }
        let count = mesh.count_vertices();
        let mut targets = Vec::new();
        for (position, normal, _) in reader.read_morph_targets() {
            let start = targets.len();
            targets.resize(start + count, MorphAttributes::default());
            for (to, p) in targets[start..].iter_mut().zip(position.unwrap()) {
                to.position = p.into();
            }
            for (to, n) in targets[start..]
                .iter_mut()
                .zip(normal.into_iter().flatten())
            {
                to.normal = n.into();
            }
        }
        if !targets.is_empty() {
            mesh.set_morph_targets(targets);
        }
        mesh
    }

    /// Checks one bundled avatar and prints the numbers that the evidence quotes.
    fn round_trip(file: &str) -> [usize; 3] {
        let meshes = avatar(file);
        let pool = std::thread::available_parallelism().map_or(1, usize::from);
        let next = std::sync::atomic::AtomicUsize::new(0);
        let rows = std::sync::Mutex::new(Vec::new());
        std::thread::scope(|scope| {
            for _ in 0..pool.min(8) {
                scope.spawn(|| {
                    while let Some(source) =
                        meshes.get(next.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
                    {
                        let row = check(source);
                        rows.lock().unwrap().push(row);
                    }
                });
            }
        });
        let rows = rows.into_inner().unwrap();
        assert_eq!(rows.len(), meshes.len());
        let sum = |i: usize| rows.iter().map(|r| r[i]).sum::<usize>();
        let [near, medium, far, before, after, used] = [0, 1, 2, 3, 4, 5].map(sum);
        println!(
            "{file}: triangles {near}/{medium}/{far}, ACMR {:.3} -> {:.3}, ATVR {:.3} -> {:.3}",
            before as f64 / near as f64,
            after as f64 / near as f64,
            before as f64 / used as f64,
            after as f64 / used as f64,
        );
        assert!(after < before);
        [near, medium, far]
    }

    /// Triangles per tier, misses before and after, and vertices drawn.
    fn check(source: &Mesh) -> [usize; 6] {
        let count = source.count_vertices();
        let shaded = |mesh: &Mesh| misses(&corners(mesh).unwrap(), count, REPORT_CACHE);
        let near = order_near(source);
        let near = near.as_ref().unwrap_or(source);
        for (id, values) in source.attributes() {
            assert_eq!(Some(values), near.attribute(id.id));
        }
        assert_eq!(morphs(source), morphs(near));
        assert_eq!(surface(source), surface(near));
        let tiers = build_tiers(near, false).unwrap_or_default();
        let mut counts = [triangles(source); 3];
        for (i, tier) in tiers.iter().enumerate() {
            counts[i + 1] = counts[i];
            if let Some(tier) = tier {
                assert_subset(source, tier);
                counts[i + 1] = triangles(tier);
            }
        }
        let used = corners(source).unwrap().into_iter().collect::<HashSet<_>>();
        let [a, b, c] = counts;
        [a, b, c, shaded(source), shaded(near), used.len()]
    }

    #[test]
    fn aster_survives_the_round_trip() {
        let [near, medium, far] = round_trip("traveler-layered.vrm");
        assert_eq!(near, 75_776);
        // Her far tier is 17.6% of the near mesh but just over half of the
        // medium one, because blended elbows let only the medium sleeve shrink.
        assert!(medium * 2 < near && far < medium, "{medium} {far}");
        assert!(far * 5 < near, "{far}");
    }

    #[test]
    fn yura_survives_the_round_trip() {
        let [near, medium, far] = round_trip("yura.vrm");
        assert_eq!(near, 867_696);
        assert!(medium * 2 < near && far * 2 < medium, "{medium} {far}");
    }

    /// One 1080p run over the same frames, with or without this module.
    struct Shot {
        frame_ms: Vec<f64>,
        draws: usize,
        triangles: usize,
        image: Image,
    }

    #[derive(Resource)]
    struct Captured(Image);

    const CROWD_NEAR_M: f32 = 6.;
    const CROWD_FAR_M: f32 = 61.2;
    const WARM_FRAMES: usize = 90;
    const TIMED_FRAMES: usize = 300;
    /// Channel step of 255 that counts as a changed pixel.
    const VISIBLE_STEP: u8 = 24;
    const MIN_BODY_PIXELS: usize = 10_000;
    const MAX_CHANGED_PERCENT: usize = 5;

    fn crowd(avatar: &str, bodies: usize, lod: bool) -> Shot {
        use bevy::{
            asset::io::AssetSourceBuilder,
            camera::RenderTarget,
            core_pipeline::{schedule::camera_driver, tonemapping::Tonemapping},
            diagnostic::DiagnosticsStore,
            render::{
                RenderApp, RenderPlugin,
                diagnostic::{DiagnosticsRecorder, RecordDiagnostics, RenderDiagnosticsPlugin},
                render_resource::{CommandEncoderDescriptor, TextureFormat, TextureUsages},
                renderer::{PendingCommandBuffers, RenderDevice, RenderGraph, RenderGraphSystems},
                settings::{Backends, WgpuSettings},
                view::screenshot::{Screenshot, ScreenshotCaptured},
            },
            time::TimeUpdateStrategy,
            window::ExitCondition,
            winit::WinitPlugin,
        };
        fn mark(world: &mut World, open: bool) {
            let device = world.resource::<RenderDevice>();
            let mut encoder = device.create_command_encoder(&CommandEncoderDescriptor::default());
            let recorder = world.resource::<DiagnosticsRecorder>();
            if open {
                recorder.begin_time_span(&mut encoder, "crowd".into());
            } else {
                recorder.end_time_span(&mut encoder);
            }
            let mut pending = world.resource_mut::<PendingCommandBuffers>();
            pending.push_encoder(encoder, "crowd");
        }
        let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/avatars");
        let folder = std::path::absolute(folder).unwrap();
        let mut app = App::new();
        app.register_asset_source(
            "public",
            AssetSourceBuilder::platform_default(folder.to_str().unwrap(), None),
        )
        .add_plugins((
            DefaultPlugins
                .build()
                .disable::<WinitPlugin>()
                .disable::<bevy::log::LogPlugin>()
                .set(crate::secondary::soft_tissue::gltf_plugin())
                .set(WindowPlugin {
                    primary_window: None,
                    exit_condition: ExitCondition::DontExit,
                    ..default()
                })
                .set(RenderPlugin {
                    render_creation: WgpuSettings {
                        backends: Some(Backends::VULKAN),
                        ..default()
                    }
                    .into(),
                    synchronous_pipeline_compilation: true,
                    ..default()
                }),
            bevy_vrm1::prelude::VrmPlugin,
            bevy_vrm1::prelude::VrmaPlugin,
            RenderDiagnosticsPlugin,
        ))
        .init_resource::<crate::scenery::RimLight>()
        .init_resource::<crate::silk::RenderStyleMode>()
        .insert_resource(TimeUpdateStrategy::ManualDuration(
            std::time::Duration::ZERO,
        ));
        crate::silk::register(&mut app);
        if lod {
            app.init_asset::<Paint>()
                .add_plugins(MeshLodPlugin { blocking: true });
        }
        app.sub_app_mut(RenderApp).add_systems(
            RenderGraph,
            (
                (|world: &mut World| mark(world, true)).before(camera_driver),
                (|world: &mut World| mark(world, false)).after(camera_driver),
            )
                .in_set(RenderGraphSystems::Render),
        );
        let world = app.world_mut();
        let mut target = Image::new_target_texture(1920, 1080, TextureFormat::Rgba8UnormSrgb, None);
        target.texture_descriptor.usage |= TextureUsages::COPY_SRC;
        let target = world.resource_mut::<Assets<Image>>().add(target);
        world.spawn((
            Camera3d::default(),
            RenderTarget::Image(target.clone().into()),
            Projection::Perspective(PerspectiveProjection {
                fov: REFERENCE_FOV_DEG.to_radians(),
                ..default()
            }),
            // Silk reads the view's fog. Without this its shader does not
            // compile and no body is drawn.
            DistanceFog {
                falloff: FogFalloff::Linear {
                    start: 100.,
                    end: 200.,
                },
                ..default()
            },
            Tonemapping::AgX,
            Msaa::Off,
            Transform::from_xyz(0., 3., 0.).looking_at(Vec3::new(0., 1., -14.), Vec3::Y),
            Chase {
                yaw: 0.,
                distance: 5.,
            },
        ));
        world.spawn((
            DirectionalLight {
                shadow_maps_enabled: true,
                ..default()
            },
            Transform::from_xyz(3., 6., 4.).looking_at(Vec3::ZERO, Vec3::Y),
        ));
        let vrm = world
            .resource::<AssetServer>()
            .load(format!("public://{avatar}"));
        for i in 0..bodies {
            // Rows fan out with distance, so every body stays in view.
            let part = i as f32 / (bodies - 1) as f32;
            let far = CROWD_NEAR_M.lerp(CROWD_FAR_M, part);
            let side = ((i * 5) % 9) as f32 / 4. - 1.;
            world.spawn((
                VrmHandle(vrm.clone()),
                crate::silk::Aster,
                Transform::from_xyz(side * far * 0.6, 0., -far),
            ));
        }
        app.finish();
        app.cleanup();
        let ready = |app: &mut App| {
            let world = app.world_mut();
            let mut roots = world.query_filtered::<(), (With<VrmHandle>, With<Initialized>)>();
            roots.iter(world).count() == bodies
        };
        let start = std::time::Instant::now();
        while !ready(&mut app) {
            app.update();
            assert!(start.elapsed().as_secs() < 60, "the crowd never loaded");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        for _ in 0..WARM_FRAMES {
            app.update();
        }
        let path = "render/crowd/elapsed_gpu";
        let mut frame_ms = Vec::new();
        let mut last = None;
        while frame_ms.len() < TIMED_FRAMES {
            app.update();
            let store = app.world().resource::<DiagnosticsStore>();
            let read = store.iter().find(|d| d.path().as_str() == path);
            if let Some(read) = read.and_then(|d| d.measurement())
                && last != Some(read.time)
            {
                last = Some(read.time);
                frame_ms.push(read.value);
            }
            assert!(start.elapsed().as_secs() < 120, "no GPU clock");
        }
        frame_ms.sort_by(f64::total_cmp);
        let world = app.world_mut();
        let mut drawn = world.query::<(&Mesh3d, &ViewVisibility)>();
        let meshes = world.resource::<Assets<Mesh>>();
        let counts: Vec<_> = drawn
            .iter(world)
            .filter(|(_, seen)| seen.get())
            .filter_map(|(mesh, _)| meshes.get(&mesh.0).map(triangles))
            .collect();
        world.spawn(Screenshot::image(target)).observe(
            |shot: On<ScreenshotCaptured>, mut commands: Commands| {
                commands.insert_resource(Captured(shot.image.clone()));
            },
        );
        while !app.world().contains_resource::<Captured>() {
            app.update();
            assert!(start.elapsed().as_secs() < 180, "no capture");
        }
        Shot {
            frame_ms,
            draws: counts.len(),
            triangles: counts.iter().sum(),
            image: app.world_mut().remove_resource::<Captured>().unwrap().0,
        }
    }

    /// Compares runs without, with, with and without tiers, so a drifting clock
    /// shows up as a gap between equal runs.
    fn compare(avatar: &str, bodies: usize) {
        let runs = [false, true, true, false].map(|lod| {
            let shot = crowd(avatar, bodies, lod);
            let rank = |pct: usize| shot.frame_ms[(shot.frame_ms.len() * pct).div_ceil(100) - 1];
            println!(
                "{avatar} x{bodies}, tiers {lod}: {} draws, {} triangles, GPU p50 {:.2} ms, p95 {:.2} ms",
                shot.draws,
                shot.triangles,
                rank(50),
                rank(95),
            );
            shot
        });
        let [plain, tiered, ..] = &runs;
        assert_eq!(plain.draws, tiered.draws);
        assert!(tiered.triangles * 2 < plain.triangles);
        let (a, b) = (&plain.image.data, &tiered.image.data);
        let (a, b) = (a.as_ref().unwrap(), b.as_ref().unwrap());
        assert_eq!(a.len(), b.len());
        let lit = a.chunks(4).filter(|p| *p != &a[..4]).count();
        let far = |(a, b): (&[u8], &[u8])| {
            let mut pairs = a.iter().zip(b);
            pairs.any(|(a, b)| a.abs_diff(*b) > VISIBLE_STEP)
        };
        let changed = a.chunks(4).zip(b.chunks(4)).filter(|&p| far(p)).count();
        println!("{changed} of {lit} body pixels differ by more than {VISIBLE_STEP} of 255");
        assert!(lit > MIN_BODY_PIXELS, "the bodies were not drawn");
        assert!(changed * 100 < lit * MAX_CHANGED_PERCENT);
    }

    // Run these alone with `--release -- --ignored --nocapture` for quotable
    // figures. A debug build or a busy GPU makes the times meaningless.
    #[test]
    #[ignore = "requires Vulkan and the bundled VRM"]
    fn hidden_aster_crowd_keeps_its_look_with_fewer_triangles() {
        compare("traveler-layered.vrm", 24);
    }

    #[test]
    #[ignore = "requires Vulkan and the bundled VRM"]
    fn hidden_yura_crowd_keeps_its_look_with_fewer_triangles() {
        compare("yura.vrm", 8);
    }
}
