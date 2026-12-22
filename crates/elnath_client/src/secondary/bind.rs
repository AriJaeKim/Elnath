//! Read-only stock inventory. Keep source indices even when several shapes share a node.
use bevy::{gltf::Gltf, prelude::*};
use bevy_vrm1::prelude::*;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashSet;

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
