//! Nine damped regions on a skinned mesh that carries authored `_SOFT_*` masks.
//!
//! Each region is one damped spring at the weighted centre of its mask, solved at
//! 60 Hz in mesh bind space. The result moves a private copy of the mesh before
//! GPU skinning, so every material draws it. Nothing here reaches the simulation.
use super::{
    STEP_S,
    clock::{Anchor, Clock, basis},
    render,
};
use bevy::{
    gltf::GltfPlugin,
    mesh::{
        MeshVertexAttribute, VertexAttributeValues, VertexFormat,
        skinning::{SkinnedMesh, SkinnedMeshInverseBindposes},
    },
    prelude::*,
};
use bevy_vrm1::prelude::*;
use std::f32::consts::TAU;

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
/// Surface change worth uploading the mesh again for.
const VISIBLE_M: f32 = 5e-6;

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
    /// Must stay within the travel that the mask was authored for: 25.8 mm breast,
    /// 21.0 glute, 13.9 inner thigh, 15.7 outer thigh and 20.5 belly. The exporter
    /// scales weights so that this travel uses at most half the gap to the next layer.
    limit_mm: f32,
    /// Offsets at full hip bend, full knee bend and full impact. X points outward.
    hip_mm: Vec3,
    knee_mm: Vec3,
    impact_mm: Vec3,
}

const BREAST: Spec = Spec {
    bones: &[Bone::UpperChest, Bone::Chest, Bone::Spine],
    hz: Vec3::new(4.2, 3.4, 4.),
    damping: 0.55,
    gain: 0.35,
    limit_mm: 22.,
    hip_mm: Vec3::ZERO,
    knee_mm: Vec3::ZERO,
    impact_mm: Vec3::new(1.5, 0., -2.),
};
const GLUTE: Spec = Spec {
    bones: &[Bone::Hips],
    hz: Vec3::new(5., 4.2, 4.8),
    damping: 0.65,
    gain: 0.32,
    limit_mm: 18.,
    hip_mm: Vec3::new(1., -1.5, 3.),
    knee_mm: Vec3::ZERO,
    impact_mm: Vec3::new(2., 0., 1.5),
};
const fn inner(bones: &'static [Bone]) -> Spec {
    Spec {
        bones,
        hz: Vec3::new(6.2, 5.6, 6.),
        damping: 0.72,
        gain: 0.3,
        limit_mm: 13.5,
        hip_mm: Vec3::new(1.5, 0., -1.5),
        knee_mm: Vec3::new(0., 1., 0.),
        impact_mm: Vec3::new(1., 0., 0.),
    }
}
const fn outer(bones: &'static [Bone]) -> Spec {
    Spec {
        bones,
        hz: Vec3::new(5.6, 5., 5.4),
        damping: 0.7,
        gain: 0.32,
        limit_mm: 15.,
        hip_mm: Vec3::new(3., 0., 0.),
        knee_mm: Vec3::new(0.5, 0., 1.),
        impact_mm: Vec3::new(2.5, 0., 0.),
    }
}
const BELLY: Spec = Spec {
    bones: &[Bone::Spine, Bone::Hips],
    hz: Vec3::new(4.8, 4., 4.4),
    damping: 0.68,
    gain: 0.3,
    limit_mm: 18.,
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

const fn mask(name: &'static str, index: u64) -> MeshVertexAttribute {
    // Any value far from Bevy's own small identifiers will do.
    MeshVertexAttribute::new(name, 0x5f50_f7a1_3c00 + index, VertexFormat::Float32)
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
    /// One 60 Hz step. `felt` is acceleration in bind axes and is zero at rest.
    fn step(&mut self, spec: &Spec, felt: Vec3, bias: Vec3) {
        self.previous = self.offset;
        let limit = spec.limit_mm * 1e-3;
        let omega = spec.hz * TAU;
        let rest = (bias + felt * spec.gain / (omega * omega)).clamp_length_max(limit);
        // Exact for a constant drive over the step, so no frequency can blow up.
        let decay = spec.damping * omega;
        let ring = omega * (1. - spec.damping * spec.damping).sqrt();
        let fade = (-decay * STEP_S).map(f32::exp);
        let (sin, cos) = ((ring * STEP_S).map(f32::sin), (ring * STEP_S).map(f32::cos));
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
        if !self.offset.is_finite() || !self.rate.is_finite() {
            *self = default();
        }
    }
}

/// Apparent gravity in bind axes, less its value for an upright body at rest.
/// `None` marks a pop that no motion explains.
fn felt(a: &Anchor) -> Option<Vec3> {
    let down = Vec3::NEG_Y * GRAVITY_MPS2;
    let inward = a.pose.rotation.inverse();
    let felt = inward * down - down - inward * a.acceleration / a.pose.scale.y.abs();
    (felt.is_finite() && a.velocity.length() <= MAX_SPEED_MPS)
        .then(|| felt.clamp_length_max(MAX_FELT_MPS2))
}

/// Where bent joints and a landing press each region, in metres.
fn compression(anchors: &[Anchor]) -> [Vec3; REGIONS] {
    let bend = |parent: usize, child: usize| {
        let q = anchors[parent].pose.rotation.inverse() * anchors[child].pose.rotation;
        (if q.w < 0. { -q } else { q }).to_scaled_axis().x
    };
    let hips =
        [0, 1].map(|leg| smoothstep(FLEX_FROM, 1., -bend(PELVIS, THIGH + leg) / FULL_HIP_RAD));
    let knees =
        [0, 1].map(|leg| smoothstep(FLEX_FROM, 1., bend(THIGH + leg, SHIN + leg) / FULL_KNEE_RAD));
    let impact = smoothstep(IMPACT_MPS2.0, IMPACT_MPS2.1, anchors[PELVIS].acceleration.y);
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

#[derive(Default)]
struct Solver {
    clock: Clock,
    nodes: [Node; REGIONS],
    /// The clock samples at 120 Hz. Every second sample is a solver tick.
    odd: bool,
    quiet: u8,
    rejected: u32,
}

impl Solver {
    /// Offsets to draw at `now`, in bind-space metres.
    fn advance(&mut self, now: f64, poses: Vec<Transform>) -> [Vec3; REGIONS] {
        let Self {
            clock,
            nodes,
            odd,
            quiet,
            rejected,
        } = self;
        let batch = clock.advance_with(now, None, poses, |anchors| {
            *odd = !*odd;
            if *odd {
                return;
            }
            let drive: Option<Vec<Vec3>> = anchors[..REGIONS].iter().map(felt).collect();
            if drive.is_none() {
                *quiet = QUIET_TICKS;
                *rejected += 1;
            }
            let calm = *quiet > 0;
            *quiet = quiet.saturating_sub(1);
            let (drive, bias) = match drive {
                Some(drive) if !calm => (drive, compression(anchors)),
                _ => (vec![Vec3::ZERO; REGIONS], default()),
            };
            for (r, node) in nodes.iter_mut().enumerate() {
                node.step(&SPECS[r], drive[r], bias[r]);
            }
        });
        match batch {
            Some(batch) if batch.reset.is_none() => {
                nodes.map(|n| n.previous.lerp(n.offset, batch.display))
            }
            // The first pose, a seek, a teleport or a broken pose starts from rest.
            _ => {
                *nodes = default();
                *odd = false;
                *quiet = 0;
                default()
            }
        }
    }
}

struct Vertex {
    index: usize,
    rest: Vec3,
    weights: [f32; REGIONS],
}

impl Vertex {
    fn at(&self, offsets: &[Vec3; REGIONS]) -> Vec3 {
        self.weights
            .iter()
            .zip(offsets)
            .fold(self.rest, |p, (&w, &d)| p + w * d)
    }
}

/// Vertices with any mask weight. Everything else is never visited again.
fn weighted(mesh: &Mesh) -> Vec<Vertex> {
    let masks = MASKS.map(|m| match mesh.try_attribute(m) {
        Ok(VertexAttributeValues::Float32(values)) => Some(values),
        _ => None,
    });
    if masks.iter().all(Option::is_none) {
        return Vec::new();
    }
    let Some(positions) = mesh
        .try_attribute(Mesh::ATTRIBUTE_POSITION)
        .ok()
        .and_then(VertexAttributeValues::as_float3)
    else {
        return Vec::new();
    };
    positions
        .iter()
        .enumerate()
        .filter_map(|(index, &rest)| {
            let mut weights = masks.map(|m| {
                m.and_then(|m| m.get(index))
                    .filter(|w| w.is_finite())
                    .map_or(0., |w| w.clamp(0., 1.))
            });
            let sum: f32 = weights.iter().sum();
            if sum > 1. {
                weights = weights.map(|w| w / sum);
            }
            (sum > 0.).then_some(Vertex {
                index,
                rest: rest.into(),
                weights,
            })
        })
        .collect()
}

fn write(mesh: &mut Mesh, vertices: &[Vertex], offsets: &[Vec3; REGIONS]) {
    if let Ok(VertexAttributeValues::Float32x3(positions)) =
        mesh.try_attribute_mut(Mesh::ATTRIBUTE_POSITION)
    {
        for v in vertices {
            if let Some(p) = positions.get_mut(v.index) {
                *p = v.at(offsets).to_array();
            }
        }
    }
}

struct Part {
    /// The drawn part and its ink hull share one mesh.
    entities: Vec<Entity>,
    source: Handle<Mesh>,
    posed: Handle<Mesh>,
    vertices: Vec<Vertex>,
}

/// A joint, its inverse bind matrix and a bind-space point that it carries.
#[derive(Clone, Copy)]
struct Frame(Entity, Mat4, Vec3);

#[derive(Component)]
pub(crate) struct SoftTissue {
    solver: Solver,
    parts: Vec<Part>,
    frames: [Frame; FRAMES],
    vertices: [usize; REGIONS],
    /// Largest mask weight. It turns region travel into surface travel.
    weight: [f32; REGIONS],
    shown: [Vec3; REGIONS],
    peak_m: [f32; REGIONS],
    uploads: u64,
}

#[derive(serde::Serialize)]
struct RegionReport {
    name: &'static str,
    vertices: usize,
    limit_mm: f32,
    peak_mm: f32,
    peak_surface_mm: f32,
    last_mm: f32,
}

#[derive(serde::Serialize)]
pub(crate) struct Report {
    bound_regions: usize,
    vertices: usize,
    meshes: usize,
    max_surface_mm: f32,
    mesh_uploads: u64,
    rejected_ticks: u32,
    regions: Vec<RegionReport>,
}

impl SoftTissue {
    /// Farthest any vertex can move with every region at its limit.
    fn reach_mm(&self) -> f32 {
        self.parts
            .iter()
            .flat_map(|p| &p.vertices)
            .map(|v| {
                v.weights
                    .iter()
                    .zip(&SPECS)
                    .map(|(w, s)| w * s.limit_mm)
                    .sum()
            })
            .fold(0., f32::max)
    }

    /// Peaks cover everything drawn since the avatar was bound.
    pub(crate) fn report(&self) -> Report {
        Report {
            bound_regions: self.vertices.iter().filter(|&&n| n > 0).count(),
            vertices: self.parts.iter().map(|p| p.vertices.len()).sum(),
            meshes: self.parts.len(),
            max_surface_mm: self.reach_mm(),
            mesh_uploads: self.uploads,
            rejected_ticks: self.solver.rejected,
            regions: (0..REGIONS)
                .map(|r| RegionReport {
                    name: MASKS[r].name,
                    vertices: self.vertices[r],
                    limit_mm: SPECS[r].limit_mm,
                    peak_mm: self.peak_m[r] * 1e3,
                    peak_surface_mm: self.peak_m[r] * self.weight[r] * 1e3,
                    last_mm: self.shown[r].length() * 1e3,
                })
                .collect(),
        }
    }

    fn poses(&self, globals: &Query<&GlobalTransform>) -> Option<Vec<Transform>> {
        self.frames
            .iter()
            .map(|&Frame(joint, bind, point)| {
                let skin = GlobalTransform::from(
                    globals.get(joint).ok()?.affine() * bevy::math::Affine3A::from_mat4(bind),
                );
                let mut pose = basis(skin)?;
                pose.translation = skin.transform_point(point);
                Some(pose)
            })
            .collect()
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
                "Soft tissue: {} of {REGIONS} regions on {} vertices in {} mesh(es), surface travel at most {:.2} mm",
                report.bound_regions, report.vertices, report.meshes, report.max_surface_mm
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
        }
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
    let mut parts: Vec<_> = found
        .into_iter()
        .filter_map(|(source, entities)| {
            let vertices = weighted(meshes.get(&source)?);
            (!vertices.is_empty()).then_some((source, entities, vertices))
        })
        .collect();
    let skin = world.get::<SkinnedMesh>(*parts.first()?.1.first()?)?;
    let binds = world.get_resource::<Assets<SkinnedMeshInverseBindposes>>()?;
    let shared = (skin.joints.clone(), skin.inverse_bindposes.clone());
    // Offsets are bind-space vectors. One skin gives every part the same space.
    parts.retain(|(source, entities, _)| {
        let same = entities.iter().all(|&e| {
            world
                .get::<SkinnedMesh>(e)
                .is_some_and(|s| s.joints == shared.0 && s.inverse_bindposes == shared.1)
        });
        if !same {
            warn!("Soft tissue skipped a mesh on another skin: {source:?}");
        }
        same
    });
    let inverse = binds.get(&shared.1)?;
    let joint = |bone: Bone| {
        let e = bone.entity(world, owner)?;
        let slot = shared.0.iter().position(|&j| j == e)?;
        let bind = *inverse.get(slot)?;
        Some(Frame(e, bind, bind.inverse().w_axis.truncate()))
    };
    let mut frames = [joint(Bone::Hips)?; FRAMES];
    for (limb, &bone) in LIMBS.iter().enumerate().skip(1) {
        let at = REGIONS + limb;
        // A skin without a leg bone reads as a straight leg.
        let parent = if at >= SHIN { at - 2 } else { PELVIS };
        frames[at] = joint(bone).unwrap_or(frames[parent]);
    }
    let mut counts = [0; REGIONS];
    let mut weight = [0_f32; REGIONS];
    for (r, spec) in SPECS.iter().enumerate() {
        let Some(Frame(e, bind, _)) = spec.bones.iter().find_map(|&b| joint(b)) else {
            continue;
        };
        let (mut centre, mut total) = (Vec3::ZERO, 0.);
        for v in parts.iter().flat_map(|(.., v)| v) {
            let w = v.weights[r];
            if w > 0. {
                counts[r] += 1;
                weight[r] = weight[r].max(w);
                centre += v.rest * w;
                total += w;
            }
        }
        if total > 0. {
            frames[r] = Frame(e, bind, centre / total);
        }
    }
    if counts == [0; REGIONS] {
        return None;
    }

    // Other avatars may draw the same asset, and none of them share this pose.
    let mut meshes = world.resource_mut::<Assets<Mesh>>();
    let parts: Vec<Part> = parts
        .into_iter()
        .filter_map(|(source, entities, vertices)| {
            let mut mesh = meshes.get(&source)?.clone();
            for m in MASKS {
                mesh.remove_attribute(m);
            }
            Some(Part {
                entities,
                source,
                posed: meshes.add(mesh),
                vertices,
            })
        })
        .collect();
    for part in &parts {
        for &e in &part.entities {
            world.entity_mut(e).insert(Mesh3d(part.posed.clone()));
        }
    }
    Some(SoftTissue {
        solver: default(),
        parts,
        frames,
        vertices: counts,
        weight,
        shown: default(),
        peak_m: default(),
        uploads: 0,
    })
}

fn animate(
    time: Res<Time>,
    globals: Query<&GlobalTransform>,
    mut avatars: Query<&mut SoftTissue>,
    mut meshes: ResMut<Assets<Mesh>>,
) {
    for mut soft in &mut avatars {
        let mut offsets = match soft.poses(&globals) {
            Some(poses) => soft.solver.advance(time.elapsed_secs_f64(), poses),
            None => {
                // A collapsed or missing joint has no usable motion. Start over.
                soft.solver = Solver {
                    rejected: soft.solver.rejected + 1,
                    ..default()
                };
                default()
            }
        };
        for (offset, &n) in offsets.iter_mut().zip(&soft.vertices) {
            if n == 0 {
                *offset = Vec3::ZERO;
            }
        }
        let moved: f32 = (0..REGIONS)
            .map(|r| offsets[r].distance(soft.shown[r]) * soft.weight[r])
            .sum();
        let settled = offsets == [Vec3::ZERO; REGIONS];
        if moved == 0. || (moved < VISIBLE_M && !settled) {
            continue;
        }
        for (peak, d) in soft.peak_m.iter_mut().zip(&offsets) {
            *peak = peak.max(d.length());
        }
        for part in &soft.parts {
            if let Some(mut mesh) = meshes.get_mut(&part.posed) {
                write(&mut mesh, &part.vertices, &offsets);
            }
        }
        soft.shown = offsets;
        soft.uploads += 1;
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
            node.step(&BREAST, Vec3::splat(1e6), Vec3::ZERO);
            assert!(node.offset.length() <= 0.022 + 1e-6);
        }
        for _ in 0..240 {
            node.step(&BREAST, Vec3::ZERO, Vec3::ZERO);
        }
        assert_eq!((node.offset, node.rate), (Vec3::ZERO, Vec3::ZERO));
        node.step(&BREAST, Vec3::NAN, Vec3::ZERO);
        assert_eq!((node.offset, node.rate), (Vec3::ZERO, Vec3::ZERO));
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
        assert_eq!(compression(&anchors), [Vec3::ZERO; REGIONS]);
        // A walking stride stays below the threshold.
        anchors[THIGH].pose.rotation = Quat::from_rotation_x(-0.3);
        assert_eq!(compression(&anchors), [Vec3::ZERO; REGIONS]);

        let hip = Quat::from_rotation_x(-1.6);
        for leg in 0..2 {
            anchors[THIGH + leg].pose.rotation = hip;
            anchors[SHIN + leg].pose.rotation = hip * Quat::from_rotation_x(2.);
        }
        let squat = compression(&anchors);
        for r in [2, 4, 6] {
            let mirror = squat[r + 1] * Vec3::new(-1., 1., 1.);
            assert!(squat[r].x > 5e-4, "{}: {:?}", MASKS[r].name, squat[r]);
            assert!(squat[r].distance(mirror) < 1e-7);
        }
        assert!(squat[BELLY_REGION].z > 1e-3 && squat[0] == Vec3::ZERO);

        // One bent leg leaves the other alone.
        anchors[THIGH + 1] = default();
        anchors[SHIN + 1] = default();
        let step = compression(&anchors);
        assert!(step[6].x > 1e-3 && step[7] == Vec3::ZERO && step[3] == Vec3::ZERO);

        let mut landing = vec![Anchor::default(); FRAMES];
        landing[PELVIS].acceleration.y = 60.;
        let landing = compression(&landing);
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
                rig.root.translation.y = 0.15 * (1. - (TAU * phase).cos());
                run.push(rig.frame(hz));
            }
            assert_eq!(*run.last().unwrap(), [Vec3::ZERO; REGIONS]);
            peak(&run, 0)
        });
        for p in peaks {
            assert!(p > 2e-3 && (p / peaks[1] - 1.).abs() < 0.15, "{peaks:?}");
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
        mesh.attribute(Mesh::ATTRIBUTE_POSITION)
            .and_then(VertexAttributeValues::as_float3)
            .unwrap()
    }

    #[test]
    fn writeback_moves_only_weighted_vertices_in_proportion() {
        let mut mesh = masked();
        let vertices = weighted(&mesh);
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
        let heavy = weighted(
            &masked()
                .with_inserted_attribute(MASKS[0], vec![3_f32; 5])
                .with_inserted_attribute(MASKS[1], vec![1_f32; 5]),
        );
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
        assert!(weighted(&bare).is_empty());
    }

    /// An owner with hips and chest, a skinned part and its ink hull.
    fn avatar(world: &mut World, mesh: Handle<Mesh>) -> (Entity, [Entity; 2], [Entity; 2]) {
        let origins = [Vec3::new(0., 0.9, 0.), Vec3::new(0., 1.1, 0.)];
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

    fn app() -> App {
        let mut app = App::new();
        app.init_resource::<Time>()
            .init_resource::<Assets<Mesh>>()
            .init_resource::<Assets<SkinnedMeshInverseBindposes>>();
        register(&mut app);
        app
    }

    fn tick(app: &mut App, joints: [Entity; 2], step: Vec3) {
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
}
