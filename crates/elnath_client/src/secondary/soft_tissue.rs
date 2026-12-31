//! Nine damped regions on a skinned mesh that carries authored `_SOFT_*` masks.
//!
//! Each region is one damped spring at the weighted centre of its mask, solved at
//! 60 Hz in mesh bind space. Its drive passes a 15 ms lag first. The result moves the vertices before skinning, in
//! every pass. Nothing here reaches the simulation.
//!
//! A `Silk` part carries its weights as vertex attributes, baked once at load.
//! Its vertex shader adds the offsets, which all parts read from one small buffer.
//! Any other material draws a private copy of the mesh that the CPU moves.
//!
//! Layers near a mask follow it, whether they carry a mask or not. Each region has
//! one weight field in space, and every layer reads its weights from that field.
mod drive_filter;

use drive_filter::Tissue;

use super::{
    STEP_S,
    clock::{Anchor, Clock, basis},
    render,
};
use crate::{render_qa::percentile, silk::Silk};
use bevy::{
    gltf::GltfPlugin,
    mesh::{
        MeshVertexAttribute, MeshVertexBufferLayoutRef, VertexAttributeValues, VertexFormat,
        skinning::{SkinnedMesh, SkinnedMeshInverseBindposes},
    },
    prelude::*,
    render::{
        render_resource::{SpecializedMeshPipelineError, VertexAttribute},
        storage::ShaderBuffer,
    },
};
use bevy_vrm1::prelude::*;
use std::{collections::HashMap, f32::consts::TAU, time::Instant};

const REGIONS: usize = 9;
const GRAVITY_MPS2: f32 = 9.81;
/// Takeoff and landing change speed in one tick. Harder jolts add nothing.
const MAX_FELT_MPS2: f32 = 40.;
/// No gait, jump or dodge moves tissue this fast. A quicker sample is a pose pop.
const MAX_SPEED_MPS: f32 = 25.;
/// Ticks without drive after a pop, until the clock's filter has forgotten it.
const QUIET_TICKS: u8 = 9;
/// Upward pelvis acceleration where a landing starts and finishes flattening tissue.
const IMPACT_MPS2: (f32, f32) = (15., 45.);
/// Hip and knee bends that count as full flexion, as in `corrective`.
const FULL_HIP_RAD: f32 = 1.8;
const FULL_KNEE_RAD: f32 = 2.2;
/// Share of full flexion that leaves tissue alone. Standing and strolling stay under it.
const FLEX_FROM: f32 = 0.2;
/// Closer to equilibrium than this, a region stops exactly there.
const REST_M: f32 = 1e-6;
const REST_MPS: f32 = 1e-5;
/// Surface change worth drawing.
const VISIBLE_M: f32 = 5e-6;
/// Share of a surface limit that passes unchanged. The rest is approached smoothly.
const KNEE: f32 = 0.6;
/// This share of a mask's weights lies below its reference weight. A few high
/// vertices would otherwise set the scale for the whole region.
const MASK_REFERENCE: f32 = 0.95;
/// A fainter mask is noise and is not amplified to full travel.
const FAINT_MASK: f32 = 0.01;
/// Farther than this from every masked vertex, a layer stays put.
const REACH_M: f32 = 0.028;
/// Most of the space between two layers that one region may close. At 0.56 the
/// widest field, 14 mm of travel, fades out just inside `REACH_M`.
const CLOSING: f32 = 0.56;
/// Rounds the tip of the fade around each masked vertex.
const ROUND_M: f32 = 0.003;
/// Skin weight on arms, shins or the other leg where following starts and stops fading.
const FOREIGN: (f32, f32) = (0.25, 0.75);
/// A mesh with this much of its skin on the head is hair, face or headwear.
const HEAD_SHARE: f32 = 0.5;
/// Less travel than this is not worth a copy of a mesh.
const FOLLOW_MM: f32 = 0.25;
/// Camera distance where CPU-path soft tissue enters and leaves the far/medium
/// LOD hold, matching `mesh_lod`'s medium tier start (14 m) and 2 m hysteresis.
const LOD_FAR_M: f32 = 16.;
const LOD_NEAR_M: f32 = 14.;

fn far_tier(was_far: bool, distance_m: Option<f32>) -> bool {
    distance_m.is_some_and(|d| d >= if was_far { LOD_NEAR_M } else { LOD_FAR_M })
}

fn part_swapped_away(part: &Part, drawn: &Query<&Mesh3d>) -> bool {
    !part.entities.is_empty()
        && part
            .entities
            .iter()
            .all(|&e| drawn.get(e).is_ok_and(|m| m.0 != part.posed))
}

fn poses_still(from: &[Transform; FRAMES], to: &[Transform; FRAMES]) -> bool {
    let shift = super::cloth::STILL_SHIFT_M * to[PELVIS].scale.y.abs().max(0.01);
    let turn = super::cloth::STILL_TURN_RAD * super::cloth::STILL_TURN_RAD / 8.;
    from.iter().zip(to).all(|(a, b)| {
        a.translation.distance_squared(b.translation) <= shift * shift
            && 1. - a.rotation.dot(b.rotation).abs() <= turn
            && (a.scale - b.scale).abs().max_element() <= 1e-4
    })
}

#[derive(Clone, Copy, PartialEq)]
enum Bone {
    UpperChest,
    Chest,
    Spine,
    Hips,
    LeftThigh,
    RightThigh,
    LeftShin,
    RightShin,
}

impl Bone {
    fn entity(self, world: &World, owner: Entity) -> Option<Entity> {
        macro_rules! of {
            ($kind:ty) => {
                world.get::<$kind>(owner).map(|bone| bone.0)
            };
        }
        match self {
            Self::UpperChest => of!(UpperChestBoneEntity),
            Self::Chest => of!(ChestBoneEntity),
            Self::Spine => of!(SpineBoneEntity),
            Self::Hips => of!(HipsBoneEntity),
            Self::LeftThigh => of!(LeftUpperLegBoneEntity),
            Self::RightThigh => of!(RightUpperLegBoneEntity),
            Self::LeftShin => of!(LeftLowerLegBoneEntity),
            Self::RightShin => of!(RightLowerLegBoneEntity),
        }
    }
}

/// Axes are bind space: +X is the avatar's left, +Y up, +Z forward.
struct Spec {
    /// The first bone the skin uses drives the region.
    bones: &'static [Bone],
    hz: Vec3,
    damping: f32,
    /// Share of the anchor's acceleration that the tissue feels.
    gain: f32,
    /// Bound on the spring itself.
    limit_mm: f32,
    /// Hard bound on what a fully weighted vertex moves.
    surface_mm: f32,
    /// Bound on travel toward the other leg. The masks are about 6 mm apart there.
    midline_mm: Option<f32>,
    /// Offsets at full hip bend, full knee bend and full impact. X points outward.
    hip_mm: Vec3,
    knee_mm: Vec3,
    impact_mm: Vec3,
}

impl Spec {
    /// Spring travel to surface travel for a region on this `side`.
    fn surface(&self, travel: Vec3, side: f32) -> Vec3 {
        let cap = self.surface_mm * 1e-3;
        let (length, from) = (travel.length(), KNEE * cap);
        let mut out = travel;
        if length > from {
            let over = (length - from) / (cap - from);
            out *= (from + (cap - from) * over.tanh()) / length;
        }
        if let Some(mm) = self.midline_mm
            && out.x * side < 0.
        {
            let limit = mm * 1e-3;
            out.x = limit * (out.x / limit).tanh();
        }
        out
    }

    /// Weight lost at a distance from a masked vertex. It never falls faster than
    /// `CLOSING / surface`, so two points close at most that share of their gap.
    fn fade(&self, distance: f32) -> f32 {
        CLOSING / (self.surface_mm * 1e-3) * (distance.hypot(ROUND_M) - ROUND_M)
    }
}

const BREAST: Spec = Spec {
    bones: &[Bone::UpperChest, Bone::Chest, Bone::Spine],
    hz: Vec3::new(4.2, 3.4, 4.),
    damping: 0.42,
    gain: 0.24,
    limit_mm: 22.,
    surface_mm: 14.,
    midline_mm: None,
    hip_mm: Vec3::ZERO,
    knee_mm: Vec3::ZERO,
    impact_mm: Vec3::new(1.5, 0., -2.),
};
const GLUTE: Spec = Spec {
    bones: &[Bone::Hips],
    hz: Vec3::new(5., 4.2, 4.8),
    damping: 0.48,
    gain: 0.3,
    limit_mm: 18.,
    surface_mm: 12.,
    midline_mm: None,
    hip_mm: Vec3::new(1., -1.5, 3.),
    knee_mm: Vec3::ZERO,
    impact_mm: Vec3::new(2., 0., 1.5),
};
const fn inner(bones: &'static [Bone]) -> Spec {
    Spec {
        bones,
        hz: Vec3::new(6.2, 5.6, 6.),
        damping: 0.56,
        gain: 0.34,
        limit_mm: 13.5,
        surface_mm: 10.,
        midline_mm: Some(2.5),
        hip_mm: Vec3::new(1.5, 0., -1.5),
        knee_mm: Vec3::new(0., 1., 0.),
        impact_mm: Vec3::new(1., 0., 0.),
    }
}
const fn outer(bones: &'static [Bone]) -> Spec {
    Spec {
        bones,
        hz: Vec3::new(5.6, 5., 5.4),
        damping: 0.52,
        gain: 0.3,
        limit_mm: 15.,
        surface_mm: 10.,
        midline_mm: None,
        hip_mm: Vec3::new(3., 0., 0.),
        knee_mm: Vec3::new(0.5, 0., 1.),
        impact_mm: Vec3::new(2.5, 0., 0.),
    }
}
const BELLY: Spec = Spec {
    bones: &[Bone::Spine, Bone::Hips],
    hz: Vec3::new(4.8, 4., 4.4),
    damping: 0.5,
    gain: 0.28,
    limit_mm: 18.,
    surface_mm: 12.,
    midline_mm: None,
    hip_mm: Vec3::new(0., -1., 2.),
    knee_mm: Vec3::ZERO,
    impact_mm: Vec3::new(0., 0., 2.),
};

// Left before right, belly last.
const SPECS: [Spec; REGIONS] = [
    BREAST,
    BREAST,
    GLUTE,
    GLUTE,
    inner(&[Bone::LeftThigh]),
    inner(&[Bone::RightThigh]),
    outer(&[Bone::LeftThigh]),
    outer(&[Bone::RightThigh]),
    BELLY,
];
const BELLY_REGION: usize = 8;

const fn attribute(name: &'static str, index: u64, format: VertexFormat) -> MeshVertexAttribute {
    // Any value far from Bevy's own small identifiers will do.
    MeshVertexAttribute::new(name, 0x5f50_f7a1_3c00 + index, format)
}
const fn mask(name: &'static str, index: u64) -> MeshVertexAttribute {
    attribute(name, index, VertexFormat::Float32)
}
const MASKS: [MeshVertexAttribute; REGIONS] = [
    mask("_SOFT_BREAST_L", 0),
    mask("_SOFT_BREAST_R", 1),
    mask("_SOFT_GLUTE_L", 2),
    mask("_SOFT_GLUTE_R", 3),
    mask("_SOFT_THIGH_INNER_L", 4),
    mask("_SOFT_THIGH_INNER_R", 5),
    mask("_SOFT_THIGH_OUTER_L", 6),
    mask("_SOFT_THIGH_OUTER_R", 7),
    mask("_SOFT_BELLY", 8),
];

/// Final weights as the vertex shader reads them, one 16-bit lane per region. A
/// lane is off by at most 1/131070, which is 0.0001 mm at the widest travel.
const BAKED: [MeshVertexAttribute; 3] = [
    attribute("Soft_Weights_0", 16, VertexFormat::Unorm16x4),
    attribute("Soft_Weights_1", 17, VertexFormat::Unorm16x4),
    // The second lane is padding.
    attribute("Soft_Weights_2", 18, VertexFormat::Unorm16x2),
];
/// First shader location of `BAKED` in silk.wesl. Bevy uses the ones below it.
const FIRST_LOCATION: u32 = 8;

fn bake(mesh: &mut Mesh, vertices: &[Vertex]) {
    let mut lanes = vec![[0_u16; 12]; mesh.count_vertices()];
    for v in vertices {
        if let Some(lanes) = lanes.get_mut(v.index) {
            for (lane, w) in lanes.iter_mut().zip(v.weights) {
                *lane = (w * f32::from(u16::MAX)).round() as u16;
            }
        }
    }
    let four = |at: usize| {
        let four = lanes.iter().map(|l| std::array::from_fn(|i| l[at + i]));
        VertexAttributeValues::Unorm16x4(four.collect())
    };
    let last = lanes.iter().map(|l| [l[8], 0]).collect();
    mesh.insert_attribute(BAKED[0], four(0));
    mesh.insert_attribute(BAKED[1], four(4));
    mesh.insert_attribute(BAKED[2], VertexAttributeValues::Unorm16x2(last));
}

/// Bakes weights chosen by rest position, for tests of code that copies meshes.
#[cfg(test)]
pub(crate) fn bake_by(mesh: &mut Mesh, weights: impl Fn(Vec3) -> [f32; REGIONS]) {
    let rest = mesh.attribute(Mesh::ATTRIBUTE_POSITION);
    let rest = rest.and_then(VertexAttributeValues::as_float3).unwrap();
    let vertex = |(index, &at): (usize, &[f32; 3])| Vertex {
        index,
        rest: at.into(),
        weights: weights(at.into()),
    };
    let vertices: Vec<_> = rest.iter().enumerate().map(vertex).collect();
    bake(mesh, &vertices);
}

/// What the vertex shader computes from the baked attributes.
#[cfg(test)]
pub(crate) fn shader_shift(mesh: &Mesh, vertex: usize, offsets: &Offsets) -> Vec3 {
    let lanes = BAKED.map(|a| mesh.attribute(a).unwrap());
    let four = |values: &VertexAttributeValues| match values {
        VertexAttributeValues::Unorm16x4(v) => v[vertex],
        VertexAttributeValues::Unorm16x2(v) => [v[vertex][0], v[vertex][1], 0, 0],
        _ => panic!("unexpected format"),
    };
    lanes
        .into_iter()
        .flat_map(four)
        .zip(offsets)
        .map(|(lane, offset)| f32::from(lane) / 65535. * *offset)
        .sum()
}

/// Where the vertex shader finds the baked weights, on a mesh that has them.
pub(crate) fn vertex_attributes(
    layout: &MeshVertexBufferLayoutRef,
) -> Result<Option<Vec<VertexAttribute>>, SpecializedMeshPipelineError> {
    if !layout.0.contains(BAKED[0]) {
        return Ok(None);
    }
    let [a, b, c] = BAKED;
    let layout = layout.0.get_layout(&[
        a.at_shader_location(FIRST_LOCATION),
        b.at_shader_location(FIRST_LOCATION + 1),
        c.at_shader_location(FIRST_LOCATION + 2),
    ])?;
    Ok(Some(layout.attributes))
}

type Offsets = [Vec3; REGIONS];

/// Offsets of a body at rest, in the layout of `soft` in silk.wesl.
pub(crate) fn still() -> ShaderBuffer {
    ShaderBuffer::from(vec![Vec4::ZERO; REGIONS])
}

/// The glTF reader strips the leading underscore before Bevy looks a name up.
fn gltf_name(mask: &MeshVertexAttribute) -> &'static str {
    mask.name.trim_start_matches('_')
}

/// Bevy's glTF plugin, taught to load the nine masks.
pub(crate) fn gltf_plugin() -> GltfPlugin {
    MASKS.into_iter().fold(GltfPlugin::default(), |plugin, m| {
        plugin.add_custom_vertex_attribute(gltf_name(&m), m)
    })
}

/// +1 on the avatar's left, -1 on the right, 0 on the midline.
fn side(region: usize) -> f32 {
    match region {
        BELLY_REGION => 0.,
        r if r.is_multiple_of(2) => 1.,
        _ => -1.,
    }
}

fn smoothstep(from: f32, to: f32, x: f32) -> f32 {
    let t = ((x - from) / (to - from)).clamp(0., 1.);
    t * t * (3. - 2. * t)
}

// Poses are the nine region centres, then these limbs.
const PELVIS: usize = REGIONS;
const THIGH: usize = REGIONS + 1;
const SHIN: usize = REGIONS + 3;
const FRAMES: usize = REGIONS + 5;
const LIMBS: [Bone; FRAMES - REGIONS] = [
    Bone::Hips,
    Bone::LeftThigh,
    Bone::RightThigh,
    Bone::LeftShin,
    Bone::RightShin,
];

#[derive(Clone, Copy, Default)]
struct Node {
    offset: Vec3,
    rate: Vec3,
    previous: Vec3,
}

impl Node {
    /// Advance by `dt_s`, normally one 60 Hz step and longer after a hitch.
    /// `felt` is acceleration in bind axes and is zero at rest. Input or a result
    /// that is not finite leaves the node as it was and returns false.
    fn step(&mut self, spec: &Spec, felt: Vec3, bias: Vec3, dt_s: f32) -> bool {
        // `clamp_length_max` can turn an infinite drive into a finite one.
        if !felt.is_finite() || !bias.is_finite() || !dt_s.is_finite() {
            return false;
        }
        let before = *self;
        self.previous = self.offset;
        let limit = spec.limit_mm * 1e-3;
        let omega = spec.hz * TAU;
        let rest = (bias + felt * spec.gain / (omega * omega)).clamp_length_max(limit);
        // Exact for a constant drive over any step, so no frequency can blow up
        // and a long step lands on the equilibrium.
        let decay = spec.damping * omega;
        let ring = omega * (1. - spec.damping * spec.damping).sqrt();
        let fade = (-decay * dt_s).map(f32::exp);
        let (sin, cos) = ((ring * dt_s).map(f32::sin), (ring * dt_s).map(f32::cos));
        let from = self.offset - rest;
        let offset = rest + fade * (from * cos + (self.rate + decay * from) / ring * sin);
        self.rate =
            fade * (self.rate * cos - (decay * self.rate + omega * omega * from) / ring * sin);
        self.offset = offset.clamp_length_max(limit);
        if self.offset != offset {
            // Keep sliding along the limit but stop pushing through it.
            let out = self.offset.normalize_or_zero();
            self.rate -= out * self.rate.dot(out).max(0.);
        }
        if self.offset.distance(rest) < REST_M && self.rate.length() < REST_MPS {
            self.offset = if rest.length() < REST_M {
                Vec3::ZERO
            } else {
                rest
            };
            self.rate = Vec3::ZERO;
        }
        let finite = self.offset.is_finite() && self.rate.is_finite();
        if !finite {
            *self = before;
        }
        finite
    }
}

/// Apparent gravity in bind axes, less its value for an upright body at rest.
/// `gain` scales the linear part. `None` marks a pop that no motion explains.
fn felt(a: &Anchor, gain: f32) -> Option<Vec3> {
    let down = Vec3::NEG_Y * GRAVITY_MPS2;
    let inward = a.pose.rotation.inverse();
    let felt = inward * down - down - inward * a.acceleration * gain / a.pose.scale.y.abs();
    (felt.is_finite() && a.velocity.length() <= MAX_SPEED_MPS)
        .then(|| felt.clamp_length_max(MAX_FELT_MPS2))
}

/// Where bent joints and a landing press each region, in metres.
fn compression(anchors: &[Anchor], gain: f32) -> [Vec3; REGIONS] {
    let bend = |parent: usize, child: usize| {
        let q = anchors[parent].pose.rotation.inverse() * anchors[child].pose.rotation;
        (if q.w < 0. { -q } else { q }).to_scaled_axis().x
    };
    let hips =
        [0, 1].map(|leg| smoothstep(FLEX_FROM, 1., -bend(PELVIS, THIGH + leg) / FULL_HIP_RAD));
    let knees =
        [0, 1].map(|leg| smoothstep(FLEX_FROM, 1., bend(THIGH + leg, SHIN + leg) / FULL_KNEE_RAD));
    let jolt = anchors[PELVIS].acceleration.y * gain;
    let impact = smoothstep(IMPACT_MPS2.0, IMPACT_MPS2.1, jolt);
    std::array::from_fn(|r| {
        let spec = &SPECS[r];
        let (hip, knee) = if r == BELLY_REGION {
            ((hips[0] + hips[1]) / 2., (knees[0] + knees[1]) / 2.)
        } else {
            (hips[r % 2], knees[r % 2])
        };
        let mm = spec.hip_mm * hip + spec.knee_mm * knee + spec.impact_mm * impact;
        let bias = mm * Vec3::new(side(r), 1., 1.) * 1e-3;
        if bias.is_finite() { bias } else { Vec3::ZERO }
    })
}

/// Felt acceleration and rest shift per region.
type Drive = [(Vec3, Vec3); REGIONS];

/// `gain` scales linear acceleration: one for a normal sample, more for the mean
/// over a longer one, and zero for the pose alone.
fn drive(anchors: &[Anchor], gain: f32) -> Option<Drive> {
    let mut out = compression(anchors, gain).map(|bias| (Vec3::ZERO, bias));
    for (out, anchor) in out.iter_mut().zip(anchors) {
        out.0 = felt(anchor, gain)?;
    }
    Some(out)
}

#[derive(Default)]
struct Solver {
    clock: Clock,
    tissue: Tissue,
    /// The clock samples at 120 Hz. Every second sample is a solver tick.
    odd: bool,
    /// The sample between two ticks. A 60 Hz display feeds the clock one
    /// acceleration spike per tick, always on the same sample. Without the mean of
    /// both, travel would depend on the display rate.
    between: Option<Drive>,
    quiet: u8,
    rejected: u32,
}

impl Solver {
    fn settled(&self) -> bool {
        self.quiet == 0 && !self.odd && self.between.is_none() && self.tissue.settled()
    }

    /// Offsets to draw at `now`, in bind-space metres.
    #[cfg(test)]
    fn advance(&mut self, now: f64, poses: Vec<Transform>) -> [Vec3; REGIONS] {
        let mut scratch = Vec::new();
        self.advance_slice(now, &poses, &mut scratch)
    }

    /// Zero-allocation step reusing `scratch` and `self.clock`'s buffers.
    fn advance_slice(
        &mut self,
        now: f64,
        poses: &[Transform],
        scratch: &mut Vec<f32>,
    ) -> [Vec3; REGIONS] {
        let Self {
            clock,
            tissue,
            odd,
            between,
            quiet,
            rejected,
        } = self;
        let mut dropped_s = clock.dropped_s(now) as f32;
        // The pose to coast on after a hitch, and for how long.
        let mut coast = (Drive::default(), 0.);
        let batch = clock.advance_into(now, None, poses, scratch, |anchors| {
            // A hitch's first sample averages its jolt over all the time it spans.
            // Give the jolt back its one 120 Hz sample, then let the dropped time
            // pass without it. A jolt already pending gets no extra time either.
            let hitch_s = std::mem::take(&mut dropped_s);
            let sample = drive(anchors, 1. + 2. * hitch_s / STEP_S);
            if hitch_s > 0. {
                coast = (drive(anchors, 0.).unwrap_or_default(), hitch_s);
            }
            *odd = !*odd;
            if *odd {
                *between = sample;
                return;
            }
            let pair = between.take().zip(sample);
            let popped = pair.is_none();
            if popped {
                *quiet = QUIET_TICKS;
                *rejected += 1;
                tissue.forget();
            }
            let calm = *quiet > 0;
            *quiet = quiet.saturating_sub(1);
            let (a, b) = pair.filter(|_| !calm).unwrap_or_default();
            let pair: Drive =
                std::array::from_fn(|r| (a[r].0.midpoint(b[r].0), a[r].1.midpoint(b[r].1)));
            tissue.tick(&pair, STEP_S);
            let (rest, coast_s) = std::mem::take(&mut coast);
            if coast_s > 0. {
                if !popped {
                    *quiet = quiet.saturating_sub((coast_s / STEP_S) as u8);
                }
                let rest = if *quiet > 0 { default() } else { rest };
                tissue.coast(&rest, coast_s);
            }
        });
        match batch {
            Some(batch) if batch.reset.is_none() => tissue
                .nodes
                .map(|n| n.previous.lerp(n.offset, clock.display())),
            // The first pose, a seek, a teleport or a broken pose starts from rest.
            _ => {
                tissue.reset();
                *odd = false;
                *between = None;
                *quiet = 0;
                default()
            }
        }
    }
}

#[derive(Clone)]
struct Vertex {
    index: usize,
    rest: Vec3,
    weights: [f32; REGIONS],
}

impl Vertex {
    fn shift(&self, offsets: &[Vec3; REGIONS]) -> Vec3 {
        self.weights
            .iter()
            .zip(offsets)
            .fold(Vec3::ZERO, |sum, (&w, &d)| sum + w * d)
    }

    /// Overlapping regions share a vertex. They never add up to more than one.
    fn share(&mut self) {
        let sum: f32 = self.weights.iter().sum();
        if sum > 1. {
            self.weights = self.weights.map(|w| w / sum);
        }
    }

    /// Farthest this vertex can move, in millimetres.
    fn reach_mm(&self) -> f32 {
        self.weights
            .iter()
            .zip(&SPECS)
            .map(|(w, s)| w * s.surface_mm)
            .sum()
    }
}

/// Vertices with any mask weight, as authored.
fn authored(mesh: &Mesh) -> Vec<Vertex> {
    let masks = MASKS.map(|m| match mesh.try_attribute(m) {
        Ok(VertexAttributeValues::Float32(values)) => Some(values),
        _ => None,
    });
    if masks.iter().all(Option::is_none) {
        return Vec::new();
    }
    positions(mesh)
        .unwrap_or_default()
        .iter()
        .enumerate()
        .filter_map(|(index, &rest)| {
            let weights = masks.map(|m| {
                m.and_then(|m| m.get(index))
                    .filter(|w| w.is_finite())
                    .map_or(0., |w| w.clamp(0., 1.))
            });
            weights.iter().any(|&w| w > 0.).then_some(Vertex {
                index,
                rest: rest.into(),
                weights,
            })
        })
        .collect()
}

fn positions(mesh: &Mesh) -> Option<&[[f32; 3]]> {
    mesh.try_attribute(Mesh::ATTRIBUTE_POSITION)
        .ok()?
        .as_float3()
}

/// Rescale every region to a peak of one. An exporter that knows nothing of moving
/// garments keeps weights low enough to fit under the next layer, which hides the
/// motion. Left and right share one scale.
fn normalize(parts: &mut [Vec<Vertex>]) {
    let soften = |x: f32| x / (1. + x.powi(4)).powf(0.25);
    for pair in [&[0, 1][..], &[2, 3], &[4, 5], &[6, 7], &[BELLY_REGION]] {
        let mut all: Vec<f32> = parts
            .iter()
            .flatten()
            .flat_map(|v| pair.iter().map(|&r| v.weights[r]))
            .filter(|&w| w > 0.)
            .collect();
        all.sort_by(f32::total_cmp);
        let Some(&peak) = all.last() else {
            continue;
        };
        let at = (all.len() as f32 * MASK_REFERENCE) as usize;
        let reference = all[at.min(all.len() - 1)].max(FAINT_MASK);
        // Below the faint limit the peak stays under one.
        let top = soften(peak.max(FAINT_MASK) / reference);
        for v in parts.iter_mut().flatten() {
            for &r in pair {
                v.weights[r] = soften(v.weights[r] / reference) / top;
            }
        }
    }
}

#[derive(Default)]
struct Cell {
    low: Vec3,
    high: Vec3,
    peak: f32,
    points: Vec<(Vec3, f32)>,
}

/// One region's weight anywhere in bind space, hashed into cells of `REACH_M`.
struct Field {
    spec: &'static Spec,
    low: Vec3,
    high: Vec3,
    cells: HashMap<IVec3, Cell>,
}

fn cell(p: Vec3) -> IVec3 {
    (p / REACH_M).floor().as_ivec3()
}

impl Field {
    fn new(region: usize, parts: &[Vec<Vertex>]) -> Self {
        let mut cells: HashMap<IVec3, Cell> = HashMap::new();
        let (mut low, mut high) = (Vec3::INFINITY, Vec3::NEG_INFINITY);
        for v in parts.iter().flatten() {
            let w = v.weights[region];
            if w <= 0. {
                continue;
            }
            let c = cells.entry(cell(v.rest)).or_insert(Cell {
                low: v.rest,
                high: v.rest,
                ..default()
            });
            (c.low, c.high) = (c.low.min(v.rest), c.high.max(v.rest));
            c.peak = c.peak.max(w);
            c.points.push((v.rest, w));
            (low, high) = (low.min(v.rest), high.max(v.rest));
        }
        Self {
            spec: &SPECS[region],
            low: low - REACH_M,
            high: high + REACH_M,
            cells,
        }
    }

    /// The strongest masked vertex in reach after its fade. Taking the strongest
    /// instead of the nearest keeps the fade's slope limit across every layer.
    fn at(&self, p: Vec3) -> f32 {
        if p.cmplt(self.low).any() || p.cmpgt(self.high).any() {
            return 0.;
        }
        let (home, mut best) = (cell(p), 0_f32);
        // The home cell first. It usually rules out the others.
        for i in 0..27 {
            let i = (i + 13) % 27;
            let next = home + IVec3::new(i % 3, i / 3 % 3, i / 9) - IVec3::ONE;
            let Some(c) = self.cells.get(&next) else {
                continue;
            };
            let nearest = p.distance(p.clamp(c.low, c.high));
            if nearest > REACH_M || c.peak - self.spec.fade(nearest) <= best {
                continue;
            }
            for &(q, w) in &c.points {
                let d = p.distance(q);
                if w > best && d <= REACH_M {
                    best = best.max(w - self.spec.fade(d));
                }
            }
        }
        best
    }
}

/// What a joint carries, by the nearest humanoid bone above it.
#[derive(Clone, Copy, PartialEq)]
enum Carrier {
    Torso,
    Leg(usize),
    /// Arms and shins. They only come near a mask in the bind pose.
    Limb,
    Head,
}

fn carriers(world: &World, owner: Entity, joints: &[Entity]) -> Vec<Carrier> {
    let mut bones: Vec<(Entity, Carrier)> = Vec::new();
    macro_rules! mark {
        ($carrier:expr, $($kind:ty),+) => {
            $(bones.extend(world.get::<$kind>(owner).map(|bone| (bone.0, $carrier)));)+
        };
    }
    mark!(
        Carrier::Torso,
        HipsBoneEntity,
        SpineBoneEntity,
        ChestBoneEntity
    );
    mark!(Carrier::Torso, UpperChestBoneEntity, NeckBoneEntity);
    mark!(Carrier::Leg(0), LeftUpperLegBoneEntity);
    mark!(Carrier::Leg(1), RightUpperLegBoneEntity);
    mark!(
        Carrier::Limb,
        LeftLowerLegBoneEntity,
        RightLowerLegBoneEntity
    );
    mark!(
        Carrier::Limb,
        LeftUpperArmBoneEntity,
        RightUpperArmBoneEntity
    );
    mark!(Carrier::Head, HeadBoneEntity);
    joints
        .iter()
        .map(|&joint| {
            let mut at = joint;
            loop {
                if let Some((_, carrier)) = bones.iter().find(|(e, _)| *e == at) {
                    return *carrier;
                }
                match world.get::<ChildOf>(at) {
                    Some(up) => at = up.parent(),
                    // Nothing ties this joint to the body, so leave it alone.
                    None => return Carrier::Limb,
                }
            }
        })
        .collect()
}

/// Skin weight per carrier.
#[derive(Clone, Copy, Default)]
struct Shares {
    head: f32,
    limb: f32,
    legs: [f32; 2],
}

impl Shares {
    /// How much of a region's field this vertex takes on.
    fn gate(&self, region: usize) -> f32 {
        let clear = |share| 1. - smoothstep(FOREIGN.0, FOREIGN.1, share);
        let other_leg = match region {
            2..BELLY_REGION => self.legs[1 - region % 2],
            _ => 0.,
        };
        clear(self.head + self.limb) * clear(other_leg)
    }
}

/// `None` unless every vertex has a joint and a weight.
fn shares(mesh: &Mesh, carriers: &[Carrier]) -> Option<Vec<Shares>> {
    let Ok(VertexAttributeValues::Uint16x4(joints)) =
        mesh.try_attribute(Mesh::ATTRIBUTE_JOINT_INDEX)
    else {
        return None;
    };
    let Ok(VertexAttributeValues::Float32x4(weights)) =
        mesh.try_attribute(Mesh::ATTRIBUTE_JOINT_WEIGHT)
    else {
        return None;
    };
    let count = positions(mesh)?.len();
    if joints.len() != count || weights.len() != count {
        return None;
    }
    let of = |(joints, weights): (&[u16; 4], &[f32; 4])| {
        let total: f32 = weights.iter().sum();
        let mut out = Shares::default();
        for (&j, &w) in joints.iter().zip(weights) {
            let w = if total > 0. { w / total } else { 0. };
            match carriers.get(j as usize) {
                Some(Carrier::Torso) => {}
                Some(Carrier::Leg(leg)) => out.legs[*leg] += w,
                Some(Carrier::Head) => out.head += w,
                Some(Carrier::Limb) | None => out.limb += w,
            }
        }
        out
    };
    Some(joints.iter().zip(weights).map(of).collect())
}

/// Weights for every vertex that the fields reach. A masked mesh passes its own
/// vertices and keeps at least their weight, so its inner layers follow as well.
fn follow(mesh: &Mesh, shares: &[Shares], fields: &[Field], own: Vec<Vertex>) -> Vec<Vertex> {
    let mut own = own.into_iter().peekable();
    positions(mesh)
        .unwrap_or_default()
        .iter()
        .enumerate()
        .filter_map(|(index, &rest)| {
            let mut v = own.next_if(|v| v.index == index).unwrap_or(Vertex {
                index,
                rest: rest.into(),
                weights: default(),
            });
            if v.rest.is_finite() {
                for (r, w) in v.weights.iter_mut().enumerate() {
                    let gate = shares[index].gate(r);
                    if gate > 0. {
                        *w = w.max(gate * fields[r].at(v.rest));
                    }
                }
            }
            v.share();
            v.weights.iter().any(|&w| w > 0.).then_some(v)
        })
        .collect()
}

/// Returns the farthest that any vertex moved, in metres.
fn write(mesh: &mut Mesh, vertices: &[Vertex], offsets: &[Vec3; REGIONS]) -> f32 {
    let mut peak = 0_f32;
    if let Ok(VertexAttributeValues::Float32x3(positions)) =
        mesh.try_attribute_mut(Mesh::ATTRIBUTE_POSITION)
    {
        for v in vertices {
            if let Some(p) = positions.get_mut(v.index) {
                let shift = v.shift(offsets);
                peak = peak.max(shift.length_squared());
                *p = (v.rest + shift).to_array();
            }
        }
    }
    peak.sqrt()
}

/// Whether `target` differs visibly from what is `shown`. Rest is always reached
/// exactly.
fn stale(target: &Offsets, shown: &Offsets, weight: &[f32; REGIONS]) -> bool {
    let moved: f32 = (0..REGIONS)
        .map(|r| target[r].distance(shown[r]) * weight[r])
        .sum();
    moved >= VISIBLE_M || (moved > 0. && *target == [Vec3::ZERO; REGIONS])
}

struct Part {
    name: String,
    /// It has its own mask. Other parts follow it.
    masked: bool,
    /// The drawn part and its ink hull share one mesh.
    entities: Vec<Entity>,
    source: Handle<Mesh>,
    posed: Handle<Mesh>,
    /// The vertex shader moves it, so its mesh never changes.
    gpu: bool,
    /// Moving vertices and the farthest that one of them can move.
    count: usize,
    reach_mm: f32,
    /// Needed on the CPU path, and in the QA modes on both. Otherwise empty.
    vertices: Vec<Vertex>,
    /// Largest weight per region.
    weight: [f32; REGIONS],
    /// Offsets in the mesh itself.
    shown: Offsets,
    /// Whether this CPU-path part was far/LOD-gated on the previous frame.
    far_gated: bool,
    peak_m: f32,
}

/// The offsets that all parts on the GPU path read.
struct Shared {
    buffer: Handle<ShaderBuffer>,
    weight: [f32; REGIONS],
    shown: Offsets,
}

/// Replaces the solver's offsets while render QA compares the two paths.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum Held {
    Gpu,
    /// The CPU moves every mesh and the shader adds nothing.
    Cpu,
}

/// Every region at its surface limit, in a different direction from its neighbours.
fn extreme() -> Offsets {
    std::array::from_fn(|r| {
        let toward = Vec3::new(side(r) + 0.3, 0.6 - 0.15 * r as f32, 1.);
        SPECS[r].surface(toward.normalize(), side(r))
    })
}

fn peaks<'a>(vertices: impl IntoIterator<Item = &'a Vertex>) -> [f32; REGIONS] {
    let mut peak = [0_f32; REGIONS];
    for v in vertices {
        for (peak, &w) in peak.iter_mut().zip(&v.weights) {
            *peak = peak.max(w);
        }
    }
    peak
}

/// Neighbouring layers at most this far apart are checked in motion QA.
const LAYER_M: f32 = 0.01;
/// Closer than this, two vertices are one surface.
const TOUCH_M: f32 = 1e-4;

/// Rest gap between a moving vertex and the nearest one on another layer.
struct Pair {
    gap: Vec3,
    /// Weight difference across the gap.
    slip: Vertex,
}

/// Measures the drawn space between layers. Only motion QA pays for it.
#[derive(Default)]
struct Layers {
    pairs: Vec<Pair>,
    crossed: usize,
    /// Smallest share of a rest gap still open in any drawn frame.
    least_open: f32,
}

impl Layers {
    /// Each part is its mesh, its moving vertices and its skin shares.
    fn new(parts: &[(&Mesh, &[Vertex], &[Shares])]) -> Self {
        let grid = |p: Vec3| (p / LAYER_M).floor().as_ivec3();
        let mut all: HashMap<IVec3, Vec<(usize, Vertex)>> = HashMap::new();
        for (part, (mesh, moving, shares)) in parts.iter().enumerate() {
            let mut moving = moving.iter().peekable();
            for (index, &rest) in positions(mesh).unwrap_or_default().iter().enumerate() {
                let v = moving.next_if(|v| v.index == index).cloned();
                // Arms rest against the hips in the bind pose only.
                if shares[index].limb + shares[index].head > FOREIGN.0 {
                    continue;
                }
                let v = v.unwrap_or(Vertex {
                    index,
                    rest: rest.into(),
                    weights: default(),
                });
                all.entry(grid(v.rest)).or_default().push((part, v));
            }
        }
        let mut pairs = Vec::new();
        for (part, (mesh, moving, shares)) in parts.iter().enumerate() {
            let normals = mesh
                .try_attribute(Mesh::ATTRIBUTE_NORMAL)
                .ok()
                .and_then(VertexAttributeValues::as_float3);
            for v in *moving {
                if shares[v.index].limb + shares[v.index].head > FOREIGN.0 {
                    continue;
                }
                let normal = normals.and_then(|n| n.get(v.index)).map(|&n| Vec3::from(n));
                let mut nearest: Option<(f32, &Vertex)> = None;
                for i in 0..27 {
                    let step = IVec3::new(i % 3, i / 3 % 3, i / 9) - IVec3::ONE;
                    for (other, q) in all.get(&(grid(v.rest) + step)).into_iter().flatten() {
                        let gap = q.rest - v.rest;
                        let d = gap.length();
                        // A neighbour along the surface is not another layer.
                        let across = normal.is_none_or(|n| gap.dot(n).abs() > 0.7 * d);
                        if (TOUCH_M..=nearest.map_or(LAYER_M, |n| n.0)).contains(&d)
                            && across
                            && (*other != part || normal.is_some())
                        {
                            nearest = Some((d, q));
                        }
                    }
                }
                if let Some((_, q)) = nearest {
                    let mut slip = q.clone();
                    for (s, w) in slip.weights.iter_mut().zip(&v.weights) {
                        *s -= w;
                    }
                    let gap = q.rest - v.rest;
                    pairs.push(Pair { gap, slip });
                }
            }
        }
        Self {
            pairs,
            crossed: 0,
            least_open: 1.,
        }
    }

    fn measure(&mut self, offsets: &[Vec3; REGIONS]) {
        let mut crossed = 0;
        for Pair { gap, slip } in &self.pairs {
            let open = 1. + slip.shift(offsets).dot(*gap) / gap.length_squared();
            self.least_open = self.least_open.min(open);
            crossed += usize::from(open <= 0.);
        }
        self.crossed = self.crossed.max(crossed);
    }
}

/// A joint, its inverse bind matrix and a bind-space point that it carries.
#[derive(Clone, Copy)]
struct Frame(Entity, Mat4, Vec3);

#[derive(Default)]
struct Sleep {
    poses: [Transform; FRAMES],
    open: bool,
    quiet_s: f32,
    asleep: bool,
}

impl Sleep {
    fn wake(&mut self) {
        self.open = false;
        self.quiet_s = 0.;
        self.asleep = false;
    }
}

#[derive(Component)]
pub(crate) struct SoftTissue {
    solver: Solver,
    parts: Vec<Part>,
    frames: [Frame; FRAMES],
    vertices: [usize; REGIONS],
    /// Largest weight drawn anywhere.
    weight: [f32; REGIONS],
    /// Surface travel per region.
    shown: Offsets,
    spring_peak_m: [f32; REGIONS],
    peak_m: [f32; REGIONS],
    /// Meshes sent to the GPU again.
    uploads: u64,
    gpu: Option<Shared>,
    /// Writes of the shared offsets.
    offset_uploads: u64,
    pub(crate) held: Option<Held>,
    layers: Option<Layers>,
    /// One entry per frame. Only the QA modes keep them.
    costs: Option<Vec<Cost>>,
    sleep: Sleep,
    far: bool,
    sleeping_far: bool,
    scratch_fractions: Vec<f32>,
}

/// What one frame of soft tissue cost the CPU and the bus.
#[derive(Clone, Copy)]
pub(crate) struct Cost {
    us: f64,
    bytes: u64,
}

#[derive(serde::Serialize)]
pub(crate) struct CostReport {
    frames: usize,
    upload_frames: usize,
    p50_us: f64,
    p95_us: f64,
    mean_us: f64,
    mean_bytes: f64,
    max_bytes: u64,
}

impl CostReport {
    pub(crate) fn new(costs: &[Cost]) -> Option<Self> {
        let us: Vec<f64> = costs.iter().map(|c| c.us).collect();
        let n = costs.len() as f64;
        (!costs.is_empty()).then(|| Self {
            frames: costs.len(),
            upload_frames: costs.iter().filter(|c| c.bytes > 0).count(),
            p50_us: percentile(&us, 50),
            p95_us: percentile(&us, 95),
            mean_us: us.iter().sum::<f64>() / n,
            mean_bytes: costs.iter().map(|c| c.bytes as f64).sum::<f64>() / n,
            max_bytes: costs.iter().map(|c| c.bytes).max().unwrap_or(0),
        })
    }
}

/// Bevy frees a changed mesh and writes all of its buffers again.
pub(crate) fn upload_bytes(mesh: &Mesh) -> u64 {
    let morphs = mesh.get_morph_targets().map_or(0, std::mem::size_of_val);
    let indices = mesh.get_index_buffer_bytes().map_or(0, <[u8]>::len);
    (mesh.get_vertex_buffer_size() + indices + morphs) as u64
}

#[derive(serde::Serialize)]
struct RegionReport {
    name: &'static str,
    vertices: usize,
    limit_mm: f32,
    surface_limit_mm: f32,
    peak_mm: f32,
    peak_surface_mm: f32,
    last_mm: f32,
}

#[derive(serde::Serialize)]
struct PartReport {
    name: String,
    masked: bool,
    gpu: bool,
    vertices: usize,
    /// Unknown on the GPU path, except in the QA modes.
    peak_drawn_mm: Option<f32>,
}

#[derive(serde::Serialize)]
struct LayerReport {
    pairs: usize,
    crossed: usize,
    least_open_share: f32,
}

#[derive(serde::Serialize)]
pub(crate) struct Report {
    bound_regions: usize,
    vertices: usize,
    meshes: usize,
    gpu_meshes: usize,
    garments: usize,
    garment_vertices: usize,
    max_surface_mm: f32,
    peak_drawn_mm: Option<f32>,
    mesh_uploads: u64,
    offset_uploads: u64,
    rejected_ticks: u32,
    regions: Vec<RegionReport>,
    parts: Vec<PartReport>,
    layers: Option<LayerReport>,
    cost: Option<CostReport>,
}

impl SoftTissue {
    /// Farthest any vertex can move with every region at its limit.
    fn reach_mm(&self) -> f32 {
        self.parts.iter().map(|p| p.reach_mm).fold(0., f32::max)
    }

    /// Every cost since the last call.
    pub(crate) fn take_costs(&mut self) -> Vec<Cost> {
        self.costs.as_mut().map(std::mem::take).unwrap_or_default()
    }

    /// Peaks cover everything drawn since the avatar was bound.
    pub(crate) fn report(&self) -> Report {
        let garments = || self.parts.iter().filter(|p| !p.masked);
        let peak = |p: &Part| (!p.vertices.is_empty()).then_some(p.peak_m * 1e3);
        let peaks: Option<Vec<f32>> = self.parts.iter().map(peak).collect();
        Report {
            bound_regions: self.vertices.iter().filter(|&&n| n > 0).count(),
            vertices: self.parts.iter().map(|p| p.count).sum(),
            meshes: self.parts.len(),
            gpu_meshes: self.parts.iter().filter(|p| p.gpu).count(),
            garments: garments().count(),
            garment_vertices: garments().map(|p| p.count).sum(),
            max_surface_mm: self.reach_mm(),
            peak_drawn_mm: peaks.map(|p| p.into_iter().fold(0., f32::max)),
            mesh_uploads: self.uploads,
            offset_uploads: self.offset_uploads,
            rejected_ticks: self.solver.rejected,
            regions: (0..REGIONS)
                .map(|r| RegionReport {
                    name: MASKS[r].name,
                    vertices: self.vertices[r],
                    limit_mm: SPECS[r].limit_mm,
                    surface_limit_mm: SPECS[r].surface_mm,
                    peak_mm: self.spring_peak_m[r] * 1e3,
                    peak_surface_mm: self.peak_m[r] * self.weight[r] * 1e3,
                    last_mm: self.shown[r].length() * 1e3,
                })
                .collect(),
            parts: self
                .parts
                .iter()
                .map(|p| PartReport {
                    name: p.name.clone(),
                    masked: p.masked,
                    gpu: p.gpu,
                    vertices: p.count,
                    peak_drawn_mm: peak(p),
                })
                .collect(),
            layers: self.layers.as_ref().map(|l| LayerReport {
                pairs: l.pairs.len(),
                crossed: l.crossed,
                least_open_share: l.least_open,
            }),
            cost: self.costs.as_deref().and_then(CostReport::new),
        }
    }

    fn poses(&self, globals: &Query<&GlobalTransform>) -> Option<[Transform; FRAMES]> {
        let mut out = [Transform::IDENTITY; FRAMES];
        for (slot, &Frame(joint, bind, point)) in out.iter_mut().zip(&self.frames) {
            let skin = GlobalTransform::from(
                globals.get(joint).ok()?.affine() * bevy::math::Affine3A::from_mat4(bind),
            );
            let mut pose = basis(skin)?;
            pose.translation = skin.transform_point(point);
            *slot = pose;
        }
        Some(out)
    }
}

pub(super) fn register(app: &mut App) {
    // No observer: it would take an entity id, and idle poses are seeded from those.
    app.add_systems(
        PostUpdate,
        (attach, animate.run_if(resource_exists::<Assets<Mesh>>))
            .chain()
            // The regional tables check rest positions and take precedence.
            .after(render::animate)
            .after(VrmSystemSets::PropagateAfterExpressions)
            // Mesh changes must reach the renderer in the frame that made them.
            .before(bevy::asset::AssetEventSystems)
            .before(bevy::camera::visibility::VisibilitySystems::VisibilityPropagate),
    );
}

type Fresh = (With<VrmHandle>, Changed<Initialized>);

fn attach(
    mut commands: Commands,
    mut gone: RemovedComponents<Initialized>,
    avatars: Query<Entity, Fresh>,
) {
    for owner in gone.read() {
        commands.queue(move |world: &mut World| detach(world, owner));
    }
    for owner in &avatars {
        commands.queue(move |world: &mut World| {
            detach(world, owner);
            // Two solvers must not move the same surface.
            if world.get::<render::Skin>(owner).is_some() {
                return;
            }
            let Some(soft) = bind(world, owner) else {
                return;
            };
            let report = soft.report();
            info!(
                "Soft tissue: {} of {REGIONS} regions on {} vertices in {} mesh(es), {} of them following garments and {} moved on the GPU, surface travel at most {:.2} mm",
                report.bound_regions,
                report.vertices,
                report.meshes,
                report.garments,
                report.gpu_meshes,
                report.max_surface_mm
            );
            world.entity_mut(owner).insert(soft);
        });
    }
}

fn detach(world: &mut World, owner: Entity) {
    let Some(soft) = world
        .get_entity_mut(owner)
        .ok()
        .and_then(|mut e| e.take::<SoftTissue>())
    else {
        return;
    };
    for part in soft.parts {
        for e in part.entities {
            if let Some(mut mesh) = world.get_mut::<Mesh3d>(e)
                && mesh.0 == part.posed
            {
                mesh.0 = part.source.clone();
            }
            if part.gpu {
                point(world, e, default());
            }
        }
    }
}

/// Points a part's material at an avatar's offsets, or at none.
fn point(world: &mut World, part: Entity, offsets: Handle<ShaderBuffer>) {
    if let Some(MeshMaterial3d(id)) = world.get::<MeshMaterial3d<Silk>>(part).cloned()
        && let Some(mut silk) = world.resource_mut::<Assets<Silk>>().get_mut(&id)
    {
        silk.soft = offsets;
    }
}

fn bind(world: &mut World, owner: Entity) -> Option<SoftTissue> {
    let mut found: Vec<(Handle<Mesh>, Vec<Entity>)> = Vec::new();
    let mut pending = vec![owner];
    while let Some(e) = pending.pop() {
        if let Some(children) = world.get::<Children>(e) {
            pending.extend(children.iter());
        }
        if let Some(mesh) = world.get::<Mesh3d>(e)
            && world.get::<SkinnedMesh>(e).is_some()
        {
            match found.iter_mut().find(|(handle, _)| *handle == mesh.0) {
                Some((_, entities)) => entities.push(e),
                None => found.push((mesh.0.clone(), vec![e])),
            }
        }
    }
    let meshes = world.get_resource::<Assets<Mesh>>()?;
    let skin = |e: Entity| world.get::<SkinnedMesh>(e);
    // Keep weighted centre sums and field construction stable when the same
    // primitives are encountered in a different hierarchy order.
    found.sort_unstable_by_key(|(source, _)| source.id());
    // An avatar without masks stops here, before any other work.
    let mut masks: Vec<Vec<Vertex>> = found
        .iter()
        .map(|(source, _)| meshes.get(source).map(authored).unwrap_or_default())
        .collect();
    if masks.iter().all(Vec::is_empty) {
        return None;
    }
    let binds = world.get_resource::<Assets<SkinnedMeshInverseBindposes>>()?;
    let hips = Bone::Hips.entity(world, owner)?;
    // Try every distinct pelvis palette, including unmasked body skins.
    // Visit masked primitives first so a garment cannot crowd out a driver.
    let mut palettes: Vec<Palette> = Vec::new();
    let mut by_entity = HashMap::new();
    for unmasked in [false, true] {
        for ((_, entities), vertices) in found.iter_mut().zip(&masks) {
            if vertices.is_empty() != unmasked {
                continue;
            }
            entities.sort_unstable();
            for &e in entities.iter() {
                let s = skin(e)?;
                let index = palettes.iter().position(|p| {
                    p.skin.inverse_bindposes == s.inverse_bindposes && p.skin.joints == s.joints
                });
                let index = match index {
                    Some(i) => i,
                    None => {
                        let Some(palette) = Palette::new(s, binds) else {
                            continue;
                        };
                        palettes.push(palette);
                        palettes.len() - 1
                    }
                };
                by_entity.insert(e, index);
            }
        }
    }
    let (shared, accepted, _) = palettes
        .iter()
        .filter(|p| p.binds.contains_key(&hips))
        .map(|seed| {
            let mut shared = seed.binds.clone();
            let accepted = join_all(&palettes, &mut shared);
            let coverage = found
                .iter()
                .zip(&masks)
                .filter(|((_, entities), vertices)| {
                    !vertices.is_empty()
                        && entities
                            .iter()
                            .any(|e| by_entity.get(e).is_some_and(|&i| accepted[i]))
                })
                .count();
            (shared, accepted, (coverage, seed.binds.len()))
        })
        .max_by_key(|(_, _, score)| *score)?;
    for ((source, entities), vertices) in found.iter_mut().zip(&mut masks) {
        entities.retain(|e| by_entity.get(e).is_some_and(|&i| accepted[i]));
        if entities.is_empty() && !vertices.is_empty() {
            warn!("Soft tissue skipped a mesh on another skin: {source:?}");
            vertices.clear();
        }
    }
    let joint = |bone: Bone| {
        let e = bone.entity(world, owner)?;
        let bind = *shared.get(&e)?;
        Some(Frame(e, bind, bind.inverse().w_axis.truncate()))
    };
    let mut frames = [joint(Bone::Hips)?; FRAMES];
    for (limb, &bone) in LIMBS.iter().enumerate().skip(1) {
        let at = REGIONS + limb;
        // A skin without a leg bone reads as a straight leg.
        let parent = if at >= SHIN { at - 2 } else { PELVIS };
        frames[at] = joint(bone).unwrap_or(frames[parent]);
    }
    let mut bound = [false; REGIONS];
    for (r, spec) in SPECS.iter().enumerate() {
        let Some(Frame(e, bind, _)) = spec.bones.iter().find_map(|&b| joint(b)) else {
            continue;
        };
        let (mut centre, mut total) = (Vec3::ZERO, 0.);
        for v in masks.iter().flatten() {
            let w = v.weights[r];
            centre += v.rest * w;
            total += w;
        }
        if total > 0. {
            frames[r] = Frame(e, bind, centre / total);
        } else {
            continue;
        }
        bound[r] = true;
    }
    if bound == [false; REGIONS] {
        return None;
    }
    // A region without a driving bone must not pull on layers either.
    for v in masks.iter_mut().flatten() {
        for (w, bound) in v.weights.iter_mut().zip(bound) {
            *w *= f32::from(u8::from(bound));
        }
    }

    normalize(&mut masks);
    let fields: Vec<Field> = (0..REGIONS).map(|r| Field::new(r, &masks)).collect();
    let check = world.contains_resource::<crate::motion_qa::Run>();
    let measured = check || world.contains_resource::<crate::render_qa::Run>();
    let silks = world
        .get_resource::<Assets<Silk>>()
        .filter(|_| world.contains_resource::<Assets<ShaderBuffer>>());
    let mut layers = Vec::new();
    let mut parts: Vec<Part> = Vec::new();
    // The field samples each source once. Only split its posed copies here:
    // the same JOINTS_0 values can name different carriers on each instance.
    for ((source, entities), mut own) in found.into_iter().zip(masks) {
        let Some(mesh) = meshes.get(&source) else {
            continue;
        };
        let mut groups: Vec<(&[Entity], Vec<Entity>)> = Vec::new();
        for e in entities {
            let joints = skin(e)?.joints.as_slice();
            match groups.iter_mut().find(|(mapping, _)| *mapping == joints) {
                Some((_, group)) => group.push(e),
                None => groups.push((joints, vec![e])),
            }
        }
        let last = groups.len().saturating_sub(1);
        for (i, (joints, entities)) in groups.into_iter().enumerate() {
            let own = if i == last {
                std::mem::take(&mut own)
            } else {
                own.clone()
            };
            let masked = !own.is_empty();
            let shares = shares(mesh, &carriers(world, owner, joints));
            let vertices = match &shares {
                Some(shares) => {
                    let head: f32 = shares.iter().map(|s| s.head).sum();
                    if !masked && head >= HEAD_SHARE * shares.len() as f32 {
                        continue;
                    }
                    follow(mesh, shares, &fields, own)
                }
                // Without joints only the mask itself says what may move.
                None => own
                    .into_iter()
                    .map(|mut v| {
                        v.share();
                        v
                    })
                    .collect(),
            };
            let reach_mm = vertices.iter().map(Vertex::reach_mm).fold(0., f32::max);
            if !masked && reach_mm < FOLLOW_MM {
                continue;
            }
            if check && let Some(shares) = shares {
                layers.push((source.clone(), parts.len(), shares));
            }
            let name = entities
                .first()
                .and_then(|&e| world.get::<Name>(e))
                .map_or_else(String::new, |n| n.as_str().into());
            // The part and its hull share a mesh, so both must read the baked weights.
            let gpu = entities.iter().all(|&e| {
                let silk = world.get::<MeshMaterial3d<Silk>>(e);
                silk.is_some_and(|m| silks.is_some_and(|s| s.contains(&m.0)))
            });
            parts.push(Part {
                name,
                masked,
                entities,
                posed: source.clone(),
                source: source.clone(),
                gpu,
                count: vertices.len(),
                reach_mm,
                weight: peaks(&vertices),
                vertices,
                shown: default(),
                far_gated: false,
                peak_m: 0.,
            });
        }
    }
    let layers = check.then(|| {
        let parts: Vec<(&Mesh, &[Vertex], &[Shares])> = layers
            .iter()
            .filter_map(|(source, i, shares)| {
                Some((meshes.get(source)?, &parts[*i].vertices[..], &shares[..]))
            })
            .collect();
        Layers::new(&parts)
    });

    // Other avatars may draw the same asset, and none of them share this pose.
    let mut meshes = world.resource_mut::<Assets<Mesh>>();
    for part in &mut parts {
        let mut mesh = meshes.get(&part.source)?.clone();
        for m in MASKS {
            mesh.remove_attribute(m);
        }
        if part.gpu {
            bake(&mut mesh, &part.vertices);
        }
        part.posed = meshes.add(mesh);
    }
    let gpu = parts.iter().any(|p| p.gpu).then(|| Shared {
        buffer: world.resource_mut::<Assets<ShaderBuffer>>().add(still()),
        weight: peaks(parts.iter().filter(|p| p.gpu).flat_map(|p| &p.vertices)),
        shown: default(),
    });
    for part in &parts {
        for &e in &part.entities {
            world.entity_mut(e).insert(Mesh3d(part.posed.clone()));
            if let Some(gpu) = gpu.as_ref().filter(|_| part.gpu) {
                point(world, e, gpu.buffer.clone());
            }
        }
    }
    let vertices = || parts.iter().flat_map(|p| &p.vertices);
    let moving = std::array::from_fn(|r| vertices().filter(|v| v.weights[r] > 0.).count());
    let weight = peaks(vertices());
    if !measured {
        for part in parts.iter_mut().filter(|p| p.gpu) {
            part.vertices = Vec::new();
        }
    }
    Some(SoftTissue {
        solver: default(),
        frames,
        vertices: moving,
        weight,
        parts,
        shown: default(),
        spring_peak_m: default(),
        peak_m: default(),
        uploads: 0,
        gpu,
        offset_uploads: 0,
        held: None,
        layers,
        costs: measured.then(Vec::new),
        sleep: default(),
        far: false,
        sleeping_far: false,
        scratch_fractions: Vec::with_capacity(4),
    })
}

struct Palette<'a> {
    skin: &'a SkinnedMesh,
    binds: HashMap<Entity, Mat4>,
}

impl<'a> Palette<'a> {
    fn new(skin: &'a SkinnedMesh, assets: &Assets<SkinnedMeshInverseBindposes>) -> Option<Self> {
        let inverse = assets.get(&skin.inverse_bindposes)?;
        if inverse.len() != skin.joints.len() {
            return None;
        }
        let mut binds = HashMap::with_capacity(inverse.len());
        for (&joint, &matrix) in skin.joints.iter().zip(inverse.iter()) {
            if !matrix.is_finite()
                || matrix.determinant() == 0.
                || binds.insert(joint, matrix).is_some()
            {
                return None;
            }
        }
        Some(Self { skin, binds })
    }

    // Agreement with a hips-only seed is insufficient. Check every previously
    // accepted joint before adding any new ones to the combined bind space.
    fn join(&self, shared: &mut HashMap<Entity, Mat4>) -> bool {
        let mut overlaps = false;
        for (joint, matrix) in &self.binds {
            if let Some(existing) = shared.get(joint) {
                if !existing.abs_diff_eq(*matrix, 1e-4) {
                    return false;
                }
                overlaps = true;
            }
        }
        if overlaps {
            for (&joint, &matrix) in &self.binds {
                shared.entry(joint).or_insert(matrix);
            }
        }
        overlaps
    }
}

/// Join every palette that agrees with the shared bind space. One palette can
/// be the only link to another listed before it, so repeat until none joins.
fn join_all(palettes: &[Palette], shared: &mut HashMap<Entity, Mat4>) -> Vec<bool> {
    let mut accepted = vec![false; palettes.len()];
    loop {
        let mut grew = false;
        for (palette, accepted) in palettes.iter().zip(&mut accepted) {
            if !*accepted && palette.join(shared) {
                *accepted = true;
                grew = true;
            }
        }
        if !grew {
            return accepted;
        }
    }
}

#[expect(clippy::too_many_arguments, reason = "one system, disjoint queries")]
fn animate(
    time: Res<Time>,
    captures: super::Captures,
    eyes: super::Eyes,
    globals: Query<&GlobalTransform>,
    drawn_meshes: Query<&Mesh3d>,
    mut avatars: Query<(Entity, &mut SoftTissue)>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut buffers: Option<ResMut<Assets<ShaderBuffer>>>,
) {
    let capturing = captures.running();
    let dt_s = time.delta_secs();
    let now = time.elapsed_secs_f64();
    for (owner, mut soft) in &mut avatars {
        let soft = &mut *soft;
        let began = Instant::now();
        let mut bytes = 0;

        let gate_lod = !capturing && soft.held.is_none();
        let distance_m = gate_lod
            .then(|| {
                let at = globals
                    .get(owner)
                    .or_else(|_| globals.get(soft.frames[PELVIS].0))
                    .ok()?;
                eyes.iter()
                    .filter(|(camera, _)| camera.is_active)
                    .map(|(_, eye)| eye.translation().distance(at.translation()))
                    .min_by(f32::total_cmp)
            })
            .flatten();
        let was_far = soft.far;
        soft.far = far_tier(soft.far, distance_m);
        if soft.far != was_far {
            soft.sleep.wake();
        }
        let mut cpu_gate_flipped = false;
        for part in &mut soft.parts {
            let part_far =
                gate_lod && !part.gpu && (soft.far || part_swapped_away(part, &drawn_meshes));
            if part_far != part.far_gated {
                part.far_gated = part_far;
                cpu_gate_flipped = true;
            }
        }
        if cpu_gate_flipped {
            soft.sleep.wake();
        }

        let all_cpu_far = gate_lod
            && soft.gpu.is_none()
            && !soft.parts.is_empty()
            && soft.parts.iter().all(|part| !part.gpu && part.far_gated);
        if all_cpu_far {
            soft.sleeping_far = true;
            soft.sleep.wake();
            let neutral: Offsets = default();
            for part in &mut soft.parts {
                if !stale(&neutral, &part.shown, &part.weight) {
                    continue;
                }
                if let Some(mut mesh) = meshes.get_mut(&part.posed) {
                    write(&mut mesh, &part.vertices, &neutral);
                    part.shown = neutral;
                    soft.uploads += 1;
                    if soft.costs.is_some() {
                        bytes += upload_bytes(&mesh);
                    }
                }
            }
            soft.shown = neutral;
            if let Some(costs) = &mut soft.costs {
                let us = began.elapsed().as_secs_f64() * 1e6;
                costs.push(Cost { us, bytes });
            }
            continue;
        }
        if soft.sleeping_far {
            soft.sleeping_far = false;
            soft.solver = Solver {
                rejected: soft.solver.rejected,
                ..default()
            };
            soft.sleep.wake();
        }

        let poses = soft.poses(&globals);
        let any_cpu_stale = gate_lod
            && soft.parts.iter().any(|part| {
                if part.gpu {
                    return false;
                }
                let target = if part.far_gated {
                    default()
                } else {
                    soft.shown
                };
                stale(&target, &part.shown, &part.weight)
            });
        if gate_lod
            && soft.sleep.asleep
            && !any_cpu_stale
            && !soft.solver.clock.would_discontinue(now, None)
            && let Some(poses) = poses
            && poses_still(&soft.sleep.poses, &poses)
        {
            if dt_s > 0. {
                soft.solver.clock.hold_at(now, None);
            }
            if let Some(costs) = &mut soft.costs {
                let us = began.elapsed().as_secs_f64() * 1e6;
                costs.push(Cost { us, bytes: 0 });
            }
            continue;
        }
        if !gate_lod || soft.solver.clock.would_discontinue(now, None) {
            soft.sleep.wake();
        }

        let travel = match poses {
            Some(poses) => soft
                .solver
                .advance_slice(now, &poses, &mut soft.scratch_fractions),
            None => {
                // A collapsed or missing joint has no usable motion. Start over.
                soft.solver = Solver {
                    rejected: soft.solver.rejected + 1,
                    ..default()
                };
                soft.sleep.wake();
                default()
            }
        };
        let mut offsets: Offsets = std::array::from_fn(|r| {
            if soft.vertices[r] == 0 {
                Vec3::ZERO
            } else {
                SPECS[r].surface(travel[r], side(r))
            }
        });
        if soft.held.is_some() {
            offsets = extreme();
        }
        let shader = soft.held != Some(Held::Cpu);
        let mut drawn = false;
        if let Some(gpu) = &mut soft.gpu {
            let target = if shader { offsets } else { default() };
            if stale(&target, &gpu.shown, &gpu.weight)
                && let Some(buffers) = &mut buffers
                && let Some(mut buffer) = buffers.get_mut(&gpu.buffer)
                && let Some(rows) = buffer.cast_slice_mut::<Vec4>()
            {
                for (row, offset) in rows.iter_mut().zip(target) {
                    *row = offset.extend(0.);
                }
                bytes += std::mem::size_of_val(rows) as u64;
                gpu.shown = target;
                soft.offset_uploads += 1;
                drawn = true;
            }
        }
        for part in &mut soft.parts {
            let target = if (part.gpu && shader) || part.far_gated {
                default()
            } else {
                offsets
            };
            if !stale(&target, &part.shown, &part.weight) {
                continue;
            }
            if let Some(mut mesh) = meshes.get_mut(&part.posed) {
                part.peak_m = part.peak_m.max(write(&mut mesh, &part.vertices, &target));
                part.shown = target;
                soft.uploads += 1;
                if soft.costs.is_some() {
                    bytes += upload_bytes(&mesh);
                }
                drawn = true;
            }
        }
        if let Some(costs) = &mut soft.costs {
            let us = began.elapsed().as_secs_f64() * 1e6;
            costs.push(Cost { us, bytes });
        }
        if gate_lod && dt_s > 0. {
            if let Some(poses) = poses {
                if !drawn && soft.solver.settled() {
                    if soft.sleep.open && poses_still(&soft.sleep.poses, &poses) {
                        soft.sleep.quiet_s += dt_s;
                        if soft.sleep.quiet_s >= super::SETTLE_S {
                            soft.sleep.asleep = true;
                        }
                    } else {
                        soft.sleep.poses = poses;
                        soft.sleep.open = true;
                        soft.sleep.quiet_s = 0.;
                        soft.sleep.asleep = false;
                    }
                } else {
                    soft.sleep.wake();
                }
            } else {
                soft.sleep.wake();
            }
        }
        if !drawn {
            continue;
        }
        for r in 0..REGIONS {
            if soft.vertices[r] > 0 {
                soft.spring_peak_m[r] = soft.spring_peak_m[r].max(travel[r].length());
            }
            soft.peak_m[r] = soft.peak_m[r].max(offsets[r].length());
        }
        soft.shown = offsets;
        if let Some(layers) = &mut soft.layers {
            layers.measure(&offsets);
            // The CPU never sees where the shader puts a vertex. Only motion QA
            // works it out again, after the cost is taken.
            for part in soft.parts.iter_mut().filter(|p| p.gpu) {
                let far = |v: &Vertex| v.shift(&offsets).length();
                part.peak_m = part.vertices.iter().map(far).fold(part.peak_m, f32::max);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::{
        asset::RenderAssetUsages,
        gltf::{gltf::Gltf, vertex_attributes::convert_attribute},
        mesh::PrimitiveTopology,
    };

    const HZ: f64 = 60.;
    /// Mask centres of the reference body, in the order of `SPECS`.
    const CENTRES: [Vec3; REGIONS] = [
        Vec3::new(0.084, 1.22, 0.094),
        Vec3::new(-0.084, 1.22, 0.094),
        Vec3::new(0.075, 0.94, -0.106),
        Vec3::new(-0.075, 0.94, -0.106),
        Vec3::new(0.031, 0.747, 0.004),
        Vec3::new(-0.031, 0.747, 0.004),
        Vec3::new(0.149, 0.799, 0.004),
        Vec3::new(-0.149, 0.799, 0.004),
        Vec3::new(0., 1.042, 0.09),
    ];
    /// The travel that the exporter fitted each mask to.
    const AUTHORED_MM: [f32; REGIONS] = [25.8, 25.8, 21., 21., 13.9, 13.9, 15.7, 15.7, 20.5];

    fn rigid(root: Transform) -> Vec<Transform> {
        let limb = Vec3::new(0., 0.9, 0.);
        CENTRES
            .into_iter()
            .chain([limb; FRAMES - REGIONS])
            .map(|p| root.with_translation(root.transform_point(p)))
            .collect()
    }

    struct Rig {
        solver: Solver,
        time: f64,
        root: Transform,
    }

    impl Rig {
        fn new() -> Self {
            let mut rig = Self {
                solver: default(),
                time: 0.,
                root: Transform::IDENTITY,
            };
            assert_eq!(rig.frame(HZ), [Vec3::ZERO; REGIONS]);
            rig
        }

        fn frame(&mut self, hz: f64) -> [Vec3; REGIONS] {
            let out = self.solver.advance(self.time, rigid(self.root));
            self.time += 1. / hz;
            for (r, d) in out.iter().enumerate() {
                assert!(d.is_finite(), "{}: {d:?}", MASKS[r].name);
                assert!(
                    d.length() <= SPECS[r].limit_mm * 1e-3 + 1e-6,
                    "{}: {d:?}",
                    MASKS[r].name
                );
            }
            out
        }

        /// Move at a set velocity and turn rate. Returns the offsets of each frame.
        fn run(&mut self, frames: usize, velocity: Vec3, yaw: f32) -> Vec<[Vec3; REGIONS]> {
            (0..frames)
                .map(|_| {
                    self.root.translation += velocity / HZ as f32;
                    self.root.rotate_y(yaw / HZ as f32);
                    self.frame(HZ)
                })
                .collect()
        }

        /// Every region must come back to exactly zero and stay there.
        fn settle(&mut self) {
            let run = self.run(240, Vec3::ZERO, 0.);
            assert_eq!(run[180..], vec![[Vec3::ZERO; REGIONS]; 60]);
        }
    }

    fn peak(run: &[[Vec3; REGIONS]], r: usize) -> f32 {
        run.iter().map(|d| d[r].length()).fold(0., f32::max)
    }

    /// Largest signed value on one axis.
    fn swing(run: &[[Vec3; REGIONS]], r: usize, axis: Vec3) -> f32 {
        run.iter()
            .map(|d| d[r].dot(axis))
            .max_by(|a, b| a.abs().total_cmp(&b.abs()))
            .unwrap()
    }

    #[test]
    fn limits_stay_inside_the_authored_travel_and_regions_are_tuned_apart() {
        for (r, spec) in SPECS.iter().enumerate() {
            assert!(spec.limit_mm <= AUTHORED_MM[r].min(22.));
            assert!(spec.damping > 0. && spec.damping < 1. && spec.gain > 0.);
            assert!(spec.hz.x != spec.hz.y && spec.hz.y != spec.hz.z);
            assert!(spec.hz.max_element() < HZ as f32 / 8.);
        }
        for (a, b) in [(0, 2), (2, 4), (4, 6), (6, 8), (8, 0)] {
            assert_ne!(SPECS[a].hz, SPECS[b].hz);
        }
    }

    #[test]
    fn jump_and_landing_move_every_region_and_settle_to_exact_rest() {
        let mut rig = Rig::new();
        assert!(peak(&rig.run(60, Vec3::ZERO, 0.), 0) == 0.);
        let takeoff = rig.run(5, Vec3::Y * 4., 0.);
        for v in (0..40).map(|i| 4. - GRAVITY_MPS2 * i as f32 / 60.) {
            rig.run(1, Vec3::Y * v, 0.);
        }
        let landing = rig.run(12, Vec3::ZERO, 0.);
        for (r, mask) in MASKS.iter().enumerate() {
            assert!(swing(&takeoff, r, Vec3::Y) < -1e-3, "{}", mask.name);
            assert!(swing(&landing, r, Vec3::Y) < -1e-3, "{}", mask.name);
        }
        // Softer regions travel farther, so nothing moves as one block.
        let order = [0, 2, 8, 6, 4].map(|r| peak(&landing, r));
        for (i, a) in order.iter().enumerate() {
            for b in &order[i + 1..] {
                assert!((a - b).abs() > 1e-4, "{order:?}");
            }
        }
        assert!(order[0] > order[4]);
        rig.settle();
    }

    /// Surface travel of a fully weighted vertex.
    fn surface(run: &[[Vec3; REGIONS]]) -> Vec<[Vec3; REGIONS]> {
        run.iter()
            .map(|d| std::array::from_fn(|r| SPECS[r].surface(d[r], side(r))))
            .collect()
    }

    #[test]
    fn surface_travel_is_visible_on_a_jump_and_stays_under_its_cap() {
        let mut rig = Rig::new();
        let mut run = rig.run(5, Vec3::Y * 4., 0.);
        for v in (0..40).map(|i| 4. - GRAVITY_MPS2 * i as f32 / 60.) {
            run.extend(rig.run(1, Vec3::Y * v, 0.));
        }
        run.extend(rig.run(12, Vec3::ZERO, 0.));
        let hop = surface(&run);
        for (r, spec) in SPECS.iter().enumerate() {
            let mm = peak(&hop, r) * 1e3;
            println!("{}: {mm:.2} mm of {}", MASKS[r].name, spec.surface_mm);
            assert!(mm >= 5. && mm < spec.surface_mm, "{}: {mm}", MASKS[r].name);
        }
        // It springs back past rest at least once before it stops.
        let after = surface(&rig.run(60, Vec3::ZERO, 0.));
        for (r, mask) in MASKS.iter().enumerate() {
            assert!(after.iter().any(|d| d[r].y > 2e-4), "{}", mask.name);
        }
        rig.settle();

        // Any input at all stays under the cap, without a step at the knee.
        for (r, spec) in SPECS.iter().enumerate() {
            let cap = spec.surface_mm * 1e-3;
            let mut last = 0.;
            for i in 0..=400 {
                let out = spec
                    .surface(Vec3::NEG_Y * i as f32 * 1e-4, side(r))
                    .length();
                assert!(out <= cap + 1e-7 && out >= last - 1e-7 && out - last < 1.01e-4);
                last = out;
            }
            for d in [Vec3::X, Vec3::NEG_X, Vec3::ONE, Vec3::splat(-1e3)] {
                assert!(spec.surface(d, side(r)).length() <= cap + 1e-7);
            }
            if let Some(mm) = spec.midline_mm {
                let inward = spec.surface(Vec3::NEG_X * side(r), side(r));
                assert!(inward.x.abs() <= mm * 1e-3 + 1e-7);
            }
        }
    }

    #[test]
    fn run_start_and_stop_trail_the_body_in_opposite_directions() {
        let mut rig = Rig::new();
        let start = rig.run(6, Vec3::Z * 5., 0.);
        let cruise = rig.run(120, Vec3::Z * 5., 0.);
        let stop = rig.run(6, Vec3::ZERO, 0.);
        for (r, mask) in MASKS.iter().enumerate() {
            assert!(swing(&start, r, Vec3::Z) < -1e-3, "{}", mask.name);
            assert!(swing(&stop, r, Vec3::Z) > 1e-3, "{}", mask.name);
            // Constant speed is not a force.
            assert!(cruise.last().unwrap()[r].length() < 2e-5);
        }
        rig.settle();
    }

    #[test]
    fn a_yaw_turn_swings_left_and_right_regions_apart() {
        let mut rig = Rig::new();
        let turn = rig.run(6, Vec3::ZERO, 8.);
        for left in [0, 2, 4, 6] {
            // Turning left carries the left side back, so its tissue lags forward.
            let (l, r) = (swing(&turn, left, Vec3::Z), swing(&turn, left + 1, Vec3::Z));
            assert!(l > 1e-4 && r < -1e-4, "{}: {l} {r}", MASKS[left].name);
        }
        assert!(swing(&turn, BELLY_REGION, Vec3::X) < -1e-4);
        // A steady spin throws each side outward.
        let spin = *rig.run(120, Vec3::ZERO, 8.).last().unwrap();
        assert!(spin[6].x > 1e-4 && spin[7].x < -1e-4);
        rig.settle();
    }

    #[test]
    fn violent_input_stays_bounded_and_a_broken_pose_clears_the_solver() {
        let mut rig = Rig::new();
        let mut seed = 0x9e37_79b9_u32;
        let mut noise = || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed as f32 / u32::MAX as f32 - 0.5
        };
        let (mut clamped, mut velocity, mut spin) = (false, Vec3::ZERO, Vec3::ZERO);
        for i in 0..4000 {
            // Hard reversals first, then poses that jump at random every frame.
            if i >= 3000 || noise() > 0.3 {
                velocity = Vec3::new(noise(), noise(), noise()) * 24.;
                spin = Vec3::new(noise(), noise(), noise()) * if i < 3000 { 12. } else { 400. };
            }
            let hz = [30., 60., 144.][((noise() + 0.5) * 2.99) as usize];
            rig.root.translation += velocity / hz as f32;
            rig.root.rotation =
                (Quat::from_scaled_axis(spin / hz as f32) * rig.root.rotation).normalize();
            // `frame` checks every offset against its limit.
            let out = rig.frame(hz);
            clamped |= (0..REGIONS).any(|r| out[r].length() > SPECS[r].limit_mm * 0.9e-3);
        }
        assert!(clamped, "the noise never reached a limit");

        for bad in [f32::NAN, f32::INFINITY] {
            rig.root = Transform::IDENTITY;
            rig.frame(HZ);
            rig.root.translation.x = bad;
            assert_eq!(rig.frame(HZ), [Vec3::ZERO; REGIONS]);
            rig.root.translation.x = 0.;
            assert_eq!(rig.frame(HZ), [Vec3::ZERO; REGIONS]);
        }
        rig.settle();

        // A huge impulse on one node pins it at the limit and lets it go.
        let mut node = Node::default();
        for _ in 0..30 {
            node.step(&BREAST, Vec3::splat(1e6), Vec3::ZERO, STEP_S);
            assert!(node.offset.length() <= 0.022 + 1e-6);
        }
        for _ in 0..240 {
            node.step(&BREAST, Vec3::ZERO, Vec3::ZERO, STEP_S);
        }
        assert_eq!((node.offset, node.rate), (Vec3::ZERO, Vec3::ZERO));
        node.step(&BREAST, Vec3::NAN, Vec3::ZERO, STEP_S);
        assert_eq!((node.offset, node.rate), (Vec3::ZERO, Vec3::ZERO));
    }

    #[test]
    fn a_500_ms_step_equals_thirty_short_ones_and_a_hitch_decays_the_ring() {
        let start = Node {
            // Small enough to stay off the travel limit, which is not linear.
            offset: Vec3::new(4e-4, -6e-4, 3e-4),
            rate: Vec3::new(2e-3, 3e-3, -2e-3),
            ..default()
        };
        for spec in &SPECS {
            let (mut long, mut short) = (start, start);
            long.step(spec, Vec3::ZERO, Vec3::ZERO, 30. * STEP_S);
            for _ in 0..30 {
                short.step(spec, Vec3::ZERO, Vec3::ZERO, STEP_S);
            }
            assert!((long.offset - short.offset).length() < 1e-6);
            assert!((long.rate - short.rate).length() < 1e-4);
            for dt_s in [0.5, 5., 600.] {
                let mut node = start;
                node.step(spec, Vec3::splat(1e6), Vec3::ZERO, dt_s);
                assert!(node.offset.is_finite() && node.rate.is_finite());
            }
        }

        // Through the solver: the dropped time counts, so what rang before a
        // hitch has decayed after it. `frame` checks the bounds.
        let mut rig = Rig::new();
        rig.run(30, Vec3::X * 2., 0.);
        let ringing = rig.run(4, Vec3::ZERO, 0.);
        let before = peak(&ringing, 0);
        assert!(before > 1e-3, "{before}");
        rig.time += 1.5;
        let after = rig.run(8, Vec3::ZERO, 0.);
        assert!(peak(&after[4..], 0) < 0.2 * before);
        rig.settle();
    }

    #[test]
    fn a_jolt_before_or_during_a_hitch_decays_as_in_single_steps() {
        const SAMPLE_HZ: f64 = 120.;
        const HITCH_SAMPLES: usize = 60;
        // Still samples before a 10 mm jolt, which leave it waiting for its tick
        // or already solved, then the speed held through the hitch.
        for (lead, speed_mps) in [(2, 0.), (1, 0.), (2, 1.5), (1, 1.5)] {
            let run = |hitch: bool| {
                let mut rig = Rig::new();
                for _ in 1..lead {
                    rig.frame(SAMPLE_HZ);
                }
                rig.root.translation.x += 0.01;
                rig.frame(SAMPLE_HZ);
                assert_eq!(rig.solver.odd, lead == 2);
                let travel = Vec3::X * speed_mps / SAMPLE_HZ as f32;
                if hitch {
                    rig.root.translation += travel * HITCH_SAMPLES as f32;
                    rig.time += (HITCH_SAMPLES - 1) as f64 / SAMPLE_HZ;
                    return rig.frame(SAMPLE_HZ);
                }
                for _ in 1..HITCH_SAMPLES {
                    rig.root.translation += travel;
                    rig.frame(SAMPLE_HZ);
                }
                rig.root.translation += travel;
                rig.frame(SAMPLE_HZ)
            };
            for (r, (hitched, walked)) in run(true).into_iter().zip(run(false)).enumerate() {
                let gap_mm = hitched.distance(walked) * 1e3;
                assert!(gap_mm < 0.2, "{lead} {speed_mps} {r}: {hitched} {walked}");
                assert!(hitched.length() < 5e-4, "{lead} {speed_mps} {r}: {hitched}");
            }
        }
    }

    #[test]
    fn teleports_and_pose_pops_do_not_kick_tissue() {
        for metres in [0.9, 50.] {
            let mut rig = Rig::new();
            rig.run(30, Vec3::ZERO, 0.);
            rig.root.translation.x += metres;
            let after = rig.run(60, Vec3::ZERO, 0.);
            for r in 0..REGIONS {
                assert!(peak(&after, r) < 2e-4, "{metres} m: {}", peak(&after, r));
            }
            // The clock resets on the long jump. The solver rejects the short one.
            assert_eq!(rig.solver.rejected > 0, metres < 1.);
            rig.settle();
        }
    }

    #[test]
    fn hip_and_knee_bends_and_impacts_press_mirrored_regions_outward() {
        let mut anchors = vec![Anchor::default(); FRAMES];
        assert_eq!(compression(&anchors, 1.), [Vec3::ZERO; REGIONS]);
        // A walking stride stays below the threshold.
        anchors[THIGH].pose.rotation = Quat::from_rotation_x(-0.3);
        assert_eq!(compression(&anchors, 1.), [Vec3::ZERO; REGIONS]);

        let hip = Quat::from_rotation_x(-1.6);
        for leg in 0..2 {
            anchors[THIGH + leg].pose.rotation = hip;
            anchors[SHIN + leg].pose.rotation = hip * Quat::from_rotation_x(2.);
        }
        let squat = compression(&anchors, 1.);
        for r in [2, 4, 6] {
            let mirror = squat[r + 1] * Vec3::new(-1., 1., 1.);
            assert!(squat[r].x > 5e-4, "{}: {:?}", MASKS[r].name, squat[r]);
            assert!(squat[r].distance(mirror) < 1e-7);
        }
        assert!(squat[BELLY_REGION].z > 1e-3 && squat[0] == Vec3::ZERO);

        // One bent leg leaves the other alone.
        anchors[THIGH + 1] = default();
        anchors[SHIN + 1] = default();
        let step = compression(&anchors, 1.);
        assert!(step[6].x > 1e-3 && step[7] == Vec3::ZERO && step[3] == Vec3::ZERO);

        let mut landing = vec![Anchor::default(); FRAMES];
        landing[PELVIS].acceleration.y = 60.;
        let landing = compression(&landing, 1.);
        assert!(landing[6].x > 2e-3 && landing[7].x < -2e-3 && landing[0].z < -1e-3);
    }

    #[test]
    fn present_rate_changes_neither_size_nor_rest() {
        let peaks = [30., 60., 120., 144.].map(|hz| {
            let mut rig = Rig::new();
            let mut run = Vec::new();
            for i in 1..=(hz as usize * 4) {
                let t = i as f32 / hz as f32;
                // One smooth 0.4 s hop.
                let phase = (t / 0.4).min(1.);
                rig.root.translation.y = 0.09 * (1. - (TAU * phase).cos());
                run.push(rig.frame(hz));
            }
            assert_eq!(*run.last().unwrap(), [Vec3::ZERO; REGIONS]);
            peak(&run, 0)
        });
        println!("{peaks:?}");
        for p in peaks {
            // Clear of the limit, which would hide a difference.
            assert!(p > 2e-3 && p < 0.02, "{peaks:?}");
            assert!((p / peaks[1] - 1.).abs() < 0.1, "{peaks:?}");
        }
    }

    const REST: [[f32; 3]; 5] = [
        [0.1, 1.2, 0.1],
        [-0.1, 1.2, 0.1],
        [0.3, 0.7, 0.9],
        [0., 1.04, 0.09],
        [0.07, 0.13, 0.31],
    ];

    fn masked() -> Mesh {
        Mesh::new(
            PrimitiveTopology::TriangleList,
            RenderAssetUsages::default(),
        )
        .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, REST.to_vec())
        .with_inserted_attribute(MASKS[0], vec![0.1_f32, 0., 0., 0.05, f32::NAN])
        .with_inserted_attribute(MASKS[1], vec![0_f32, 0.2, 0., 0., -1.])
        .with_inserted_attribute(MASKS[BELLY_REGION], vec![0_f32, 0., 0., 0.1, 0.])
    }

    fn positions(mesh: &Mesh) -> &[[f32; 3]] {
        super::positions(mesh).unwrap()
    }

    #[test]
    fn writeback_moves_only_weighted_vertices_in_proportion() {
        let mut mesh = masked();
        let vertices = authored(&mesh);
        assert_eq!(
            vertices.iter().map(|v| v.index).collect::<Vec<_>>(),
            [0, 1, 3]
        );
        let mut offsets = [Vec3::ZERO; REGIONS];
        offsets[0] = Vec3::new(0.01, -0.02, 0.);
        offsets[1] = Vec3::new(0., 0., 0.01);
        offsets[BELLY_REGION] = Vec3::new(0., 0., -0.01);
        let moved = |mesh: &Mesh, i: usize| Vec3::from(positions(mesh)[i]) - Vec3::from(REST[i]);
        write(&mut mesh, &vertices, &offsets);
        for (i, want) in [
            (0, offsets[0] * 0.1),
            (1, offsets[1] * 0.2),
            (3, offsets[0] * 0.05 + offsets[BELLY_REGION] * 0.1),
        ] {
            assert!(moved(&mesh, i).distance(want) < 2e-7, "{i}");
        }
        // Repeated writes start from rest, so unweighted vertices cannot drift.
        for _ in 0..1000 {
            write(&mut mesh, &vertices, &offsets);
        }
        assert_eq!(
            [positions(&mesh)[2], positions(&mesh)[4]],
            [REST[2], REST[4]]
        );
        assert!(moved(&mesh, 0).distance(offsets[0] * 0.1) < 2e-7);
        write(&mut mesh, &vertices, &default());
        assert_eq!(positions(&mesh), REST);

        // Overlapping masks never add up to more than the whole offset.
        let mut heavy = authored(
            &masked()
                .with_inserted_attribute(MASKS[0], vec![3_f32; 5])
                .with_inserted_attribute(MASKS[1], vec![1_f32; 5]),
        );
        heavy.iter_mut().for_each(Vertex::share);
        assert!(
            heavy
                .iter()
                .all(|v| (v.weights.iter().sum::<f32>() - 1.).abs() < 1e-6)
        );
        let bare = Mesh::new(
            PrimitiveTopology::TriangleList,
            RenderAssetUsages::default(),
        )
        .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, REST.to_vec());
        assert!(authored(&bare).is_empty());
    }

    const CHEST: u16 = 1;
    const HEAD: u16 = 2;
    const SHIN_L: u16 = 3;
    /// A garment bone below the hips.
    const SKIRT: u16 = 4;
    const JOINTS: usize = 5;

    /// An owner with a few bones, a skinned part and its ink hull.
    fn avatar(world: &mut World, mesh: Handle<Mesh>) -> (Entity, [Entity; JOINTS], [Entity; 2]) {
        let origins = [0.9, 1.1, 1.5, 0.45, 0.8].map(|y| Vec3::new(0., y, 0.));
        let joints = origins.map(|o| world.spawn(GlobalTransform::from_translation(o)).id());
        let parent = joints[0];
        world
            .entity_mut(joints[SKIRT as usize])
            .insert(ChildOf(parent));
        let bind = world
            .resource_mut::<Assets<SkinnedMeshInverseBindposes>>()
            .add(SkinnedMeshInverseBindposes::from(
                origins.map(|o| Mat4::from_translation(-o)).to_vec(),
            ));
        let owner = world
            .spawn((
                VrmHandle(default()),
                Initialized,
                HipsBoneEntity(joints[0]),
                ChestBoneEntity(joints[CHEST as usize]),
                HeadBoneEntity(joints[HEAD as usize]),
                LeftLowerLegBoneEntity(joints[SHIN_L as usize]),
            ))
            .id();
        let skin = SkinnedMesh {
            inverse_bindposes: bind,
            joints: joints.to_vec(),
        };
        let part = world
            .spawn((ChildOf(owner), Mesh3d(mesh.clone()), skin.clone()))
            .id();
        let hull = world.spawn((ChildOf(part), Mesh3d(mesh), skin)).id();
        (owner, joints, [part, hull])
    }

    const SIDE: usize = 41;

    /// A dome over the left breast mask, `out` metres above the body, on one joint.
    fn sheet(out: f32, joint: u16) -> Mesh {
        let (mut at, mut normals) = (Vec::new(), Vec::new());
        for i in 0..SIDE * SIDE {
            let grid = |i: usize| (i as f32 / (SIDE - 1) as f32 - 0.5) * 1.6;
            let n = Vec3::new(grid(i % SIDE), grid(i / SIDE), 1.).normalize();
            at.push((CENTRES[0] + n * (0.1 + out) - Vec3::Z * 0.1).to_array());
            normals.push(n.to_array());
        }
        let count = at.len();
        Mesh::new(
            PrimitiveTopology::TriangleList,
            RenderAssetUsages::default(),
        )
        .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, at)
        .with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, normals)
        .with_inserted_attribute(
            Mesh::ATTRIBUTE_JOINT_INDEX,
            VertexAttributeValues::Uint16x4(vec![[joint; 4]; count]),
        )
        .with_inserted_attribute(
            Mesh::ATTRIBUTE_JOINT_WEIGHT,
            vec![[1_f32, 0., 0., 0.]; count],
        )
    }

    /// The dome with a round mask that peaks at 0.15, plus one stray high vertex.
    fn body() -> Mesh {
        let mesh = sheet(0., CHEST);
        let mut mask: Vec<f32> = positions(&mesh)
            .iter()
            .map(|&p| {
                let d = Vec3::from(p).distance(CENTRES[0]);
                0.12 * smoothstep(0.06, 0., d)
            })
            .collect();
        mask[SIDE * SIDE / 2 + 3] = 0.15;
        mesh.with_inserted_attribute(MASKS[0], mask)
    }

    fn app() -> App {
        let mut app = App::new();
        app.init_resource::<Time>()
            .init_resource::<Assets<Mesh>>()
            .init_resource::<Assets<SkinnedMeshInverseBindposes>>();
        register(&mut app);
        app
    }

    fn tick(app: &mut App, joints: [Entity; JOINTS], step: Vec3) {
        for e in joints {
            let mut e = app.world_mut().entity_mut(e);
            let at = e.get::<GlobalTransform>().unwrap().translation();
            e.insert(GlobalTransform::from_translation(at + step));
        }
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(std::time::Duration::from_secs_f64(1. / HZ));
        app.update();
    }

    // Idle breathing and blinks are seeded from entity ids. Taking one here would
    // shift the pose of every avatar, masked or not.
    #[test]
    fn registering_takes_no_entity_id() {
        let mut bare = App::new();
        let mut soft = App::new();
        register(&mut soft);
        assert_eq!(
            soft.world_mut().spawn_empty().id(),
            bare.world_mut().spawn_empty().id()
        );
    }

    fn subset(world: &mut World, skin: &SkinnedMesh, slots: &[usize]) -> SkinnedMesh {
        let mut assets = world.resource_mut::<Assets<SkinnedMeshInverseBindposes>>();
        let bind = assets.get(&skin.inverse_bindposes).unwrap();
        let matrices: Vec<_> = slots.iter().map(|&i| bind[i]).collect();
        SkinnedMesh {
            inverse_bindposes: assets.add(SkinnedMeshInverseBindposes::from(matrices)),
            joints: slots.iter().map(|&i| skin.joints[i]).collect(),
        }
    }

    #[test]
    fn chest_only_mask_uses_an_unmasked_pelvis_in_either_order() {
        for reverse in [false, true] {
            let mut app = app();
            let world = app.world_mut();
            let bare = world
                .resource_mut::<Assets<Mesh>>()
                .add(sheet(0.003, CHEST));
            let (owner, joints, [full, _]) = avatar(world, bare);
            let skin = world.get::<SkinnedMesh>(full).unwrap().clone();
            let chest = subset(world, &skin, &[CHEST as usize]);
            let source = world.resource_mut::<Assets<Mesh>>().add(masked());
            let part = world
                .spawn((ChildOf(owner), Mesh3d(source.clone()), chest))
                .id();
            if reverse {
                world.entity_mut(owner).replace_children(&[part, full]);
            }
            tick(&mut app, joints, Vec3::ZERO);
            for _ in 0..6 {
                tick(&mut app, joints, Vec3::Z * 0.08);
            }
            let world = app.world();
            let soft = world.get::<SoftTissue>(owner).unwrap();
            assert_eq!(soft.frames[PELVIS].0, joints[0]);
            assert_eq!(soft.frames[0].0, joints[CHEST as usize]);
            let posed = &world.get::<Mesh3d>(part).unwrap().0;
            assert_ne!(*posed, source);
            assert_ne!(
                positions(world.resource::<Assets<Mesh>>().get(posed).unwrap())[0],
                REST[0]
            );
        }
    }

    #[test]
    fn reordered_shared_garment_follows_chest_but_not_head_in_either_order() {
        for reverse in [false, true] {
            let mut app = app();
            let world = app.world_mut();
            let masked = world.resource_mut::<Assets<Mesh>>().add(body());
            let (owner, joints, [part, _]) = avatar(world, masked);
            let skin = world.get::<SkinnedMesh>(part).unwrap().clone();
            let swapped = subset(world, &skin, &[0, 2, 1, 3, 4]);
            let source = world
                .resource_mut::<Assets<Mesh>>()
                .add(sheet(0.003, CHEST));
            let [chest, head] = [skin, swapped].map(|s| {
                world
                    .spawn((ChildOf(owner), Mesh3d(source.clone()), s))
                    .id()
            });
            if reverse {
                world
                    .entity_mut(owner)
                    .replace_children(&[head, chest, part]);
            }
            tick(&mut app, joints, Vec3::ZERO);
            for _ in 0..6 {
                tick(&mut app, joints, Vec3::Z * 0.08);
            }
            let world = app.world();
            assert_eq!(world.get::<Mesh3d>(head).unwrap().0, source);
            let posed = &world.get::<Mesh3d>(chest).unwrap().0;
            let meshes = world.resource::<Assets<Mesh>>();
            let centre = SIDE * SIDE / 2;
            assert_ne!(
                positions(meshes.get(posed).unwrap())[centre],
                positions(meshes.get(&source).unwrap())[centre]
            );
        }
    }

    #[test]
    fn palettes_join_through_a_chain_in_any_order() {
        let mut world = World::new();
        let [hips, spine, chest, head, loose] = [(); 5].map(|_| world.spawn_empty().id());
        let skins = [(); 5].map(|_| SkinnedMesh::default());
        let bind = |e: Entity| (e, Mat4::from_translation(Vec3::X * e.index_u32() as f32));
        let links = [
            vec![bind(hips)],
            vec![bind(hips), bind(spine)],
            vec![bind(spine), bind(chest)],
            vec![bind(chest), bind(head)],
            // Shares no joint with the chain, or disagrees about one.
            vec![bind(loose)],
        ];
        let conflict = [bind(head), (hips, Mat4::IDENTITY.mul_scalar(2.))];
        for order in [[0, 1, 2, 3, 4], [4, 3, 2, 1, 0], [3, 0, 4, 2, 1]] {
            let palettes: Vec<_> = (order.iter().zip(&skins))
                .map(|(&i, skin)| Palette {
                    skin,
                    binds: links[i].iter().copied().collect(),
                })
                .collect();
            let mut shared = links[0].iter().copied().collect();
            let accepted = join_all(&palettes, &mut shared);
            assert_eq!(accepted, order.map(|i| i != 4), "{order:?}");
            assert_eq!(shared.len(), 4);
            let odd = Palette {
                skin: &skins[0],
                binds: conflict.iter().copied().collect(),
            };
            assert_eq!(join_all(&[odd], &mut shared), [false]);
        }
    }

    #[test]
    fn hips_only_palette_cannot_bridge_conflicting_chest_binds() {
        let run = |reverse| {
            let mut app = app();
            let world = app.world_mut();
            let sources = [(); 3].map(|_| world.resource_mut::<Assets<Mesh>>().add(masked()));
            let (owner, joints, [part, hull]) = avatar(world, sources[0].clone());
            let skin = world.get::<SkinnedMesh>(part).unwrap().clone();
            let hips = subset(world, &skin, &[0]);
            for e in [part, hull] {
                world.entity_mut(e).insert(hips.clone());
            }
            let first = subset(world, &skin, &[0, 1]);
            let mut second = first.clone();
            let mut assets = world.resource_mut::<Assets<SkinnedMeshInverseBindposes>>();
            let mut matrices = assets.get(&first.inverse_bindposes).unwrap().to_vec();
            matrices[1] = Mat4::IDENTITY;
            second.inverse_bindposes = assets.add(SkinnedMeshInverseBindposes::from(matrices));
            let a = world
                .spawn((ChildOf(owner), Mesh3d(sources[1].clone()), first))
                .id();
            let b = world
                .spawn((ChildOf(owner), Mesh3d(sources[2].clone()), second))
                .id();
            if reverse {
                world.entity_mut(owner).replace_children(&[b, a, part]);
            }
            tick(&mut app, joints, Vec3::ZERO);
            let world = app.world();
            let report = world.get::<SoftTissue>(owner).unwrap().report();
            assert_eq!((report.meshes, report.bound_regions), (2, 3));
            assert_ne!(world.get::<Mesh3d>(part).unwrap().0, sources[0]);
            let first_bound = world.get::<Mesh3d>(a).unwrap().0 != sources[1];
            assert_ne!(first_bound, world.get::<Mesh3d>(b).unwrap().0 != sources[2]);
            first_bound
        };
        assert_eq!(run(false), run(true));
    }

    #[test]
    fn equivalent_masked_skins_move_identically_in_both_hierarchy_orders() {
        let run = |reverse: bool| {
            let mut app = app();
            let world = app.world_mut();
            let sources = [0., 0.5].map(|x| {
                let at = REST.map(|[px, y, z]| [px + x, y, z]);
                world
                    .resource_mut::<Assets<Mesh>>()
                    .add(masked().with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, at.to_vec()))
            });
            let (owner, joints, [first, _]) = avatar(world, sources[0].clone());
            let skin = world.get::<SkinnedMesh>(first).unwrap().clone();
            let mut binds = world.resource_mut::<Assets<SkinnedMeshInverseBindposes>>();
            let copy = binds.get(&skin.inverse_bindposes).unwrap().to_vec();
            let second_skin = SkinnedMesh {
                inverse_bindposes: binds.add(SkinnedMeshInverseBindposes::from(copy.clone())),
                joints: joints.to_vec(),
            };
            assert_ne!(skin.inverse_bindposes, second_skin.inverse_bindposes);
            let partial = SkinnedMesh {
                inverse_bindposes: binds
                    .add(SkinnedMeshInverseBindposes::from(vec![Mat4::IDENTITY])),
                joints: vec![joints[CHEST as usize]],
            };
            let mut different = copy;
            different[0] = Mat4::IDENTITY;
            let foreign = SkinnedMesh {
                inverse_bindposes: binds.add(SkinnedMeshInverseBindposes::from(different)),
                joints: joints.to_vec(),
            };
            let second = world
                .spawn((ChildOf(owner), Mesh3d(sources[1].clone()), second_skin))
                .id();
            let unrelated = world
                .spawn((ChildOf(owner), Mesh3d(sources[0].clone()), foreign))
                .id();
            let third = world.resource_mut::<Assets<Mesh>>().add(masked());
            let no_hips = world
                .spawn((ChildOf(owner), Mesh3d(third.clone()), partial))
                .id();
            // Traverse the two distinct assets in opposite orders even
            // after the unrelated instance is grouped with the first.
            let mut children = [first, unrelated, second, no_hips];
            if reverse {
                children.reverse();
            }
            world.entity_mut(owner).replace_children(&children);

            tick(&mut app, joints, Vec3::ZERO);
            for _ in 0..6 {
                tick(&mut app, joints, Vec3::Z * 0.08);
            }
            let world = app.world();
            let report = world.get::<SoftTissue>(owner).unwrap().report();
            assert_eq!(
                (report.bound_regions, report.vertices, report.meshes),
                (3, 6, 2)
            );
            assert_eq!(report.garments, 0);
            assert_eq!(world.get::<Mesh3d>(unrelated).unwrap().0, sources[0]);
            assert_eq!(world.get::<Mesh3d>(no_hips).unwrap().0, third);
            let at = |h| positions(world.resource::<Assets<Mesh>>().get(h).unwrap());
            let shifts = [first, second].map(|e| {
                let posed = at(world.get::<Mesh3d>(e).unwrap().0.id());
                let rest = at(sources[usize::from(e == second)].id());
                let delta =
                    std::array::from_fn::<_, 5, _>(|i| Vec3::from(posed[i]) - Vec3::from(rest[i]));
                assert_eq!(delta.iter().filter(|&&d| d != Vec3::ZERO).count(), 3);
                delta
            });
            (
                report
                    .regions
                    .iter()
                    .map(|r| r.vertices)
                    .collect::<Vec<_>>(),
                shifts,
            )
        };
        assert_eq!(run(false), run(true));
    }

    #[test]
    fn a_masked_avatar_binds_moves_its_own_copy_and_restores_the_asset() {
        let mut app = app();
        let source = app.world_mut().resource_mut::<Assets<Mesh>>().add(masked());
        let (owner, joints, drawn) = avatar(app.world_mut(), source.clone());
        let handle = |app: &App, e: Entity| app.world().get::<Mesh3d>(e).unwrap().0.clone();
        tick(&mut app, joints, Vec3::ZERO);
        let posed = handle(&app, drawn[0]);
        assert!(posed != source && handle(&app, drawn[1]) == posed);
        let read = |app: &App, h: &Handle<Mesh>| {
            positions(app.world().resource::<Assets<Mesh>>().get(h).unwrap()).to_vec()
        };
        assert_eq!(read(&app, &posed), REST);

        for _ in 0..6 {
            tick(&mut app, joints, Vec3::Z * 0.08);
        }
        let live = read(&app, &posed);
        assert!(live[0] != REST[0] && live[1] != REST[1] && live[3] != REST[3]);
        assert_eq!([live[2], live[4]], [REST[2], REST[4]]);
        assert_eq!(read(&app, &source), REST);
        let report = app.world().get::<SoftTissue>(owner).unwrap().report();
        assert_eq!(
            (report.bound_regions, report.vertices, report.meshes),
            (3, 3, 1)
        );
        for r in &report.regions {
            assert_eq!(r.peak_mm > 0., r.vertices > 0, "{}", r.name);
        }

        for _ in 0..240 {
            tick(&mut app, joints, Vec3::ZERO);
        }
        assert_eq!(read(&app, &posed), REST);
        // A resting body uploads nothing.
        let uploads = |app: &App| app.world().get::<SoftTissue>(owner).unwrap().uploads;
        let before = uploads(&app);
        tick(&mut app, joints, Vec3::ZERO);
        assert_eq!(uploads(&app), before);

        app.world_mut().entity_mut(owner).remove::<Initialized>();
        app.update();
        assert!(app.world().get::<SoftTissue>(owner).is_none());
        assert_eq!(drawn.map(|e| handle(&app, e)), [source.clone(), source]);
    }

    /// `--render-qa-part fit` holds the clock for its stills. Nothing may upload a
    /// mesh between them, even in mid swing or when the pose moves.
    #[test]
    fn a_held_clock_freezes_the_tissue_and_its_mesh() {
        let mut app = app();
        let source = app.world_mut().resource_mut::<Assets<Mesh>>().add(masked());
        let (owner, joints, drawn) = avatar(app.world_mut(), source);
        for i in 0..7 {
            tick(&mut app, joints, Vec3::Z * if i == 0 { 0. } else { 0.08 });
        }
        let read = |app: &App| {
            let meshes = app.world().resource_ref::<Assets<Mesh>>();
            let mesh = &app.world().get::<Mesh3d>(drawn[0]).unwrap().0;
            (
                positions(meshes.get(mesh).unwrap()).to_vec(),
                app.world().get::<SoftTissue>(owner).unwrap().uploads,
                meshes.last_changed(),
            )
        };
        let still = read(&app);
        assert!(still.0 != REST && still.1 > 0);
        for i in 0..30 {
            if i == 15 {
                for e in joints {
                    let mut e = app.world_mut().entity_mut(e);
                    let at = e.get::<GlobalTransform>().unwrap().translation();
                    e.insert(GlobalTransform::from_translation(at + Vec3::Y * 0.05));
                }
            }
            app.world_mut()
                .resource_mut::<Time>()
                .advance_by(std::time::Duration::ZERO);
            app.update();
            assert!(read(&app) == still, "moved on held frame {i}");
        }
        tick(&mut app, joints, Vec3::Z * 0.08);
        assert!(
            read(&app).1 > still.1,
            "stayed frozen with the clock running"
        );
    }

    #[test]
    fn an_avatar_without_masks_keeps_its_mesh_and_gains_no_state() {
        let mut app = app();
        let mut bare = masked();
        for m in MASKS {
            bare.remove_attribute(m);
        }
        let zero = masked()
            .with_inserted_attribute(MASKS[0], vec![0_f32; 5])
            .with_inserted_attribute(MASKS[1], vec![0_f32; 5])
            .with_inserted_attribute(MASKS[BELLY_REGION], vec![0_f32; 5]);
        for mesh in [bare, zero] {
            let source = app.world_mut().resource_mut::<Assets<Mesh>>().add(mesh);
            let (owner, joints, drawn) = avatar(app.world_mut(), source.clone());
            for _ in 0..10 {
                tick(&mut app, joints, Vec3::Z * 0.08);
            }
            assert!(app.world().get::<SoftTissue>(owner).is_none());
            for e in drawn {
                assert_eq!(app.world().get::<Mesh3d>(e).unwrap().0, source);
            }
        }
        assert_eq!(app.world().resource::<Assets<Mesh>>().len(), 2);
    }

    #[test]
    fn the_hashed_field_matches_a_full_search_and_fades_slowly_enough() {
        let mut own = vec![authored(&body())];
        normalize(&mut own);
        let top = own[0].iter().map(|v| v.weights[0]).fold(0., f32::max);
        assert!((top - 1.).abs() < 1e-6);
        // The stray vertex does not hold the rest of the region down.
        let broad = own[0].iter().filter(|v| v.weights[0] > 0.6).count();
        assert!(broad > 30, "{broad}");

        let field = Field::new(0, &own);
        let mut seed = 7_u32;
        let mut noise = || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 8) as f32 / (1 << 24) as f32 - 0.5
        };
        let (mut last, mut reached) = (None, 0);
        for _ in 0..4000 {
            let p = CENTRES[0] + Vec3::new(noise(), noise(), noise()) * 0.2;
            let full = own[0]
                .iter()
                .filter(|v| v.rest.distance(p) <= REACH_M)
                .map(|v| v.weights[0] - SPECS[0].fade(v.rest.distance(p)))
                .fold(0., f32::max);
            let w = field.at(p);
            assert!((w - full).abs() < 1e-6, "{p}: {w} {full}");
            reached += usize::from(w > 0.);
            if let Some((q, v)) = last.replace((p, w)) {
                let slope = CLOSING / (SPECS[0].surface_mm * 1e-3);
                assert!((w - v).abs() <= slope * p.distance(q) + 0.01);
            }
        }
        assert!(reached > 100, "{reached}");
        for spec in &SPECS {
            assert!(spec.fade(0.) == 0. && spec.fade(REACH_M) > 0.99);
        }
    }

    #[test]
    fn garments_follow_the_body_and_hair_boots_and_far_cloth_do_not() {
        const LAYERS: [(f32, u16); 6] = [
            (0.003, CHEST),
            (0.008, SKIRT),
            // Farther out than the reach.
            (0.032, CHEST),
            // Close, but hair and a boot.
            (0.006, HEAD),
            (0.006, SHIN_L),
            (0.012, CHEST),
        ];
        let mut app = app();
        let add = |app: &mut App, mesh| app.world_mut().resource_mut::<Assets<Mesh>>().add(mesh);
        let source = add(&mut app, body());
        let (owner, joints, drawn) = avatar(app.world_mut(), source);
        let skin = app.world().get::<SkinnedMesh>(drawn[0]).unwrap().clone();
        let cloth = LAYERS.map(|(out, joint)| {
            let source = add(&mut app, sheet(out, joint));
            // Each garment brings its own copy of the bind poses, as some files do.
            let mut binds = app
                .world_mut()
                .resource_mut::<Assets<SkinnedMeshInverseBindposes>>();
            let copy = binds.get(&skin.inverse_bindposes).unwrap().to_vec();
            let skin = SkinnedMesh {
                inverse_bindposes: binds.add(SkinnedMeshInverseBindposes::from(copy)),
                joints: skin.joints.clone(),
            };
            let e = app
                .world_mut()
                .spawn((ChildOf(owner), Mesh3d(source.clone()), skin))
                .id();
            (e, source)
        });
        // The same cloth bound in another pose has other coordinates.
        let source = add(&mut app, sheet(0.003, CHEST));
        let bind = app
            .world_mut()
            .resource_mut::<Assets<SkinnedMeshInverseBindposes>>()
            .add(SkinnedMeshInverseBindposes::from(
                [Mat4::IDENTITY; JOINTS].to_vec(),
            ));
        let skin = SkinnedMesh {
            inverse_bindposes: bind,
            joints: joints.to_vec(),
        };
        let foreign = app
            .world_mut()
            .spawn((ChildOf(owner), Mesh3d(source.clone()), skin))
            .id();

        tick(&mut app, joints, Vec3::ZERO);
        let handle = |app: &App, e: Entity| app.world().get::<Mesh3d>(e).unwrap().0.clone();
        let read = |app: &App, e: Entity| {
            let meshes = app.world().resource::<Assets<Mesh>>();
            positions(meshes.get(&handle(app, e)).unwrap()).to_vec()
        };
        assert_eq!(handle(&app, foreign), source);
        for (i, (e, source)) in cloth.iter().enumerate() {
            assert_eq!(handle(&app, *e) != *source, [0, 1, 5].contains(&i), "{i}");
        }
        let report = app.world().get::<SoftTissue>(owner).unwrap().report();
        assert_eq!((report.meshes, report.garments), (4, 3));

        let at_rest = read(&app, drawn[0]);
        let rests = cloth.each_ref().map(|(e, _)| read(&app, *e));
        // Up and down, across and into the body, with a hard stop after each.
        let moves = [Vec3::Y, Vec3::NEG_Y, Vec3::Z, Vec3::NEG_Z, Vec3::ONE];
        let (mut body_peak, mut cloth_peak) = (0_f32, [0_f32; 6]);
        for step in moves.iter().flat_map(|m| [*m * 0.07, Vec3::ZERO]) {
            for _ in 0..12 {
                tick(&mut app, joints, step);
                let body = read(&app, drawn[0]);
                let shift = |now: &[[f32; 3]], rest: &[[f32; 3]], i: usize| {
                    Vec3::from(now[i]) - Vec3::from(rest[i])
                };
                for (l, (e, _)) in cloth.iter().enumerate() {
                    let now = read(&app, *e);
                    for i in 0..SIDE * SIDE {
                        let (skin, over) = (shift(&body, &at_rest, i), shift(&now, &rests[l], i));
                        body_peak = body_peak.max(skin.length());
                        cloth_peak[l] = cloth_peak[l].max(over.length());
                        assert!(over.length() <= 0.014 && skin.length() <= 0.014);
                        if [0, 1, 5].contains(&l) {
                            // Cloth never drops through the skin below it.
                            let gap = Vec3::from(rests[l][i]) - Vec3::from(at_rest[i]);
                            let left = (gap + over - skin).dot(gap) / gap.length_squared();
                            assert!(left > 1. - CLOSING - 0.01, "layer {l}, {i}: {left}");
                        }
                    }
                }
            }
        }
        println!("body {body_peak}, cloth {cloth_peak:?}");
        assert!(body_peak > 5e-3);
        assert!(cloth_peak[0] > 0.85 * body_peak && cloth_peak[1] > 0.6 * body_peak);
        assert_eq!([cloth_peak[2], cloth_peak[3], cloth_peak[4]], [0.; 3]);
        for _ in 0..240 {
            tick(&mut app, joints, Vec3::ZERO);
        }
        assert_eq!(read(&app, drawn[0]), at_rest);
        for ((e, _), rest) in cloth.iter().zip(&rests) {
            assert_eq!(read(&app, *e), *rest);
        }

        app.world_mut().entity_mut(owner).remove::<Initialized>();
        app.update();
        for (e, source) in &cloth {
            assert_eq!(handle(&app, *e), *source);
        }
    }

    #[test]
    fn the_layer_check_reports_cloth_that_does_not_follow() {
        let (skin, cloth) = (body(), sheet(0.004, CHEST));
        let mut own = vec![authored(&skin)];
        normalize(&mut own);
        let fields: Vec<Field> = (0..REGIONS).map(|r| Field::new(r, &own)).collect();
        let torso = vec![Shares::default(); SIDE * SIDE];
        let inner = follow(&skin, &torso, &fields, own.remove(0));
        let outer = follow(&cloth, &torso, &fields, Vec::new());
        let mut offsets = [Vec3::ZERO; REGIONS];
        offsets[0] = Vec3::Z * 0.014;
        for (outer, crosses) in [(&outer[..], false), (&[], true)] {
            let mut layers = Layers::new(&[(&skin, &inner, &torso), (&cloth, outer, &torso)]);
            assert!(layers.pairs.len() > 100);
            layers.measure(&offsets);
            assert_eq!(layers.crossed > 0, crosses, "{}", layers.least_open);
        }
    }

    #[test]
    fn arms_shins_and_the_other_leg_take_no_motion() {
        let clear = Shares::default();
        assert!((0..REGIONS).all(|r| clear.gate(r) == 1.));
        for foreign in [Shares { head: 1., ..clear }, Shares { limb: 0.8, ..clear }] {
            assert!((0..REGIONS).all(|r| foreign.gate(r) == 0.));
        }
        let left = Shares {
            legs: [1., 0.],
            ..clear
        };
        let open = std::array::from_fn(|r| left.gate(r));
        assert_eq!(open, [1., 1., 1., 0., 1., 0., 1., 0., 1.]);
    }

    #[test]
    fn baked_weights_match_the_cpu_solver_within_a_twentieth_of_a_millimetre() {
        // A masked body, the garments over it and random overlaps of all regions.
        let (skin, cloth) = (body(), sheet(0.004, CHEST));
        let mut own = vec![authored(&skin)];
        normalize(&mut own);
        let fields: Vec<Field> = (0..REGIONS).map(|r| Field::new(r, &own)).collect();
        let torso = vec![Shares::default(); SIDE * SIDE];
        let inner = follow(&skin, &torso, &fields, own.remove(0));
        let outer = follow(&cloth, &torso, &fields, Vec::new());
        let mut seed = 11_u32;
        let mut noise = || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 8) as f32 / (1 << 24) as f32
        };
        let mixed: Vec<Vertex> = (0..SIDE * SIDE)
            .step_by(2)
            .map(|index| {
                let mut v = Vertex {
                    index,
                    rest: positions(&skin)[index].into(),
                    weights: std::array::from_fn(|_| noise()),
                };
                v.share();
                v
            })
            .collect();
        let limits: Offsets = extreme();
        assert!(limits.iter().zip(&SPECS).all(|(o, s)| {
            // The midline bound shortens an inner thigh that leans inward.
            o.length() > s.surface_mm * 0.5e-3 && o.length() <= s.surface_mm * 1.0001e-3
        }));
        let mut worst = 0_f32;
        for (mesh, vertices) in [(&skin, inner), (&cloth, outer), (&skin, mixed)] {
            assert!(vertices.len() > 100);
            let mut mesh = mesh.clone();
            bake(&mut mesh, &vertices);
            let mut moving = vertices.iter().peekable();
            for index in 0..SIDE * SIDE {
                let cpu = moving
                    .next_if(|v| v.index == index)
                    .map_or(Vec3::ZERO, |v| v.shift(&limits));
                worst = worst.max(shader_shift(&mesh, index, &limits).distance(cpu));
            }
        }
        println!("largest difference {} mm", worst * 1e3);
        assert!(worst < 0.05e-3, "{worst}");
        assert!(worst < 0.002e-3, "worse than 16-bit lanes explain: {worst}");
    }

    #[test]
    fn the_shader_reads_the_baked_lanes_in_region_order() {
        let shader = include_str!("../silk.wesl");
        for r in 0..REGIONS {
            let lane = ["a", "b", "c"][r / 4];
            let axis = ["x", "y", "z", "w"][r % 4];
            let term = format!("w.{lane}.{axis}*soft[{r}].xyz");
            assert_eq!(shader.matches(&term).count(), 1, "{term}");
        }
        assert!(shader.contains(&format!("soft: array<vec4<f32>, {REGIONS}>;")));
        for (i, lane) in ["a: vec4", "b: vec4", "c: vec2"].iter().enumerate() {
            let input = format!("@location({}) {lane}<f32>,", FIRST_LOCATION as usize + i);
            assert!(shader.contains(&input), "{input}");
        }
        // Every entry point of the color, depth and shadow passes sets the shift.
        assert_eq!(shader.matches("@vertex fn vertex(").count(), 4);
        assert_eq!(shader.matches("soft_shift = soften(weights);").count(), 4);
        assert_eq!(shader.matches("v.position += soft_shift;").count(), 2);
    }

    #[test]
    fn a_silk_avatar_moves_through_one_small_buffer_and_never_touches_its_meshes() {
        #[derive(Resource, Default)]
        struct Changed(usize);
        // The renderer only sends a mesh again after its asset was changed.
        let mut app = app();
        app.init_resource::<Assets<Silk>>()
            .init_resource::<Assets<ShaderBuffer>>()
            .init_resource::<Changed>();
        app.add_systems(
            Last,
            |meshes: Res<Assets<Mesh>>, mut changed: ResMut<Changed>| {
                changed.0 += usize::from(meshes.is_changed());
            },
        );
        let source = app.world_mut().resource_mut::<Assets<Mesh>>().add(masked());
        let (owner, joints, drawn) = avatar(app.world_mut(), source.clone());
        let silks = drawn.map(|e| {
            let silk = app
                .world_mut()
                .resource_mut::<Assets<Silk>>()
                .add(Silk::default());
            app.world_mut()
                .entity_mut(e)
                .insert(MeshMaterial3d(silk.clone()));
            silk
        });
        let soft = |app: &App, silk: &Handle<Silk>| {
            let silks = app.world().resource::<Assets<Silk>>();
            silks.get(silk).unwrap().soft.clone()
        };
        tick(&mut app, joints, Vec3::ZERO);
        let loaded = app.world().resource::<Changed>().0;
        let buffer = soft(&app, &silks[0]);
        assert!(buffer != Handle::default() && soft(&app, &silks[1]) == buffer);
        let posed = app.world().get::<Mesh3d>(drawn[0]).unwrap().0.clone();
        assert!(posed != source);

        let state = |app: &App| {
            let soft = app.world().get::<SoftTissue>(owner).unwrap();
            (soft.uploads, soft.offset_uploads)
        };
        let rows = |app: &mut App| {
            let mut buffers = app.world_mut().resource_mut::<Assets<ShaderBuffer>>();
            let mut buffer = buffers.get_mut(&buffer).unwrap();
            buffer.cast_slice_mut::<Vec4>().unwrap().to_vec()
        };
        for _ in 0..6 {
            tick(&mut app, joints, Vec3::Z * 0.08);
        }
        let shown = app.world().get::<SoftTissue>(owner).unwrap().shown;
        assert!(shown[0].length() > 1e-3);
        assert_eq!(rows(&mut app), shown.map(|o| o.extend(0.)));
        assert!(state(&app).0 == 0 && state(&app).1 > 3);
        // Weights are not kept on the CPU, so an undrawn peak is not reported as zero.
        let report = app.world().get::<SoftTissue>(owner).unwrap().report();
        assert_eq!((report.vertices, report.gpu_meshes), (3, 1));
        assert!(report.peak_drawn_mm.is_none() && report.max_surface_mm > 1.);

        for _ in 0..240 {
            tick(&mut app, joints, Vec3::ZERO);
        }
        assert_eq!(rows(&mut app), [Vec4::ZERO; REGIONS]);
        let resting = state(&app);
        tick(&mut app, joints, Vec3::ZERO);
        assert_eq!(state(&app), resting);
        // Loading and binding changed them. Not one of the 248 later ticks did.
        assert_eq!(app.world().resource::<Changed>().0, loaded);
        let meshes = app.world().resource::<Assets<Mesh>>();
        assert_eq!(positions(meshes.get(&posed).unwrap()), REST);

        app.world_mut().entity_mut(owner).remove::<Initialized>();
        app.update();
        for (e, silk) in drawn.iter().zip(&silks) {
            assert_eq!(app.world().get::<Mesh3d>(*e).unwrap().0, source);
            assert_eq!(soft(&app, silk), Handle::default());
        }
    }

    #[test]
    fn one_part_on_another_material_keeps_the_pair_on_the_cpu() {
        let mut app = app();
        app.init_resource::<Assets<Silk>>()
            .init_resource::<Assets<ShaderBuffer>>();
        let source = app.world_mut().resource_mut::<Assets<Mesh>>().add(masked());
        let (owner, joints, drawn) = avatar(app.world_mut(), source);
        let silk = app
            .world_mut()
            .resource_mut::<Assets<Silk>>()
            .add(Silk::default());
        app.world_mut()
            .entity_mut(drawn[0])
            .insert(MeshMaterial3d(silk));
        tick(&mut app, joints, Vec3::ZERO);
        for _ in 0..6 {
            tick(&mut app, joints, Vec3::Z * 0.08);
        }
        let soft = app.world().get::<SoftTissue>(owner).unwrap();
        assert!(soft.uploads > 3 && soft.offset_uploads == 0);
        assert_eq!(soft.report().gpu_meshes, 0);
    }

    // The renderer picks up changed meshes there. Later writes show one frame late.
    #[test]
    fn meshes_are_written_before_asset_events_go_out() {
        #[derive(Resource, Default)]
        struct Seen(u64);
        let mut app = app();
        app.init_resource::<Seen>().add_systems(
            PostUpdate,
            (|soft: Query<&SoftTissue>, mut seen: ResMut<Seen>| {
                seen.0 = soft.iter().map(|s| s.uploads).sum();
            })
            .in_set(bevy::asset::AssetEventSystems),
        );
        let source = app.world_mut().resource_mut::<Assets<Mesh>>().add(masked());
        let (owner, joints, _) = avatar(app.world_mut(), source);
        tick(&mut app, joints, Vec3::ZERO);
        for _ in 0..6 {
            tick(&mut app, joints, Vec3::Z * 0.08);
            let drawn = app.world().get::<SoftTissue>(owner).unwrap().uploads;
            assert_eq!(app.world().resource::<Seen>().0, drawn);
        }
        assert!(app.world().resource::<Seen>().0 > 3);
    }

    #[test]
    fn the_gltf_reader_loads_all_nine_masks_by_their_file_names() {
        let attributes: serde_json::Map<_, _> =
            MASKS.iter().map(|m| (m.name.into(), 0.into())).collect();
        let json = serde_json::json!({
            "asset":{"version":"2.0"}, "buffers":[{"byteLength":8}],
            "bufferViews":[{"buffer":0,"byteLength":8}],
            "accessors":[{"bufferView":0,"componentType":5126,"count":2,"type":"SCALAR"}],
            "meshes":[{"primitives":[{"attributes":attributes}]}]
        });
        let file = Gltf::from_slice_without_validation(json.to_string().as_bytes()).unwrap();
        let data = vec![
            [0.25_f32, 0.5]
                .iter()
                .flat_map(|f| f.to_le_bytes())
                .collect(),
        ];
        let known = gltf_plugin().custom_vertex_attributes;
        let mut loaded: Vec<_> = file
            .meshes()
            .flat_map(|m| m.primitives().collect::<Vec<_>>())
            .flat_map(|p| p.attributes().collect::<Vec<_>>())
            .map(|(semantic, accessor)| {
                let name = semantic.to_string();
                let (mask, values) =
                    convert_attribute(semantic, accessor, &data, &known, false).unwrap();
                assert_eq!(mask.name, name);
                assert!(matches!(values, VertexAttributeValues::Float32(v) if v == [0.25, 0.5]));
                name
            })
            .collect();
        loaded.sort();
        let mut names = MASKS.map(|m| m.name).to_vec();
        names.sort();
        assert_eq!(loaded, names);
        let mut ids = MASKS.map(|m| m.id).to_vec();
        ids.dedup();
        assert_eq!(ids.len(), REGIONS);
    }

    #[test]
    fn cpu_soft_tissue_restores_neutral_once_on_far_lod_and_resumes_on_near() {
        let mut app = app();
        let source = app.world_mut().resource_mut::<Assets<Mesh>>().add(masked());
        let (owner, joints, drawn) = avatar(app.world_mut(), source);
        let eye = app
            .world_mut()
            .spawn((Camera3d::default(), GlobalTransform::from_xyz(0., 1., 3.)))
            .id();
        tick(&mut app, joints, Vec3::ZERO);
        let posed = app.world().get::<Mesh3d>(drawn[0]).unwrap().0.clone();
        let read = |app: &App| {
            let meshes = app.world().resource::<Assets<Mesh>>();
            positions(meshes.get(&posed).unwrap()).to_vec()
        };

        // Drive motion at near distance so CPU soft tissue deforms the mesh.
        for _ in 0..6 {
            tick(&mut app, joints, Vec3::Z * 0.08);
        }
        assert_ne!(read(&app), REST);
        let uploads_near = app.world().get::<SoftTissue>(owner).unwrap().uploads;
        assert!(uploads_near > 3);

        // Move camera past LOD_FAR_M (16 m): restores neutral once, then skips every write.
        *app.world_mut().get_mut::<GlobalTransform>(eye).unwrap() =
            GlobalTransform::from_xyz(0., 1., LOD_FAR_M + 5.);
        tick(&mut app, joints, Vec3::Z * 0.08);
        assert_eq!(read(&app), REST, "entering far tier must restore neutral");
        let uploads_after_restore = app.world().get::<SoftTissue>(owner).unwrap().uploads;
        assert_eq!(uploads_after_restore, uploads_near + 1);
        for _ in 0..30 {
            tick(&mut app, joints, Vec3::Z * 0.08);
        }
        assert_eq!(
            app.world().get::<SoftTissue>(owner).unwrap().uploads,
            uploads_after_restore,
            "far-tier CPU soft tissue must skip mesh rewrites"
        );

        // Return to near distance (< LOD_NEAR_M): resumes cleanly on motion.
        *app.world_mut().get_mut::<GlobalTransform>(eye).unwrap() =
            GlobalTransform::from_xyz(0., 1., LOD_NEAR_M - 5.);
        for _ in 0..6 {
            tick(&mut app, joints, Vec3::Z * 0.08);
        }
        assert_ne!(
            read(&app),
            REST,
            "returning to near tier must resume motion"
        );
        assert!(app.world().get::<SoftTissue>(owner).unwrap().uploads > uploads_after_restore);

        // Swapping Mesh3d to a medium/far LOD mesh handle also gates CPU writes even at near distance.
        let lod_handle = app.world_mut().resource_mut::<Assets<Mesh>>().add(masked());
        for e in drawn {
            app.world_mut().get_mut::<Mesh3d>(e).unwrap().0 = lod_handle.clone();
        }
        tick(&mut app, joints, Vec3::Z * 0.08);
        assert_eq!(read(&app), REST);
        let uploads_after_swap = app.world().get::<SoftTissue>(owner).unwrap().uploads;
        for _ in 0..20 {
            tick(&mut app, joints, Vec3::Z * 0.08);
        }
        assert_eq!(
            app.world().get::<SoftTissue>(owner).unwrap().uploads,
            uploads_after_swap,
            "swapped LOD handle must skip CPU mesh rewrites"
        );
    }

    #[test]
    fn gpu_soft_tissue_sleeps_without_buffer_uploads_and_wakes_on_motion() {
        #[derive(Resource, Default)]
        struct BufferWrites(usize);

        let mut app = app();
        app.init_resource::<Assets<Silk>>()
            .init_resource::<Assets<ShaderBuffer>>()
            .init_resource::<BufferWrites>();
        app.add_systems(
            Last,
            |buffers: Res<Assets<ShaderBuffer>>, mut writes: ResMut<BufferWrites>| {
                writes.0 += usize::from(buffers.is_changed());
            },
        );
        let source = app.world_mut().resource_mut::<Assets<Mesh>>().add(masked());
        let (owner, joints, drawn) = avatar(app.world_mut(), source);
        for e in drawn {
            let silk = app
                .world_mut()
                .resource_mut::<Assets<Silk>>()
                .add(Silk::default());
            app.world_mut().entity_mut(e).insert(MeshMaterial3d(silk));
        }

        // Excite, then rest until settled and asleep.
        tick(&mut app, joints, Vec3::ZERO);
        for _ in 0..6 {
            tick(&mut app, joints, Vec3::Z * 0.08);
        }
        for _ in 0..240 {
            tick(&mut app, joints, Vec3::ZERO);
        }
        let soft = app.world().get::<SoftTissue>(owner).unwrap();
        assert!(soft.sleep.asleep, "resting GPU soft tissue should sleep");
        let uploads_before = soft.offset_uploads;
        let writes_before = app.world().resource::<BufferWrites>().0;

        // Sub-threshold idle jitter stays asleep with 0 ShaderBuffer uploads.
        for i in 0..60 {
            let dir = if i % 2 == 0 { 1. } else { -1. };
            tick(&mut app, joints, Vec3::X * dir * 1e-4);
        }
        let soft = app.world().get::<SoftTissue>(owner).unwrap();
        assert!(soft.sleep.asleep);
        assert_eq!(soft.offset_uploads, uploads_before);
        assert_eq!(app.world().resource::<BufferWrites>().0, writes_before);

        // Motion wakes GPU soft tissue immediately and resumes buffer uploads.
        for _ in 0..4 {
            tick(&mut app, joints, Vec3::Z * 0.08);
        }
        let soft = app.world().get::<SoftTissue>(owner).unwrap();
        assert!(!soft.sleep.asleep);
        assert!(soft.offset_uploads > uploads_before);
        assert!(app.world().resource::<BufferWrites>().0 > writes_before);
    }

    #[test]
    fn mixed_gpu_cpu_avatar_restores_biased_cpu_offsets_when_returning_near_while_asleep() {
        let mut app = app();
        app.init_resource::<Assets<Silk>>()
            .init_resource::<Assets<ShaderBuffer>>();

        // Build a rig with hips + both thighs so hip flexion creates a steady-state belly bias.
        let world = app.world_mut();
        let origins = [
            Vec3::new(0., 0.9, 0.),
            Vec3::new(0., 1.1, 0.),
            Vec3::new(0.08, 0.85, 0.),
            Vec3::new(-0.08, 0.85, 0.),
        ];
        let joints = origins.map(|o| world.spawn(GlobalTransform::from_translation(o)).id());
        let bind = world
            .resource_mut::<Assets<SkinnedMeshInverseBindposes>>()
            .add(SkinnedMeshInverseBindposes::from(
                origins.map(|o| Mat4::from_translation(-o)).to_vec(),
            ));
        let owner = world
            .spawn((
                VrmHandle(default()),
                Initialized,
                HipsBoneEntity(joints[0]),
                ChestBoneEntity(joints[1]),
                LeftUpperLegBoneEntity(joints[2]),
                RightUpperLegBoneEntity(joints[3]),
            ))
            .id();
        let skin = SkinnedMesh {
            inverse_bindposes: bind,
            joints: joints.to_vec(),
        };
        let gpu_source = world.resource_mut::<Assets<Mesh>>().add(masked());
        let cpu_source = world.resource_mut::<Assets<Mesh>>().add(masked());
        let silk = world.resource_mut::<Assets<Silk>>().add(Silk::default());
        let gpu_part = world
            .spawn((
                ChildOf(owner),
                Mesh3d(gpu_source),
                MeshMaterial3d(silk),
                skin.clone(),
            ))
            .id();
        let cpu_part = world.spawn((ChildOf(owner), Mesh3d(cpu_source), skin)).id();

        // Start far (20 m) with flexed hips (crouch/sit steady-state bias).
        let eye = world
            .spawn((Camera3d::default(), GlobalTransform::from_xyz(0., 1., 20.)))
            .id();
        let hip_bend = Quat::from_rotation_x(-1.6);
        for leg in [joints[2], joints[3]] {
            let at = world.get::<GlobalTransform>(leg).unwrap().translation();
            world.entity_mut(leg).insert(GlobalTransform::from(
                Transform::from_translation(at).with_rotation(hip_bend),
            ));
        }

        let step = |app: &mut App| {
            app.world_mut()
                .resource_mut::<Time>()
                .advance_by(std::time::Duration::from_secs_f64(1. / HZ));
            app.update();
        };

        // Step until settled and asleep while far.
        for _ in 0..240 {
            step(&mut app);
        }
        let cpu_posed = app.world().get::<Mesh3d>(cpu_part).unwrap().0.clone();
        let gpu_posed = app.world().get::<Mesh3d>(gpu_part).unwrap().0.clone();
        assert_ne!(cpu_posed, gpu_posed);

        let soft = app.world().get::<SoftTissue>(owner).unwrap();
        assert!(soft.gpu.is_some());
        assert!(soft.far);
        assert!(
            soft.sleep.asleep,
            "mixed avatar holding steady flexion at 20 m should be asleep"
        );
        let live_belly = soft.shown[BELLY_REGION];
        assert!(
            live_belly.length() > 1e-4,
            "expected non-zero hip-flexion belly bias, got {live_belly:?}"
        );
        // CPU mesh stays neutral while far.
        assert_eq!(
            positions(
                app.world()
                    .resource::<Assets<Mesh>>()
                    .get(&cpu_posed)
                    .unwrap()
            ),
            REST
        );
        let uploads_far = soft.uploads;

        // Move camera to 5 m while the avatar remains completely motionless.
        *app.world_mut().get_mut::<GlobalTransform>(eye).unwrap() =
            GlobalTransform::from_xyz(0., 1., 5.);
        step(&mut app);

        let soft = app.world().get::<SoftTissue>(owner).unwrap();
        assert!(!soft.far);
        assert!(
            soft.uploads > uploads_far,
            "returning near must rewrite CPU mesh with live biased offsets"
        );
        let cpu_positions = positions(
            app.world()
                .resource::<Assets<Mesh>>()
                .get(&cpu_posed)
                .unwrap(),
        );
        assert_ne!(
            cpu_positions, REST,
            "CPU mesh must not stay stuck at neutral after returning near"
        );
        let cpu_vertex = soft
            .parts
            .iter()
            .find(|p| !p.gpu)
            .unwrap()
            .vertices
            .iter()
            .find(|v| v.index == 3)
            .unwrap();
        let expected_shift = cpu_vertex.shift(&soft.shown);
        let drawn_shift = Vec3::from(cpu_positions[3]) - Vec3::from(REST[3]);
        assert!(
            expected_shift.length() > 1e-4 && drawn_shift.distance(expected_shift) < 1e-6,
            "CPU shift {drawn_shift:?} must match live solver offset {expected_shift:?}"
        );
    }
}
