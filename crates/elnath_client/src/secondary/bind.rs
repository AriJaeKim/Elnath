//! Validate stock inventory and optional regional bindings against the imported instance.
use super::region::{Cage, Region};
use bevy::{gltf::Gltf, prelude::*};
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
    #[serde(default)]
    cloth: bool,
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

pub(super) struct Binding {
    pub cloth: bool,
    pub part: Entity,
    pub cages: Vec<Cage>,
    pub positions: Vec<Vec3>,
    pub neighbors: Vec<[usize; 2]>,
    pub weights: Vec<Vec<Vec4>>,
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

fn decode(mut data: &[u8], positions: &[[f32; 3]]) -> Option<HashMap<[u32; 3], Vec<Vec4>>> {
    use std::io::Read;
    let mut word = || {
        let mut bytes = [0; 4];
        data.read_exact(&mut bytes).ok()?;
        Some(u32::from_le_bytes(bytes))
    };
    let mut canonical = HashMap::new();
    let mut rows = HashMap::new();
    for (i, &p) in positions.iter().enumerate() {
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
    data.is_empty().then_some(rows)
}

pub(super) fn regional(world: &World, owner: Entity, path: &Path) -> Option<Binding> {
    let manifest = bounded(&path.with_extension("secondary.json"), 128 << 10)?;
    let m: Manifest = serde_json::from_slice(&manifest).ok()?;
    let ([], []) = (m.contact_pairs, m.corrective_deltas);
    if m.version != 1 || !(1..=250_000).contains(&m.vertices) || m.bytes > 32 << 20 {
        return None;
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
    let node = src.nodes().nth(m.node)?;
    let skin = node.skin()?;
    let mesh = node.mesh()?;
    let primitive = mesh.primitives().nth(m.primitive)?;
    if skin.index() != m.skin
        || mesh.index() != m.mesh
        || primitive.material().index() != Some(m.material)
    {
        return None;
    }
    let reader = primitive.reader(|b| (b.index() == 0 && b.length() <= blob.len()).then_some(blob));
    let reader_positions = reader.read_positions()?;
    if reader_positions.len() != m.vertices {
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
        if i as usize >= m.vertices {
            return None;
        }
        indices.update(i.to_le_bytes());
    }
    if hex_digest(vertices) != m.vertex_sha256 || hex_digest(indices) != m.index_sha256 {
        return None;
    }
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
    // The VRM first-person split compacts the body in triangle order. Every
    // exact coincident source was checked for identical seam weights above.
    let handle = &world
        .resource::<Assets<bevy::gltf::GltfMesh>>()
        .get(asset.meshes.get(m.mesh)?)?
        .primitives
        .get(m.primitive)?
        .mesh;
    let part = world
        .get::<Children>(*nodes.get(&m.node)?)?
        .iter()
        .find(|&e| world.get::<Mesh3d>(e).is_some_and(|h| h.0 == *handle))?;
    world.get::<bevy::mesh::skinning::SkinnedMesh>(part)?;
    let rendered = world.resource::<Assets<Mesh>>().get(handle)?;
    let positions: Vec<Vec3> = rendered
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
    let mut indices = rendered.try_indices().ok()?.iter();
    while let Some(a) = indices.next() {
        let b = indices.next()?;
        let c = indices.next()?;
        for (i, j, k) in [(a, b, c), (b, c, a), (c, a, b)] {
            *neighbors.get_mut(i)? = [j, k];
        }
    }
    Some(Binding {
        cloth: m.cloth,
        part,
        cages,
        positions,
        neighbors,
        weights,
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
mod sidecar_tests {
    use super::*;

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
        assert_eq!(decode(&data, &seam).unwrap().len(), 1);
        for second in [
            row(1, 0.8),
            row(0, 0.7),
            row(0, f32::NAN),
            row(0, 1.1),
            row(0, -0.5),
        ] {
            assert!(decode(&[row(0, 0.8), second].concat(), &seam).is_none());
        }
        assert!(decode(&data[1..], &seam).is_none());
        assert!(decode(&data, &seam[..1]).is_none());
        let mut overflow = row(0, 0.8);
        overflow[4] = 2;
        overflow.extend(
            [1, 0.8f32.to_bits(), 0, 0]
                .into_iter()
                .flat_map(u32::to_le_bytes),
        );
        assert!(decode(&overflow, &seam[..1]).is_none());
    }
}
