//! Validate stock inventory and optional regional bindings against the imported instance.
use super::cloth::{Garment, Layer, MAX_AUTHORED_INDICES, MAX_AUTHORED_VERTICES, Topology};
use super::region::{Cage, Region};
use bevy::{
    gltf::Gltf,
    mesh::skinning::{SkinnedMesh, SkinnedMeshInverseBindposes},
    prelude::*,
};
use bevy_vrm1::prelude::*;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    path::Path,
};

#[derive(Component, Default, Serialize)]
pub(crate) struct Inventory {
    pub chains: usize,
    colliders: usize,
    collider_groups: usize,
    stock_roots: usize,
    owned_roots: usize,
    pub diagnostics: Diagnostics,
    // Source order is the stable trace key, never entity IDs or display names.
    paths: Vec<Vec<usize>>,
    groups: Vec<Vec<u64>>,
    memberships: Vec<Vec<usize>>,
    shapes: Vec<Collider>,
    centers: Vec<Option<usize>>,
    #[serde(skip)]
    pub joints: Vec<Vec<Entity>>,
}

#[derive(Default, Debug, Serialize, PartialEq)]
pub(crate) struct Diagnostics {
    malformed: usize,
    invalid_values: usize,
    unresolved_nodes: usize,
    invalid_groups: usize,
    invalid_colliders: usize,
    invalid_paths: usize,
    duplicate_paths: usize,
    illegal_centers: usize,
    stock_mismatches: usize,
}

impl Inventory {
    pub(super) fn transfer(&mut self) {
        self.owned_roots = std::mem::take(&mut self.stock_roots);
    }

    pub(super) fn release(&mut self) {
        self.stock_roots = std::mem::take(&mut self.owned_roots);
    }

    pub fn counts(&self) -> [usize; 3] {
        [self.chains, self.colliders, self.collider_groups]
    }

    pub fn valid(&self) -> bool {
        self.diagnostics == Diagnostics::default()
    }
}

#[derive(Default)]
struct Instance<'a> {
    nodes: Vec<Option<Entity>>,
    parents: Vec<Option<usize>>,
    roots: std::collections::HashMap<Entity, &'a SpringRoot>,
}

impl Instance<'_> {
    fn resolve(&self, node: usize, errors: &mut Diagnostics) -> Option<Entity> {
        let entity = self.nodes.get(node).copied().flatten();
        errors.unresolved_nodes += usize::from(entity.is_none());
        entity
    }

    // Include the starting bone. Validate all the way to the root, even when
    // the requested head is reached before a cycle closes.
    fn ancestry(&self, start: usize) -> Option<Vec<usize>> {
        let mut visited = HashSet::new();
        let mut path = Vec::new();
        let mut current = Some(start);
        while let Some(node) = current {
            if !visited.insert(node) {
                return None;
            }
            path.push(node);
            current = *self.parents.get(node)?;
        }
        Some(path)
    }

    // The path includes every intervening bone even when a spring skips joints.
    fn path(&self, head: usize, tail: usize) -> Option<Vec<usize>> {
        let mut path = self.ancestry(tail)?;
        let end = path.iter().position(|&node| node == head)?;
        path.truncate(end + 1);
        Some(path)
    }
}

pub(crate) fn inspect(event: On<Insert<Initialized>>, mut commands: Commands) {
    let owner = event.event_target();
    // Flush the ownership hook before enumerating this instance's stock
    // roots, even if Initialized was reinserted on the same skeleton.
    commands.entity(owner).remove::<super::spring::Owned>();
    commands.run_system_cached_with(inspect_stock, owner);
}

fn inspect_stock(
    In(owner): In<Entity>,
    mut commands: Commands,
    handles: Query<&VrmHandle>,
    assets: Res<Assets<Gltf>>,
    children: Query<&Children>,
    nodes: Query<(&VrmNodeIndex, &ChildOf)>,
    roots: Query<&SpringRoot>,
) {
    let mut inventory = Inventory::default();
    if let Some(source) = handles
        .get(owner)
        .ok()
        .and_then(|handle| assets.get(&handle.0))
        .and_then(|asset| asset.source.as_ref())
    {
        let count = source.nodes().len();
        let mut instance = Instance {
            nodes: vec![None; count],
            parents: vec![None; count],
            ..default()
        };
        for entity in children.iter_descendants(owner) {
            if let Ok(root) = roots.get(entity) {
                instance.roots.insert(entity, root);
            }
            if let Ok((index, parent)) = nodes.get(entity) {
                if index.0 >= count || instance.nodes[index.0].replace(entity).is_some() {
                    inventory.diagnostics.unresolved_nodes += 1;
                    continue;
                }
                instance.parents[index.0] = nodes.get(parent.parent()).ok().map(|(i, _)| i.0);
            }
        }
        let raw = source
            .extensions()
            .and_then(|ext| ext.get("VRMC_springBone"));
        inventory.validate(raw, &instance);
    } else {
        inventory.diagnostics.malformed += 1;
    }
    if !inventory.valid() {
        warn!("Rejected spring binding: {:?}", inventory.diagnostics);
    }
    commands.entity(owner).try_insert(inventory);
}

impl Inventory {
    fn validate(&mut self, raw: Option<&Value>, instance: &Instance) {
        self.stock_roots = instance.roots.len();
        let errors = &mut self.diagnostics;
        let Some(raw) = raw else {
            errors.stock_mismatches += self.stock_roots;
            return;
        };
        let count = |key: &str| raw[key].as_array().map_or(0, Vec::len);
        self.chains = count("springs");
        self.colliders = count("colliders");
        self.collider_groups = count("colliderGroups");
        errors.stock_mismatches += self.stock_roots.abs_diff(self.chains);
        // VrmExtensions silently converts parse failures into absent extensions.
        // Decode its spring type directly to distinguish absence from corruption.
        let Ok(data) = VRMCSpringBone::deserialize(raw) else {
            errors.malformed += 1;
            return;
        };
        errors.malformed += usize::from(data.spec_version != "1.0");
        let mut shapes = Vec::new();
        for collider in &data.colliders {
            let shape = collider.shape;
            let finite = match shape {
                ColliderShape::Sphere(s) => Vec3::from(s.offset).is_finite(),
                ColliderShape::Capsule(c) => {
                    Vec3::from(c.offset).is_finite() && Vec3::from(c.tail).is_finite()
                }
            };
            if !finite || !nonnegative(shape.radius()) {
                errors.invalid_values += 1;
            }
            shapes.push(instance.resolve(collider.node, errors).map(|e| (e, shape)));
        }
        self.shapes = data.colliders;
        for group in data.collider_groups {
            errors.invalid_colliders += group
                .colliders
                .iter()
                .filter(|&&i| i >= shapes.len() as u64)
                .count();
            self.groups.push(group.colliders);
        }
        let mut occupied = HashSet::new();
        let mut centers = Vec::new();
        for (i, spring) in data.springs.iter().enumerate() {
            let path: Vec<_> = spring.joints.iter().map(|j| j.node).collect();
            let mut joints = Vec::new();
            for joint in &spring.joints {
                if !joint.drag_force.is_some_and(|d| (0.0..=1.0).contains(&d))
                    || !joint.hit_radius.is_some_and(nonnegative)
                    || !joint.gravity_power.is_some_and(nonnegative)
                    || !joint.stiffness.is_some_and(nonnegative)
                    || !joint.gravity_dir.is_some_and(|d| Vec3::from(d).is_finite())
                {
                    errors.invalid_values += 1;
                }
                if let Some(e) = instance.resolve(joint.node, errors) {
                    joints.push(e);
                }
            }
            if path.len() < 2 {
                errors.invalid_paths += 1;
            }
            let mut traversed = HashSet::new();
            for pair in path.windows(2) {
                match instance.path(pair[0], pair[1]) {
                    Some(nodes) if nodes.len() > 1 => traversed.extend(nodes),
                    _ => errors.invalid_paths += 1,
                }
            }
            if !occupied.is_disjoint(&traversed) {
                errors.duplicate_paths += 1;
            }
            occupied.extend(traversed);
            self.centers.push(spring.center);
            let center = spring.center.and_then(|c| {
                if path
                    .first()
                    .is_none_or(|&head| instance.path(c, head).is_none())
                {
                    errors.illegal_centers += 1;
                } else {
                    centers.push((c, path.first() == Some(&c)));
                }
                instance.resolve(c, errors)
            });
            for key in ["center", "colliderGroups"] {
                if raw["springs"][i].get(key).is_some_and(Value::is_null) {
                    errors.malformed += 1;
                }
            }
            let groups = spring.collider_groups.as_deref().unwrap_or_default();
            errors.invalid_groups += groups.iter().filter(|&&g| g >= self.groups.len()).count();
            let members = groups
                .iter()
                .filter_map(|&g| self.groups.get(g))
                .flatten()
                .filter_map(|&id| shapes.get(usize::try_from(id).ok()?).copied().flatten());
            if !joints
                .first()
                .and_then(|e| instance.roots.get(e))
                .is_some_and(|root| {
                    root.joints.0 == joints
                        && root.center_node.0 == center
                        && root.colliders.0.iter().copied().eq(members)
                })
            {
                errors.stock_mismatches += 1;
            }
            self.memberships.push(groups.to_vec());
            self.paths.push(path);
            self.joints.push(joints);
        }
        // Defer until every chain contributes its skipped bones too. Only the
        // spring's own first joint may coincide with its center.
        for (center, is_head) in centers {
            if instance.ancestry(center).is_none_or(|nodes| {
                nodes
                    .iter()
                    .skip(usize::from(is_head))
                    .any(|n| occupied.contains(n))
            }) {
                errors.illegal_centers += 1;
            }
        }
        if !self.valid() {
            self.joints.clear();
        }
    }
}

fn nonnegative(value: f32) -> bool {
    value.is_finite() && value >= 0.
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn source() -> Value {
        json!({
            "specVersion":"1.0",
            "colliders":[
                {"node":0,"shape":{"sphere":{"radius":0.2}}},
                {"node":0,"shape":{"capsule":{"offset":[0,0,0],"tail":[0,0,0]}}}
            ],
            "colliderGroups":[{"colliders":[1,0]}, {"colliders":[0]}],
            "springs":[{"center":0,"joints":[{"node":1},{"node":3}],"colliderGroups":[0]}]
        })
    }

    fn inspect_fixture(raw: &Value) -> Inventory {
        let mut world = World::new();
        let nodes: Vec<_> = (0..8).map(|_| world.spawn_empty().id()).collect();
        let mut root = SpringRoot::default();
        root.joints.0 = vec![nodes[1], nodes[3]];
        root.center_node.0 = Some(nodes[0]);
        root.colliders.0 = vec![
            (nodes[0], ColliderShape::Capsule(default())),
            (
                nodes[0],
                ColliderShape::Sphere(bevy_vrm1::prelude::Sphere {
                    radius: 0.2,
                    ..default()
                }),
            ),
        ];
        let mut inventory = Inventory::default();
        inventory.validate(
            Some(raw),
            &Instance {
                parents: vec![
                    None,
                    Some(0),
                    Some(1),
                    Some(2),
                    Some(0),
                    Some(2),
                    Some(5),
                    Some(6),
                ],
                roots: [(nodes[1], &root)].into(),
                nodes: nodes.into_iter().map(Some).collect(),
            },
        );
        inventory
    }

    #[test]
    fn center_below_another_chain_is_illegal_even_when_it_is_the_head() {
        for center in [5, 6] {
            let mut raw = source();
            // 5 and 6 descend from node 2, skipped by the 1 -> 3 chain.
            let other = json!({"center":center,"joints":[{"node":6},{"node":7}]});
            raw["springs"].as_array_mut().unwrap().insert(0, other);
            let errors = inspect_fixture(&raw).diagnostics;
            assert_eq!(errors.invalid_paths, 0);
            assert_eq!(errors.duplicate_paths, 0);
            assert_eq!(errors.illegal_centers, 1);
        }
    }

    #[test]
    fn cyclic_ancestry_rejects_even_a_reachable_head() {
        let instance = Instance {
            parents: vec![None, Some(2), Some(1), Some(2)],
            ..default()
        };
        assert!(instance.path(1, 3).is_none());
        assert!(instance.path(0, 3).is_none());
        assert!(instance.path(2, 2).is_none());
    }

    #[test]
    fn skipped_joint_and_two_shapes_on_one_node_keep_order_and_unused_group() {
        let mut raw = source();
        let inv = inspect_fixture(&raw);
        assert!(inv.valid(), "{:?}", inv.diagnostics);
        assert_eq!(inv.groups, [vec![1, 0], vec![0]]);
        assert_eq!(inv.joints[0].len(), 2);
        raw["colliderGroups"][0]["colliders"] = json!([0, 1]);
        assert_eq!(inspect_fixture(&raw).diagnostics.stock_mismatches, 1);
    }

    #[test]
    fn empty_optional_lists_differ_from_malformed_or_missing_references() {
        for raw in [
            json!({"specVersion":"1.0"}),
            json!({"specVersion":"1.0","springs":[],"colliders":[],"colliderGroups":[]}),
        ] {
            let mut inv = Inventory::default();
            inv.validate(Some(&raw), &Instance::default());
            assert!(inv.valid());
        }
        let mut raw = source();
        raw.as_object_mut().unwrap().remove("colliderGroups");
        assert_eq!(inspect_fixture(&raw).diagnostics.invalid_groups, 1);
        raw["colliderGroups"] = json!([{}]);
        assert_eq!(inspect_fixture(&raw).diagnostics.malformed, 1);
        raw["colliderGroups"] = json!([{"colliders":[2]}]);
        assert_eq!(inspect_fixture(&raw).diagnostics.invalid_colliders, 1);
    }

    #[test]
    fn reject_bad_values_and_indices_without_partial_binding() {
        for (pointer, value) in [
            ("/specVersion", json!("1.1")),
            ("/springs/0/joints/0/node", json!(8)),
            ("/springs/0/joints/1/node", json!(4)),
            ("/springs/0/center", json!(2)),
            ("/colliders/0/node", json!(17)),
            ("/colliders/0/shape/sphere/radius", json!(-0.1)),
            ("/colliders/1/shape/capsule/tail", json!([0, 1e100, 0])),
        ] {
            let mut raw = source();
            *raw.pointer_mut(pointer).unwrap() = value;
            let inv = inspect_fixture(&raw);
            assert!(!inv.valid() && inv.joints.is_empty(), "{pointer}");
        }
        for (key, value) in [
            ("dragForce", json!(1.1)),
            ("gravityPower", json!(-1)),
            ("hitRadius", json!(-1)),
            ("stiffness", json!(-1)),
            ("gravityDir", json!([0, 0, 1e100])),
        ] {
            let mut raw = source();
            raw["springs"][0]["joints"][1][key] = value;
            assert!(!inspect_fixture(&raw).valid(), "{key}");
        }
        let mut raw = source();
        raw["springs"]
            .as_array_mut()
            .unwrap()
            .push(json!({"joints":[{"node":2},{"node":3}]}));
        assert_eq!(inspect_fixture(&raw).diagnostics.duplicate_paths, 1);
        raw["springs"][1] = json!({"center":0,"joints":[{"node":0},{"node":4}]});
        assert_eq!(inspect_fixture(&raw).diagnostics.illegal_centers, 1);
    }
}

/// One indexed triangle primitive, authenticated by its own geometry hashes.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PartRef {
    vertex_sha256: String,
    index_sha256: String,
    node: usize,
    mesh: usize,
    primitive: usize,
    skin: usize,
    material: usize,
    vertices: usize,
}

const MAX_VERTICES: usize = 250_000;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    version: u32,
    avatar_sha256: String,
    vertex_sha256: String,
    index_sha256: String,
    table_sha256: String,
    node: usize,
    mesh: usize,
    primitive: usize,
    skin: usize,
    material: usize,
    vertices: usize,
    bytes: usize,
    regions: [Region; 9],
    /// More primitives on the same skin. Their rows follow the first part's in
    /// the table, in this order. The first part keeps the peaks and probes.
    #[serde(default)]
    extra_parts: Vec<PartRef>,
    #[serde(default)]
    cloth: bool,
    /// Garment primitives of the avatar to simulate in place of the generated
    /// panels. Each entry is an `AuthoredClothSpec`, read on its own so a bad
    /// one is skipped without losing the rest of the sidecar.
    #[serde(default)]
    authored_cloth: Vec<serde_json::Value>,
    contact_pairs: [(); 0],
    corrective_deltas: [(); 0],
}

pub(super) const NAMES: [&str; 9] = [
    "breast.L",
    "breast.R",
    "glute.L",
    "glute.R",
    "thigh_inner.L",
    "thigh_inner.R",
    "thigh_outer.L",
    "thigh_outer.R",
    "belly",
];

pub(super) struct Part {
    pub entity: Entity,
    pub positions: Vec<Vec3>,
    pub neighbors: Vec<[usize; 2]>,
    pub weights: Vec<Vec<Vec4>>,
}

pub(super) struct Binding {
    pub cloth: bool,
    /// The manifest listed authored garments, so no panels are generated even
    /// when every one of them was rejected.
    pub authored_requested: bool,
    pub authored: Vec<Garment>,
    pub part: Part,
    pub extras: Vec<Part>,
    pub cages: Vec<Cage>,
    pub table_sha256: String,
    pub manifest_sha256: String,
}

fn bounded(file: &Path, cap: u64) -> Option<Vec<u8>> {
    use std::io::Read;
    let meta = file.symlink_metadata().ok()?;
    if !meta.is_file() || meta.len() > cap {
        return None;
    }
    let mut bytes = Vec::new();
    std::fs::File::open(file)
        .ok()?
        .take(cap + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    (bytes.len() as u64 <= cap).then_some(bytes)
}

fn sha(bytes: impl AsRef<[u8]>) -> String {
    hex_digest(Sha256::new_with_prefix(bytes))
}

type Rows = HashMap<[u32; 3], Vec<Vec4>>;

// Source indices are local to each part. Rows are shared, so a vertex welded
// across two parts must carry the same weights in both.
fn decode<P: AsRef<[[f32; 3]]>>(mut data: &[u8], parts: &[P]) -> Option<Rows> {
    use std::io::Read;
    let mut word = || {
        let mut bytes = [0; 4];
        data.read_exact(&mut bytes).ok()?;
        Some(u32::from_le_bytes(bytes))
    };
    let mut rows = Rows::new();
    for positions in parts {
        let mut canonical = HashMap::new();
        for (i, &p) in positions.as_ref().iter().enumerate() {
            if !Vec3::from(p).is_finite() {
                return None;
            }
            let key = p.map(|v| if v == 0. { 0 } else { v.to_bits() });
            let source = word()? as usize;
            let n = word()? as usize;
            if *canonical.entry(key).or_insert(i) != source || n > 9 {
                return None;
            }
            let mut row = Vec::with_capacity(n);
            let mut sum = 0_f64;
            let mut next = 0;
            for _ in 0..n {
                let id = word()?;
                let w = f32::from_bits(word()?);
                let u = f32::from_bits(word()?);
                let v = f32::from_bits(word()?);
                if id < next
                    || id >= 9
                    || !(0. ..=1.).contains(&u)
                    || !(0. ..=1.).contains(&v)
                    || !(w > 0. && w <= 1.)
                {
                    return None;
                }
                next = id + 1;
                sum += f64::from(w);
                row.push(Vec4::new(id as f32, w, u, v));
            }
            if sum > 1.0000001 || rows.get(&key).is_some_and(|old| *old != row) {
                return None;
            }
            rows.insert(key, row);
        }
    }
    data.is_empty().then_some(rows)
}

// Read the authored geometry and check it against the manifest.
fn authored(src: &bevy::gltf::gltf::Gltf, blob: &[u8], part: &PartRef) -> Option<Vec<[f32; 3]>> {
    let node = src.nodes().nth(part.node)?;
    let mesh = node.mesh()?;
    let primitive = mesh.primitives().nth(part.primitive)?;
    // `rendered` groups indices in threes, which only a triangle list allows.
    if primitive.mode() != bevy::gltf::gltf::mesh::Mode::Triangles
        || node.skin()?.index() != part.skin
        || mesh.index() != part.mesh
        || primitive.material().index() != Some(part.material)
    {
        return None;
    }
    let reader = primitive.reader(|b| (b.index() == 0 && b.length() <= blob.len()).then_some(blob));
    let reader_positions = reader.read_positions()?;
    if reader_positions.len() != part.vertices {
        return None;
    }
    let positions: Vec<_> = reader_positions.collect();
    let mut vertices = Sha256::new();
    for p in &positions {
        for value in p {
            vertices.update(value.to_le_bytes());
        }
    }
    let mut indices = Sha256::new();
    for i in reader.read_indices()?.into_u32() {
        if i as usize >= part.vertices {
            return None;
        }
        indices.update(i.to_le_bytes());
    }
    (hex_digest(vertices) == part.vertex_sha256 && hex_digest(indices) == part.index_sha256)
        .then_some(positions)
}

// The imported entity that draws one authored primitive with its skinning.
fn drawn<'a>(
    world: &'a World,
    asset: &Gltf,
    node: Entity,
    part: &PartRef,
) -> Option<(Entity, &'a Handle<Mesh>)> {
    let handle = &world
        .resource::<Assets<bevy::gltf::GltfMesh>>()
        .get(asset.meshes.get(part.mesh)?)?
        .primitives
        .get(part.primitive)?
        .mesh;
    let entity = world
        .get::<Children>(node)?
        .iter()
        .find(|&e| world.get::<Mesh3d>(e).is_some_and(|h| h.0 == *handle))?;
    world.get::<SkinnedMesh>(entity)?;
    Some((entity, handle))
}

const MAX_AUTHORED_SPECS: usize = 8;

/// The bone whose frame carries a garment's pins and rest shape.
#[derive(Deserialize, Clone, Copy)]
#[serde(rename_all = "snake_case")]
enum Hang {
    Hips,
    Chest,
    LeftUpperArm,
    RightUpperArm,
    LeftLowerArm,
    RightLowerArm,
}

/// Source vertex indices to pin, a share of the rest height measured from the
/// top, or both.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Pin {
    #[serde(default)]
    vertices: Vec<usize>,
    #[serde(default)]
    top_fraction: Option<f32>,
}

/// One garment primitive of the avatar to simulate as cloth.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AuthoredClothSpec {
    part: PartRef,
    layer: Layer,
    #[serde(default)]
    anchor: Option<Hang>,
    pin: Pin,
}

struct Avatar<'a> {
    owner: Entity,
    asset: &'a Gltf,
    src: &'a bevy::gltf::gltf::Gltf,
    blob: &'a [u8],
    bones: &'a serde_json::Value,
    nodes: &'a HashMap<usize, Entity>,
}

fn garment(
    world: &World,
    avatar: &Avatar,
    taken: &mut HashSet<Entity>,
    spec: serde_json::Value,
) -> Result<Garment, &'static str> {
    let spec: AuthoredClothSpec = serde_json::from_value(spec).map_err(|_| "unreadable spec")?;
    let part = &spec.part;
    if !(3..=MAX_VERTICES).contains(&part.vertices) {
        return Err("vertex count out of bounds");
    }
    let source = authored(avatar.src, avatar.blob, part).ok_or("primitive does not match")?;
    let node = *avatar.nodes.get(&part.node).ok_or("node is not spawned")?;
    let (entity, handle) =
        drawn(world, avatar.asset, node, part).ok_or("no skinned entity draws the primitive")?;
    if taken.contains(&entity) {
        return Err("primitive is already simulated");
    }
    let mesh = world
        .resource::<Assets<Mesh>>()
        .get(handle)
        .ok_or("mesh is not loaded")?;
    // The solver moves the base shape, so live morph deltas would be added twice.
    if !matches!(mesh.try_has_morph_targets(), Ok(false)) {
        return Err("mesh has morph targets");
    }
    let drawn_indices = mesh.try_indices().map_err(|_| "mesh has no indices")?;
    if mesh.count_vertices() > MAX_AUTHORED_VERTICES || drawn_indices.len() > MAX_AUTHORED_INDICES {
        return Err("mesh is over the authored cloth limits");
    }
    let attribute = |id| -> Option<Vec<Vec3>> {
        let rows = mesh.try_attribute(id).ok()?.as_float3()?;
        Some(rows.iter().copied().map(Vec3::from).collect())
    };
    let positions = attribute(Mesh::ATTRIBUTE_POSITION.id).ok_or("mesh has no positions")?;
    let normals = attribute(Mesh::ATTRIBUTE_NORMAL.id);
    let indices: Vec<usize> = drawn_indices.iter().collect();

    // The first-person split may renumber vertices, so pins travel by position.
    let bits = |p: [f32; 3]| p.map(|v| if v == 0. { 0 } else { v.to_bits() });
    let listed = spec
        .pin
        .vertices
        .iter()
        .map(|&i| source.get(i).map(|&p| bits(p)))
        .collect::<Option<HashSet<_>>>()
        .ok_or("pinned vertex out of range")?;
    let (low, high) = positions
        .iter()
        .fold((f32::INFINITY, f32::NEG_INFINITY), |(low, high), p| {
            (low.min(p.y), high.max(p.y))
        });
    let band = match spec.pin.top_fraction {
        Some(f) if !(f > 0. && f <= 1.) => return Err("top_fraction must be in (0, 1]"),
        f => f.map(|f| high - f * (high - low)),
    };
    let pins: Vec<bool> = positions
        .iter()
        .map(|p| band.is_some_and(|y| p.y >= y) || listed.contains(&bits(p.to_array())))
        .collect();

    let hang = spec.anchor.unwrap_or(match spec.layer {
        Layer::Skirt => Hang::Hips,
        Layer::Scarf | Layer::Jacket => Hang::Chest,
        Layer::Sleeve => Hang::LeftLowerArm,
    });
    let (bone, slot) = match hang {
        Hang::Hips => ("hips", 0),
        Hang::Chest if avatar.bones.get("upperChest").is_some() => ("upperChest", 1),
        Hang::Chest => ("chest", 1),
        Hang::LeftUpperArm => ("leftUpperArm", 4),
        Hang::RightUpperArm => ("rightUpperArm", 5),
        Hang::LeftLowerArm => ("leftLowerArm", 6),
        Hang::RightLowerArm => ("rightLowerArm", 7),
    };
    let joint = avatar.bones[bone]["node"]
        .as_u64()
        .and_then(|i| avatar.nodes.get(&usize::try_from(i).ok()?))
        .copied()
        .ok_or("anchor bone is missing")?;
    let skin = world
        .get::<SkinnedMesh>(entity)
        .ok_or("mesh is not skinned")?;
    let bind = skin
        .joints
        .iter()
        .position(|&j| j == joint)
        .and_then(|i| {
            let poses = world.get_resource::<Assets<SkinnedMeshInverseBindposes>>()?;
            poses.get(&skin.inverse_bindposes)?.get(i).copied()
        })
        .ok_or("anchor bone is not a joint of the mesh")?;
    // Decomposing a singular matrix panics in debug builds or yields NaN.
    const BAD_BIND: &str = "anchor bind pose is not a unit-scale transform";
    if !bind.is_finite() || bind.determinant().abs() <= 1e-6 {
        return Err(BAD_BIND);
    }
    let scale = bind.to_scale_rotation_translation().0;
    if !scale.is_finite() || (scale - Vec3::ONE).abs().max_element() > 1e-3 {
        return Err(BAD_BIND);
    }
    // Cage anchors follow the bone itself. Limb anchors are measured from the
    // bone's rest rotation, as in `corrective::Rig`.
    let turn = if slot < 4 {
        Quat::IDENTITY
    } else {
        let root = world
            .get::<RestWorldTransform>(avatar.owner)
            .ok_or("avatar has no rest pose")?
            .0;
        let rest = world
            .get::<RestGlobalTransform>(joint)
            .ok_or("anchor bone has no rest pose")?;
        rest.0.reparented_to(&root).rotation
    };
    let topology = Topology::new(&positions, normals.as_deref(), &indices, &pins, |p| {
        turn * bind.transform_point3(p)
    })
    .ok_or("mesh needs a bounded triangle list with pinned and free vertices")?;
    taken.insert(entity);
    Ok(Garment {
        entity,
        layer: spec.layer,
        slot,
        topology,
    })
}

// The VRM first-person split compacts the body in triangle order. `decode`
// checked every exact coincident source for identical seam weights.
fn rendered(
    world: &World,
    asset: &Gltf,
    node: Entity,
    part: &PartRef,
    rows: &Rows,
) -> Option<Part> {
    let (entity, handle) = drawn(world, asset, node, part)?;
    let mesh = world.resource::<Assets<Mesh>>().get(handle)?;
    let positions: Vec<Vec3> = mesh
        .try_attribute(Mesh::ATTRIBUTE_POSITION)
        .ok()?
        .as_float3()?
        .iter()
        .copied()
        .map(Vec3::from)
        .collect();
    let weights = positions
        .iter()
        .map(|v| {
            rows.get(&v.to_array().map(|x| if x == 0. { 0 } else { x.to_bits() }))
                .cloned()
        })
        .collect::<Option<Vec<_>>>()?;
    let mut neighbors: Vec<_> = (0..positions.len()).map(|i| [i, i]).collect();
    let mut indices = mesh.try_indices().ok()?.iter();
    while let Some(a) = indices.next() {
        let b = indices.next()?;
        let c = indices.next()?;
        for (i, j, k) in [(a, b, c), (b, c, a), (c, a, b)] {
            *neighbors.get_mut(i)? = [j, k];
        }
    }
    Some(Part {
        entity,
        positions,
        neighbors,
        weights,
    })
}

pub(super) fn regional(world: &World, owner: Entity, path: &Path) -> Option<Binding> {
    let manifest = bounded(&path.with_extension("secondary.json"), 128 << 10)?;
    let m: Manifest = serde_json::from_slice(&manifest).ok()?;
    let ([], []) = (m.contact_pairs, m.corrective_deltas);
    if m.version != 1 || m.bytes > 32 << 20 {
        return None;
    }
    let mut parts = vec![PartRef {
        vertex_sha256: m.vertex_sha256,
        index_sha256: m.index_sha256,
        node: m.node,
        mesh: m.mesh,
        primitive: m.primitive,
        skin: m.skin,
        material: m.material,
        vertices: m.vertices,
    }];
    parts.extend(m.extra_parts);
    let mut total = 0;
    let mut seen = HashSet::new();
    for part in &parts {
        // Kernel distances compare bind-space points, so parts share one skin.
        if !(1..=MAX_VERTICES - total).contains(&part.vertices)
            || part.skin != m.skin
            || !seen.insert((part.node, part.primitive))
        {
            return None;
        }
        total += part.vertices;
    }
    // bevy_vrm1 retains the JSON but drops the binary chunk after import.
    // Reopen only this same bounded file and authenticate the bytes we read.
    let avatar = bounded(path, 256 << 20)?;
    if sha(&avatar) != m.avatar_sha256 || avatar.get(..4)? != b"glTF" {
        return None;
    }
    let start = 20 + u32::from_le_bytes(avatar.get(12..16)?.try_into().ok()?) as usize;
    if avatar.get(start + 4..start + 8)? != b"BIN\0" {
        return None;
    }
    let blob = avatar.get(start + 8..)?;
    let data = bounded(&path.with_extension("secondary.bin"), m.bytes as u64)?;
    if data.len() != m.bytes || sha(&data) != m.table_sha256 {
        return None;
    }
    let asset = world
        .resource::<Assets<Gltf>>()
        .get(&world.get::<VrmHandle>(owner)?.0)?;
    let src = asset.source.as_ref()?;
    let skin = src.skins().nth(m.skin)?;
    let positions = parts
        .iter()
        .map(|part| authored(src, blob, part))
        .collect::<Option<Vec<_>>>()?;
    let rows = decode(&data, &positions)?;
    let mut nodes = HashMap::new();
    let mut pending = vec![owner];
    while let Some(e) = pending.pop() {
        if let Some(index) = world.get::<VrmNodeIndex>(e)
            && nodes.insert(index.0, e).is_some()
        {
            return None;
        }
        if let Some(children) = world.get::<Children>(e) {
            pending.extend(children.iter());
        }
    }
    let anchor_map = src
        .extensions()?
        .get("VRMC_vrm")?
        .get("humanoid")?
        .get("humanBones")?;
    let mut cages = Vec::new();
    for (i, r) in m.regions.into_iter().enumerate() {
        let bone = match i {
            0 | 1 if anchor_map.get("upperChest").is_some() => "upperChest",
            0 | 1 => "chest",
            2 | 3 => "hips",
            4 | 6 => "leftUpperLeg",
            5 | 7 => "rightUpperLeg",
            _ => "spine",
        };
        if r.name != NAMES[i]
            || !r.valid()
            || !skin.joints().any(|j| j.index() == r.anchor)
            || anchor_map[bone]["node"].as_u64()? != r.anchor as u64
        {
            return None;
        }
        let entity = *nodes.get(&r.anchor)?;
        cages.push(Cage::new(r, entity));
    }
    // Any bad part rejects the whole sidecar. Half a bound outfit would tear.
    let mut bound = parts
        .iter()
        .map(|part| rendered(world, asset, *nodes.get(&part.node)?, part, &rows))
        .collect::<Option<Vec<_>>>()?
        .into_iter();
    let part = bound.next()?;
    let extras: Vec<Part> = bound.collect();
    let authored_requested = !m.authored_cloth.is_empty();
    if m.authored_cloth.len() > MAX_AUTHORED_SPECS {
        warn!("Only {MAX_AUTHORED_SPECS} authored cloth entries are read");
    }
    let avatar = Avatar {
        owner,
        asset,
        src,
        blob,
        bones: anchor_map,
        nodes: &nodes,
    };
    let mut taken: HashSet<_> = extras.iter().chain([&part]).map(|p| p.entity).collect();
    let mut authored = Vec::new();
    for (i, spec) in m
        .authored_cloth
        .into_iter()
        .take(MAX_AUTHORED_SPECS)
        .enumerate()
    {
        match garment(world, &avatar, &mut taken, spec) {
            Ok(garment) => authored.push(garment),
            Err(reason) => warn!("Authored cloth entry {i} rejected: {reason}"),
        }
    }
    Some(Binding {
        cloth: m.cloth,
        authored_requested,
        authored,
        part,
        extras,
        cages,
        table_sha256: m.table_sha256,
        manifest_sha256: sha(&manifest),
    })
}

fn hex_digest(hash: Sha256) -> String {
    use std::fmt::Write;
    let mut hex = String::with_capacity(64);
    for byte in hash.finalize() {
        write!(hex, "{byte:02x}").unwrap();
    }
    hex
}

#[cfg(test)]
pub(super) mod sidecar_tests {
    use super::*;
    use bevy::{
        gltf::{GltfMaterialName, GltfMesh, GltfPrimitive},
        mesh::{
            Indices,
            morph::MorphAttributes,
            skinning::{SkinnedMesh, SkinnedMeshInverseBindposes},
        },
    };
    use serde_json::json;

    const A: [f32; 3] = [0.03, 1., 0.];
    const B: [f32; 3] = [-0.03, 1., 0.];
    /// Skin, then two primitives of one outfit mesh. All three share the
    /// masked vertices A and B at different indices.
    pub const PARTS: [[[f32; 3]; 3]; 3] = [
        [A, B, [0., 1.1, 0.]],
        [B, A, [0., 0.9, 0.05]],
        [[0., 1.2, 0.], B, A],
    ];

    fn region_rows(p: [f32; 3]) -> Vec<(u32, [f32; 3])> {
        let ids = match p {
            A => vec![0, 2, 4, 6, 8],
            B => vec![1, 3, 5, 7],
            _ => vec![],
        };
        ids.into_iter()
            .map(|r| (r, [0.1 + r as f32 * 0.01, 0.3, 0.8]))
            .collect()
    }

    fn position_bytes(part: usize) -> Vec<u8> {
        PARTS[part]
            .iter()
            .flatten()
            .flat_map(|v| v.to_le_bytes())
            .collect()
    }

    fn index_bytes() -> Vec<u8> {
        [0_u32, 1, 2]
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect()
    }

    fn glb() -> Vec<u8> {
        glb_with(|_| {})
    }

    fn glb_with(edit: impl FnOnce(&mut Value)) -> Vec<u8> {
        let mut blob = Vec::new();
        let mut views = vec![];
        let mut accessors = vec![];
        for part in 0..3 {
            for (bytes, kind, component) in [
                (position_bytes(part), "VEC3", 5126),
                (index_bytes(), "SCALAR", 5125),
            ] {
                accessors.push(json!({"bufferView":views.len(),"componentType":component,"count":3,"type":kind}));
                views.push(json!({"buffer":0,"byteOffset":blob.len(),"byteLength":bytes.len()}));
                blob.extend(bytes);
            }
        }
        let primitive =
            |i: usize| json!({"attributes":{"POSITION":2*i},"indices":2*i+1,"material":i});
        let bone = |node: usize| json!({"node":node});
        let mut nodes = vec![json!({}); 5];
        nodes.push(json!({"mesh":0,"skin":0}));
        nodes.push(json!({"mesh":1,"skin":0}));
        // Same joints, separate skin. A part may not switch to it.
        let skin = json!({"joints":[0,1,2,3,4]});
        let mut doc = json!({"asset":{"version":"2.0"},"nodes":nodes,"skins":[skin,skin],
            "meshes":[{"primitives":[primitive(0)]},{"primitives":[primitive(1),primitive(2)]}],
            "materials":[{},{},{}],"accessors":accessors,"bufferViews":views,
            "buffers":[{"byteLength":blob.len()}],"extensionsUsed":["VRMC_vrm"],
            "extensions":{"VRMC_vrm":{"humanoid":{"humanBones":{"chest":bone(0),"hips":bone(1),
                "leftUpperLeg":bone(2),"rightUpperLeg":bone(3),"spine":bone(4)}}}}});
        edit(&mut doc);
        let mut doc = doc.to_string().into_bytes();
        doc.resize(doc.len().next_multiple_of(4), b' ');
        let word = |n: usize| (n as u32).to_le_bytes();
        let mut glb = b"glTF".to_vec();
        glb.extend([word(2), word(28 + doc.len() + blob.len()), word(doc.len())].concat());
        glb.extend(b"JSON");
        glb.extend(&doc);
        glb.extend(word(blob.len()));
        glb.extend(b"BIN\0");
        glb.extend(blob);
        glb
    }

    /// Write the avatar and its sidecar. Without extras the manifest has
    /// exactly the keys that v1 files had before `extra_parts`.
    pub fn write(path: &Path, extras: usize, edit: impl FnOnce(&mut Value)) {
        let avatar = glb();
        let mut table = Vec::new();
        for positions in &PARTS[..=extras] {
            for (i, &p) in positions.iter().enumerate() {
                let row = region_rows(p);
                table.extend([i as u32, row.len() as u32].map(u32::to_le_bytes).concat());
                for (id, values) in row {
                    table.extend(id.to_le_bytes());
                    table.extend(values.map(f32::to_le_bytes).concat());
                }
            }
        }
        let part = |i: usize| {
            json!({"vertex_sha256":sha(position_bytes(i)),"index_sha256":sha(index_bytes()),
                "node":5+i.min(1),"mesh":i.min(1),"primitive":i.saturating_sub(1),
                "skin":0,"material":i,"vertices":3})
        };
        let regions: Vec<_> = NAMES
            .iter()
            .zip([0, 0, 1, 1, 2, 3, 2, 3, 4])
            .map(|(name, anchor)| {
                let mut region =
                    serde_json::to_value(super::super::region::tests::sample()).unwrap();
                region["name"] = json!(name);
                region["anchor"] = json!(anchor);
                region
            })
            .collect();
        let mut manifest = part(0);
        for (key, value) in [
            ("version", json!(1)),
            ("avatar_sha256", json!(sha(&avatar))),
            ("table_sha256", json!(sha(&table))),
            ("bytes", json!(table.len())),
            ("regions", json!(regions)),
            ("contact_pairs", json!([])),
            ("corrective_deltas", json!([])),
        ] {
            manifest[key] = value;
        }
        if extras > 0 {
            manifest["extra_parts"] = (1..=extras).map(part).collect();
        }
        edit(&mut manifest);
        std::fs::write(path, avatar).unwrap();
        std::fs::write(path.with_extension("secondary.bin"), table).unwrap();
        std::fs::write(path.with_extension("secondary.json"), manifest.to_string()).unwrap();
    }

    /// Spawn what the importer would: five joints and the three primitives.
    pub fn spawn(world: &mut World, owner: Entity) -> ([Entity; 5], [Entity; 3]) {
        world.init_resource::<Assets<Gltf>>();
        world.init_resource::<Assets<GltfMesh>>();
        let meshes = PARTS.map(|positions| {
            world.resource_mut::<Assets<Mesh>>().add(
                Mesh::new(
                    bevy::mesh::PrimitiveTopology::TriangleList,
                    bevy::asset::RenderAssetUsages::default(),
                )
                .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, positions.to_vec())
                .with_inserted_indices(Indices::U32(vec![0, 1, 2])),
            )
        });
        let primitive = |mesh: usize, index: usize| GltfPrimitive {
            index,
            parent_mesh_index: mesh,
            name: String::new(),
            mesh: meshes[mesh + index].clone(),
            material: None,
            extras: None,
            material_extras: None,
        };
        let meshes_by_node = [
            vec![primitive(0, 0)],
            vec![primitive(1, 0), primitive(1, 1)],
        ];
        let imported = meshes_by_node.map(|primitives| {
            world.resource_mut::<Assets<GltfMesh>>().add(GltfMesh {
                index: primitives[0].parent_mesh_index,
                name: String::new(),
                primitives,
                extras: None,
            })
        });
        let source = bevy::gltf::gltf::Gltf::from_slice_without_validation(&glb()).unwrap();
        let avatar = world.resource_mut::<Assets<Gltf>>().add(Gltf {
            scenes: vec![],
            named_scenes: default(),
            meshes: imported.to_vec(),
            named_meshes: default(),
            materials: vec![],
            named_materials: default(),
            nodes: vec![],
            named_nodes: default(),
            skins: vec![],
            named_skins: default(),
            default_scene: None,
            animations: vec![],
            named_animations: default(),
            source: Some(source),
        });
        world.entity_mut(owner).insert(VrmHandle(avatar));
        let nodes: [Entity; 7] = std::array::from_fn(|i| {
            world
                .spawn((
                    ChildOf(owner),
                    VrmNodeIndex(i),
                    Transform::default(),
                    GlobalTransform::default(),
                ))
                .id()
        });
        let parts = std::array::from_fn(|i| {
            let mut source = MToonMaterial {
                base_color: Color::srgb(0.8, 0.6, 0.4),
                ..default()
            };
            source.outline.mode = OutlineWidthMode::WorldCoordinates;
            source.outline.width_factor = 0.00055;
            let material = world.resource_mut::<Assets<MToonMaterial>>().add(source);
            world
                .spawn((
                    ChildOf(nodes[5 + i.min(1)]),
                    GltfMaterialName(["skin", "tights", "cotton"][i].into()),
                    Mesh3d(meshes[i].clone()),
                    SkinnedMesh::default(),
                    MeshMaterial3d(material),
                ))
                .id()
        });
        (std::array::from_fn(|i| nodes[i]), parts)
    }

    fn row(source: u32, w: f32) -> Vec<u8> {
        [source, 1, 0, w.to_bits(), 0, 0]
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect()
    }

    #[test]
    fn remap_rejects_cracks_bad_weights_and_lengths() {
        let seam = [[0.; 3]; 2];
        let data = [row(0, 0.8), row(0, 0.8)].concat();
        assert_eq!(decode(&data, &[seam]).unwrap().len(), 1);
        for second in [
            row(1, 0.8),
            row(0, 0.7),
            row(0, f32::NAN),
            row(0, 1.1),
            row(0, -0.5),
        ] {
            assert!(decode(&[row(0, 0.8), second].concat(), &[seam]).is_none());
        }
        assert!(decode(&data[1..], &[seam]).is_none());
        assert!(decode(&data, &[&seam[..1]]).is_none());
        let mut overflow = row(0, 0.8);
        overflow[4] = 2;
        overflow.extend(
            [1, 0.8f32.to_bits(), 0, 0]
                .into_iter()
                .flat_map(u32::to_le_bytes),
        );
        assert!(decode(&overflow, &[&seam[..1]]).is_none());
    }

    #[test]
    fn a_part_that_is_not_a_triangle_list_rejects_the_whole_sidecar() {
        let dir = std::env::temp_dir().join(format!("elnath-mode-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("avatar.vrm");
        let mut world = World::new();
        world.init_resource::<Assets<Mesh>>();
        world.init_resource::<Assets<MToonMaterial>>();
        let owner = world.spawn_empty().id();
        spawn(&mut world, owner);
        // Index counts and hashes stay valid, so only the mode can reject.
        let mut load = |part: usize, mode: u32| {
            let avatar = glb_with(|doc| {
                doc["meshes"][part.min(1)]["primitives"][part.saturating_sub(1)]["mode"] =
                    json!(mode);
            });
            write(&path, 2, |m| m["avatar_sha256"] = json!(sha(&avatar)));
            std::fs::write(&path, &avatar).unwrap();
            let source = bevy::gltf::gltf::Gltf::from_slice_without_validation(&avatar).unwrap();
            let handle = world.get::<VrmHandle>(owner).unwrap().0.clone();
            let mut assets = world.resource_mut::<Assets<Gltf>>();
            assets.get_mut(&handle).unwrap().source = Some(source);
            regional(&world, owner, &path).is_some()
        };
        let bound: Vec<_> = (0..3)
            .flat_map(|part| (0..7).map(move |mode| (part, mode)))
            .filter(|&(part, mode)| load(part, mode))
            .collect();
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(bound, [(0, 4), (1, 4), (2, 4)]);
    }

    #[test]
    fn part_tables_restart_source_indices_and_agree_on_shared_vertices() {
        let first = [[1., 0., 0.], [0.; 3]];
        let second = [[0.; 3], [0., 1., 0.]];
        let shared = [row(0, 0.8), row(1, 0.5), row(0, 0.5), row(1, 0.3)].concat();
        assert_eq!(decode(&shared, &[first, second]).unwrap().len(), 3);
        // The second part's origin disagrees with the first, then is absent.
        let torn = [row(0, 0.8), row(1, 0.5), row(0, 0.4), row(1, 0.3)].concat();
        assert!(decode(&torn, &[first, second]).is_none());
        assert!(decode(&shared[..48], &[first, second]).is_none());
        assert!(decode(&shared, &[first]).is_none());
    }

    /// An authored entry for the second primitive, a tights-like triangle whose
    /// upper two vertices are A and B.
    pub fn garment_spec() -> Value {
        json!({"part":{"vertex_sha256":sha(position_bytes(1)),"index_sha256":sha(index_bytes()),
                "node":6,"mesh":1,"primitive":0,"skin":0,"material":1,"vertices":3},
            "layer":"skirt","pin":{"top_fraction":0.5}})
    }

    /// Skin an imported primitive to the five joints at an identity bind pose.
    pub fn skin_to(world: &mut World, entity: Entity, joints: [Entity; 5]) {
        world.init_resource::<Assets<SkinnedMeshInverseBindposes>>();
        let inverse_bindposes = world
            .resource_mut::<Assets<SkinnedMeshInverseBindposes>>()
            .add(vec![Mat4::IDENTITY; 5]);
        world.entity_mut(entity).insert(SkinnedMesh {
            inverse_bindposes,
            joints: joints.to_vec(),
        });
    }

    #[test]
    fn authored_cloth_is_optional_and_a_bad_entry_never_breaks_the_sidecar() {
        let dir = std::env::temp_dir().join(format!("elnath-garment-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("avatar.vrm");
        let mut world = World::new();
        world.init_resource::<Assets<Mesh>>();
        world.init_resource::<Assets<MToonMaterial>>();
        let owner = world.spawn_empty().id();
        let (joints, parts) = spawn(&mut world, owner);
        skin_to(&mut world, parts[1], joints);
        let load = |entries: Option<Value>| {
            write(&path, 0, |m| {
                if let Some(entries) = entries {
                    m["authored_cloth"] = entries;
                }
            });
            regional(&world, owner, &path).unwrap()
        };
        // A manifest without the field, and an empty list, ask for nothing.
        for entries in [None, Some(json!([]))] {
            let bound = load(entries);
            assert!(!bound.authored_requested && bound.authored.is_empty());
        }
        let bound = load(Some(json!([garment_spec()])));
        assert!(bound.authored_requested);
        assert_eq!(bound.authored.len(), 1);
        assert_eq!(bound.authored[0].entity, parts[1]);
        assert_eq!(bound.authored[0].slot, 0);
        assert_eq!(bound.authored[0].topology.nodes(), 3);
        // Listed vertex indices pin the same way as the band.
        let mut listed = garment_spec();
        listed["pin"] = json!({"vertices":[0, 1]});
        assert_eq!(load(Some(json!([listed]))).authored.len(), 1);
        // The second entry repeats the first, so only one is taken.
        let twice = load(Some(json!([garment_spec(), garment_spec()])));
        assert_eq!(twice.authored.len(), 1);
        for (pointer, value) in [
            ("/part/vertex_sha256", json!("0")),
            ("/part/index_sha256", json!("0")),
            ("/part/node", json!(99)),
            ("/part/mesh", json!(9)),
            ("/part/primitive", json!(2)),
            ("/part/vertices", json!(0)),
            ("/part/vertices", json!(2)),
            // The first primitive is already the regional skin.
            (
                "/part",
                json!({"vertex_sha256":sha(position_bytes(0)),"index_sha256":sha(index_bytes()),
                    "node":5,"mesh":0,"primitive":0,"skin":0,"material":0,"vertices":3}),
            ),
            ("/layer", json!("cape")),
            ("/pin", json!({})),
            ("/pin", json!({"vertices":[3]})),
            ("/pin", json!({"vertices":[0, 1, 2]})),
            ("/pin", json!({"top_fraction":0})),
            ("/pin", json!({"top_fraction":2})),
            ("/pin", json!({"top_fraction":1})),
            ("/pin", json!({"radius":1})),
        ] {
            let mut entry = garment_spec();
            *entry.pointer_mut(pointer).unwrap() = value.clone();
            let bound = load(Some(json!([entry])));
            assert!(bound.authored_requested, "{pointer} {value}");
            assert!(bound.authored.is_empty(), "{pointer} {value}");
        }
        // A missing anchor bone, then a value that is not an object at all.
        let mut sleeve = garment_spec();
        sleeve["layer"] = json!("sleeve");
        assert!(load(Some(json!([sleeve]))).authored.is_empty());
        let mixed = load(Some(json!([7, garment_spec()])));
        assert_eq!(mixed.authored.len(), 1);
        // Last, since it edits the world. A mesh over the raw index cap or with morph targets, and an anchor
        // bind pose that cannot be decomposed, all leave the primitive skinned.
        let handle = world.get::<Mesh3d>(parts[1]).unwrap().0.clone();
        let original = world
            .resource::<Assets<Mesh>>()
            .get(&handle)
            .unwrap()
            .clone();
        let rejected = |world: &World| {
            let bound = regional(world, owner, &path).unwrap();
            bound.authored_requested && bound.authored.is_empty()
        };
        write(&path, 0, |m| m["authored_cloth"] = json!([garment_spec()]));
        for over in [true, false] {
            let mut mesh = original.clone();
            if over {
                let indices = [0, 1, 2].repeat(MAX_AUTHORED_INDICES / 3 + 1);
                mesh.insert_indices(Indices::U32(indices));
            } else {
                mesh.set_morph_targets(vec![MorphAttributes::default(); 3]);
            }
            let mut meshes = world.resource_mut::<Assets<Mesh>>();
            *meshes.get_mut(&handle).unwrap() = mesh;
            assert!(rejected(&world), "over the index cap: {over}");
        }
        *world
            .resource_mut::<Assets<Mesh>>()
            .get_mut(&handle)
            .unwrap() = original;
        let poses = world.get::<SkinnedMesh>(parts[1]).unwrap();
        let poses = poses.inverse_bindposes.clone();
        for bad in [
            Mat4::ZERO,
            Mat4::from_cols(Vec4::X, Vec4::Y, Vec4::ZERO, Vec4::W),
        ] {
            for bad in [bad, bad * f32::NAN] {
                let mut assets = world.resource_mut::<Assets<SkinnedMeshInverseBindposes>>();
                *assets.get_mut(&poses).unwrap() = vec![bad; 5].into();
                assert!(rejected(&world), "{bad}");
            }
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
