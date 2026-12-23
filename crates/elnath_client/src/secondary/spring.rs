//! Whole-instance ownership. Restore the player's animation channels before each clip sample.
use super::{
    bind::Inventory,
    clock::{self, Clock},
    contact::{self, Shape},
    kawaii::Limits,
};
use crate::{atmosphere::EnvironmentWind, avatar::PlayerRig, online::Snapshot};
use bevy::{
    ecs::{lifecycle::HookContext, world::DeferredWorld},
    prelude::*,
};
use bevy_vrm1::prelude::*;
use std::collections::HashMap;

const VRM_STEP_S: f32 = 1. / 60.;
const PASSES: usize = 4;

#[derive(Component)]
pub(crate) struct Managed;

#[derive(Default, Clone, serde::Serialize)]
pub(crate) struct Stats {
    substeps: usize,
    spring_steps: usize,
    reset: Option<&'static str>,
    anchors: usize,
    peak_linear_acceleration_mps2: f32,
    peak_angular_acceleration_rad_s2: f32,
    pub sphere_pushes: usize,
    pub capsule_pushes: usize,
    nonuniform_scale: bool,
    max_residual_mm: f32,
    max_presented_residual_mm: f32,
    min_unavoidable_overlap_mm: f32,
    pub max_length_error_mm: f32,
    pub invalid: bool,
}

#[derive(Component, Default)]
#[component(on_remove = give_back)]
pub(crate) struct Owned {
    nodes: Vec<Node>,
    chains: Vec<Chain>,
    anchors: Vec<Entity>,
    body: Option<[usize; 3]>,
    clock: Clock,
    previous: Vec<Transform>,
    // World acceleration for the stylized limits. None keeps their default.
    wind: Option<Vec3>,
    pub stats: Stats,
}

// Parents precede children. Skipped transforms are read-only. Only a joint
// at the end of a span can need compensation for inherited stretch.
struct Node {
    entity: Entity,
    parent: Option<usize>,
    pair: Option<Pair>,
    saved_translation: Option<Vec3>,
}

struct Chain {
    root: SpringRoot,
    center: Option<usize>,
    colliders: Vec<usize>,
    shapes: Vec<Shape>,
    old_shapes: Vec<Shape>,
    presented: Vec<Shape>,
    space: GlobalTransform,
    limits: Option<Limits>,
    torso_contact: bool,
}

struct Pair {
    chain: usize,
    bind: Quat,
    path: Vec<usize>,
    history: Option<History>,
    chest_side: Option<f32>,
    saved: Option<Quat>,
    previous: Quat,
    current: Quat,
    length_m: f32,
    normals: Vec<Vec3>,
}

struct History {
    prev: Vec3,
    tail: Vec3,
    world: Vec3,
}

pub(super) fn register(app: &mut App) {
    app.add_systems(PreUpdate, restore_animation)
        .add_systems(
            PostUpdate,
            takeover
                .after(VrmSystemSets::PropagateAfterExpressions)
                .before(super::load),
        )
        .add_systems(
            PostUpdate,
            solve.in_set(VrmSystemSets::SpringBone).after(takeover),
        );
}

type NewRig = (With<PlayerRig>, With<Initialized>, Changed<Inventory>);

fn takeover(mut commands: Commands, rigs: Query<Entity, NewRig>) {
    for owner in &rigs {
        // Bevy flushes this command before load. Recheck every reference inside
        // one exclusive world borrow before moving the first component.
        commands.queue(move |world: &mut World| {
            claim(world, owner);
        });
    }
}

#[derive(Default)]
struct Layout {
    nodes: Vec<Node>,
    indices: HashMap<Entity, usize>,
}

impl Layout {
    fn include(&mut self, world: &World, entity: Entity, owner: Entity) -> Option<usize> {
        if let Some(index) = self.indices.get(&entity) {
            return Some(*index);
        }
        let mut path = Vec::new();
        let mut cursor = entity;
        let mut parent = loop {
            if let Some(&id) = self.indices.get(&cursor) {
                break Some(id);
            }
            if path.contains(&cursor) {
                return None;
            }
            world.get::<Transform>(cursor)?;
            world.get::<GlobalTransform>(cursor)?;
            path.push(cursor);
            if cursor == owner {
                break None;
            }
            cursor = world.get::<ChildOf>(cursor)?.parent();
        };
        for entity in path.into_iter().rev() {
            let index = self.nodes.len();
            self.indices.insert(entity, index);
            self.nodes.push(Node {
                entity,
                parent,
                pair: None,
                saved_translation: None,
            });
            parent = Some(index);
        }
        parent
    }
}

fn prepare(world: &World, owner: Entity) -> Option<Owned> {
    let inventory = world.get::<Inventory>(owner)?;
    if !inventory.valid()
        || inventory.chains == 0
        || inventory.joints.len() != inventory.chains
        || world.get::<Owned>(owner).is_some()
    {
        return None;
    }
    let mut layout = Layout::default();
    let body = match (
        world.get::<HipsBoneEntity>(owner),
        world.get::<ChestBoneEntity>(owner),
    ) {
        (Some(hips), Some(chest)) => Some([
            layout.include(world, owner, owner)?,
            layout.include(world, hips.0, owner)?,
            layout.include(world, chest.0, owner)?,
        ]),
        _ => None,
    };
    let mut chains = Vec::new();
    for (index, joints) in inventory.joints.iter().enumerate() {
        let root = world.get::<SpringRoot>(*joints.first()?)?;
        if root.joints.0 != *joints || joints.len() < 2 {
            return None;
        }
        for &joint in joints {
            world.get::<SpringJointProps>(joint)?;
            if world.get::<Managed>(joint).is_some() {
                return None;
            }
            layout.include(world, joint, owner)?;
        }
        // Ties and coats may intentionally start inside the chest slab.
        // Only chains attached to the humanoid neck/head use our torso proxy.
        let mut cursor = Some(layout.indices[&joints[0]]);
        let mut torso_contact = false;
        while let Some(i) = cursor {
            let e = layout.nodes[i].entity;
            if world.get::<HeadBoneEntity>(owner).is_some_and(|b| b.0 == e)
                || world.get::<NeckBoneEntity>(owner).is_some_and(|b| b.0 == e)
            {
                torso_contact = true;
                break;
            }
            cursor = layout.nodes[i].parent;
        }
        for pair in joints.windows(2) {
            let head = layout.indices[&pair[0]];
            let mut child = layout.indices[&pair[1]];
            let mut path = Vec::new();
            while child != head {
                path.push(child);
                child = layout.nodes[child].parent?;
            }
            path.reverse();
            if path.is_empty() || layout.nodes[head].pair.is_some() {
                return None;
            }
            layout.nodes[head].pair = Some(Pair {
                chain: index,
                bind: world
                    .get::<RestTransform>(pair[0])
                    .map_or(world.get::<Transform>(pair[0])?.rotation, |rest| {
                        rest.0.rotation
                    }),
                path,
                history: None,
                chest_side: None,
                saved: None,
                previous: Quat::IDENTITY,
                current: Quat::IDENTITY,
                length_m: 0.,
                normals: vec![
                    Vec3::ZERO;
                    root.colliders.len() + usize::from(body.is_some() && torso_contact)
                ],
            });
        }
        let center = match root.center_node.0 {
            Some(e) => Some(layout.include(world, e, owner)?),
            None => None,
        };
        let colliders = root
            .colliders
            .iter()
            .map(|&(e, _)| layout.include(world, e, owner))
            .collect::<Option<_>>()?;
        chains.push(Chain {
            root: default(),
            center,
            colliders,
            shapes: vec![],
            old_shapes: vec![],
            presented: vec![],
            space: default(),
            limits: None,
            torso_contact,
        });
    }
    let mut anchors = vec![owner];
    macro_rules! anchor {
        ($($bone:ty),*) => {$(if let Some(b)=world.get::<$bone>(owner){anchors.push(b.0);})*};
    }
    anchor!(
        HipsBoneEntity,
        ChestBoneEntity,
        HeadBoneEntity,
        LeftUpperArmBoneEntity,
        RightUpperArmBoneEntity,
        LeftLowerArmBoneEntity,
        RightLowerArmBoneEntity,
        LeftUpperLegBoneEntity,
        RightUpperLegBoneEntity,
        LeftLowerLegBoneEntity,
        RightLowerLegBoneEntity,
        LeftHandBoneEntity,
        RightHandBoneEntity,
        LeftFootBoneEntity,
        RightFootBoneEntity
    );
    Some(Owned {
        nodes: layout.nodes,
        body,
        chains,
        anchors,
        ..default()
    })
}

fn claim(world: &mut World, owner: Entity) {
    let Some(mut rig) = prepare(world, owner) else {
        return;
    };
    for node in &rig.nodes {
        if let Some(pair) = &node.pair {
            let chain = &mut rig.chains[pair.chain];
            if chain.root.joints.is_empty() {
                chain.root = world
                    .entity_mut(node.entity)
                    .take::<SpringRoot>()
                    .expect("preflighted spring root");
                for &e in chain.root.joints.iter() {
                    world.entity_mut(e).insert(Managed);
                }
            }
        }
    }
    world
        .get_mut::<Inventory>(owner)
        .unwrap()
        .bypass_change_detection()
        .transfer();
    world.entity_mut(owner).insert(rig);
}

fn give_back(mut world: DeferredWorld, context: HookContext) {
    let owner = context.entity;
    let rig = std::mem::take(&mut *world.get_mut::<Owned>(owner).unwrap());
    if let Some(mut inventory) = world.get_mut::<Inventory>(owner) {
        // Explicit removal must not trigger takeover again on the next frame.
        inventory.bypass_change_detection().release();
    }
    for mut node in rig.nodes {
        if let Some(t) = world.get_mut::<Transform>(node.entity) {
            node.restore(t);
        }
    }
    let mut commands = world.commands();
    for chain in rig.chains {
        for &joint in chain.root.joints.iter() {
            commands.entity(joint).try_remove::<Managed>();
        }
        // A scene reload can already have replaced the root or despawned it.
        let head = chain.root.joints[0];
        commands.entity(head).try_insert_if_new(chain.root);
    }
}

impl Node {
    fn restore(&mut self, mut t: Mut<Transform>) {
        if let Some(rotation) = self.pair.as_mut().and_then(|p| p.saved.take()) {
            t.rotation = rotation;
        }
        if let Some(translation) = self.saved_translation.take() {
            t.translation = translation;
        }
    }
}

fn restore_animation(mut rigs: Query<&mut Owned>, mut bones: Query<&mut Transform>) {
    for mut rig in &mut rigs {
        for node in &mut rig.nodes {
            if let Ok(t) = bones.get_mut(node.entity) {
                node.restore(t);
            }
        }
    }
}

impl Chain {
    fn sample(&mut self, globals: &[GlobalTransform], stats: &mut Stats, display: bool) {
        let shapes = if display {
            &mut self.presented
        } else {
            self.space = self.center.map(|i| globals[i]).unwrap_or_default();
            std::mem::swap(&mut self.old_shapes, &mut self.shapes);
            &mut self.shapes
        };
        shapes.clear();
        for (&i, &(_, shape)) in self.colliders.iter().zip(self.root.colliders.iter()) {
            stats.nonuniform_scale |= contact::scale(globals[i]).1;
            shapes.push(Shape::world(shape, globals[i]));
        }
        if self.torso_contact
            && let Some(limits) = self.limits
        {
            shapes.push(limits.torso);
        }
    }
}

impl Pair {
    // When a moving surface pushes into another collider, the swept planes
    // can conflict even though the final pose has a feasible solution.
    // Resolve the final shapes without replaying the motion a second time.
    fn settle(
        shapes: &[Shape],
        normals: &[Vec3],
        head: Vec3,
        rest: Vec3,
        hit: f32,
        point: &mut Vec3,
    ) -> bool {
        let mut changed = false;
        for _ in 0..PASSES {
            let mut contact = false;
            for (shape, &normal) in shapes.iter().zip(normals) {
                let mut prior = normal;
                contact |= shape.constrain(head, rest, point, hit, &mut prior);
            }
            if !contact {
                break;
            }
            changed = true;
        }
        if changed {
            contact::resolve_overlap(shapes, head, rest, hit, point);
        }
        changed
    }

    fn reset(&mut self) {
        self.history = None;
        self.chest_side = None;
        self.previous = Quat::IDENTITY;
        self.current = Quat::IDENTITY;
        self.normals.fill(Vec3::ZERO);
    }

    fn project_display(
        &self,
        chain: &Chain,
        head: Vec3,
        rest: Vec3,
        hit: f32,
        point: &mut Vec3,
    ) -> bool {
        if let Some(limits) = chain.limits {
            limits.project(head, rest, hit, self.chest_side, point);
        }
        Self::settle(&chain.presented, &self.normals, head, rest, hit, point)
            || chain.limits.is_some()
    }

    fn integrate(
        &mut self,
        chain: &Chain,
        head: Vec3,
        rest: Vec3,
        props: &SpringJointProps,
        hit: f32,
        stats: &mut Stats,
    ) -> Option<Vec3> {
        let inverse = chain.space.affine().inverse();
        let direction = rest.try_normalize()?;
        let seed = inverse.transform_point3(head + rest);
        let history = self.history.get_or_insert(History {
            prev: seed,
            tail: seed,
            world: head + rest,
        });
        let current = chain.space.transform_point(history.tail);
        let prev = chain.space.transform_point(history.prev);
        // Authored drag and gravity are per 60 Hz step. Humanoid rigs add
        // one fixed-step wind acceleration here, independent of packet timing.
        let velocity = current - prev;
        let drift = match chain.limits {
            Some(limits) => limits.drift(velocity, props.drag_force, rest.length(), VRM_STEP_S),
            None => velocity * (1. - props.drag_force),
        };
        let trial = current
            + drift
            + VRM_STEP_S * (direction * props.stiffness + props.gravity_dir * props.gravity_power);
        if !trial.is_finite() {
            return None;
        }
        let mut next = head + (trial - head).try_normalize().unwrap_or(direction) * rest.length();
        for _ in 0..PASSES {
            let mut changed = false;
            if let Some(limits) = chain.limits {
                limits.project(head, rest, hit, self.chest_side, &mut next);
            }
            for (i, &shape) in chain.shapes.iter().enumerate() {
                let normal = &mut self.normals[i];
                // Recheck the entire path after length or another collider
                // changes the target, even if the final static gap is clear.
                let swept = chain
                    .old_shapes
                    .get(i)
                    .is_some_and(|&old| shape.sweep(old, history.world, &mut next, hit, normal));
                if swept {
                    next = shape.project_sweep(head, rest, next, *normal);
                }
                if shape.constrain(head, rest, &mut next, hit, normal) || swept {
                    changed = true;
                    if shape.capsule {
                        stats.capsule_pushes += 1;
                    } else {
                        stats.sphere_pushes += 1;
                    }
                }
            }
            if !changed {
                break;
            }
        }
        contact::resolve_overlap(&chain.shapes, head, rest, hit, &mut next);
        if chain.shapes.iter().any(|s| s.gap(next, hit) < -1e-5) {
            Self::settle(&chain.shapes, &self.normals, head, rest, hit, &mut next);
        }
        for shape in &chain.shapes {
            stats.max_residual_mm = stats.max_residual_mm.max(-1000. * shape.gap(next, hit));
        }
        let tail = inverse.transform_point3(next);
        if !tail.is_finite() {
            return None;
        }
        *history = History {
            prev: history.tail,
            tail,
            world: next,
        };
        Some(next - head)
    }
}

type Bones<'w, 's> = Query<
    'w,
    's,
    (
        &'static mut Transform,
        &'static GlobalTransform,
        Option<&'static SpringJointProps>,
    ),
>;

fn solve(
    time: Res<Time>,
    snapshot: Option<Res<Snapshot>>,
    wind: Option<Res<EnvironmentWind>>,
    mut rigs: Query<&mut Owned, With<Initialized>>,
    mut bones: Bones,
) {
    for mut rig in &mut rigs {
        rig.stats = default();
        rig.wind = wind.as_ref().map(|w| w.acceleration);
        if rig
            .frame(
                time.elapsed_secs_f64(),
                snapshot.as_ref().map(|s| s.tick),
                &mut bones,
            )
            .is_none()
        {
            rig.stats.invalid = true;
            rig.clock = default();
        }
    }
}

impl Owned {
    pub fn matches(&self, inventory: &Inventory) -> bool {
        self.chains.len() == inventory.chains
            && self
                .chains
                .iter()
                .zip(&inventory.joints)
                .all(|(chain, joints)| chain.root.joints.0 == *joints)
    }

    fn frame(&mut self, now: f64, packet: Option<u64>, bones: &mut Bones) -> Option<()> {
        let anchors = self
            .anchors
            .iter()
            .map(|&e| clock::basis(*bones.get(e).ok()?.1))
            .collect::<Option<Vec<_>>>()?;
        let batch = self.clock.advance(now, packet, anchors)?;
        self.stats.anchors = self.clock.anchors.len();
        for a in &self.clock.anchors {
            if !a.acceleration.is_finite() || !a.angular_acceleration.is_finite() {
                return None;
            }
            self.stats.peak_linear_acceleration_mps2 = self
                .stats
                .peak_linear_acceleration_mps2
                .max(a.acceleration.length());
            self.stats.peak_angular_acceleration_rad_s2 = self
                .stats
                .peak_angular_acceleration_rad_s2
                .max(a.angular_acceleration.length());
        }
        self.stats.substeps = batch.steps;
        self.stats.spring_steps = batch.spring_fractions.len();
        self.stats.reset = batch.reset;
        let mut source = Vec::with_capacity(self.nodes.len());
        for node in &self.nodes {
            let (local, global, _) = bones.get(node.entity).ok()?;
            if !clock::valid(local) {
                return None;
            }
            let mut pose = if node.parent.is_none() {
                clock::basis(*global)?
            } else {
                *local
            };
            if let Some(pair) = &node.pair {
                pose.rotation = pair.bind;
            }
            source.push(pose);
        }
        if batch.reset.is_some() {
            for node in &mut self.nodes {
                if let Some(pair) = &mut node.pair {
                    pair.reset();
                }
            }
            for chain in &mut self.chains {
                chain.shapes.clear();
            }
            self.evaluate(&source, bones, None, true)?;
        } else {
            for t in batch.spring_fractions {
                let inputs: Vec<_> = self
                    .previous
                    .iter()
                    .zip(&source)
                    .map(|(&a, &b)| clock::interpolate(a, b, t))
                    .collect();
                self.evaluate(&inputs, bones, None, false)?;
            }
        }
        let output = self.evaluate(&source, bones, Some(batch.display), false)?;
        // Commit only after every pair has a finite result.
        for ((node, local), input) in self.nodes.iter_mut().zip(output).zip(&source) {
            if local.translation != input.translation {
                let mut bone = bones.get_mut(node.entity).ok()?.0;
                node.saved_translation = Some(bone.translation);
                bone.translation = local.translation;
            }
            if let Some(pair) = &mut node.pair {
                let mut bone = bones.get_mut(node.entity).ok()?.0;
                pair.saved = Some(bone.rotation);
                bone.rotation = local.rotation;
            }
        }
        self.previous = source;
        Some(())
    }

    fn evaluate(
        &mut self,
        source: &[Transform],
        bones: &Bones,
        display: Option<f32>,
        seed: bool,
    ) -> Option<Vec<Transform>> {
        let mut globals = Vec::<GlobalTransform>::with_capacity(source.len());
        for (node, &local) in self.nodes.iter().zip(source) {
            let parent = node.parent.map(|p| globals[p]).unwrap_or_default();
            globals.push(parent.mul_transform(local));
        }
        let limits = match self.body {
            Some(ids) => {
                let mut limits = Limits::sample(ids.map(|i| globals[i]))?;
                limits.wind = self.wind.unwrap_or(limits.wind);
                Some(limits)
            }
            None => None,
        };
        for chain in &mut self.chains {
            chain.limits = limits;
            chain.sample(&globals, &mut self.stats, display.is_some());
        }
        // Measure the fitted spans before rotating any ancestor. Under
        // nonuniform scale a solved parent can stretch the next rest vector.
        for (i, node) in self.nodes.iter_mut().enumerate() {
            if let Some(pair) = &mut node.pair {
                let end = globals[*pair.path.last()?].translation();
                pair.length_m = end.distance(globals[i].translation());
                if !pair.length_m.is_finite() || pair.length_m < 1e-7 {
                    return None;
                }
            }
        }
        let mut output = source.to_vec();
        for (i, node) in self.nodes.iter_mut().enumerate() {
            let parent = node.parent.map(|p| globals[p]).unwrap_or_default();
            let base = parent.mul_transform(output[i]);
            if let Some(pair) = &mut node.pair {
                let end = pair
                    .path
                    .iter()
                    .fold(base, |t, &j| t.mul_transform(source[j]));
                let head = base.translation();
                let rest = (end.translation() - head).try_normalize()? * pair.length_m;
                let chain = &self.chains[pair.chain];
                let props = bones.get(node.entity).ok()?.2?;
                let (scale, approx) = contact::scale(base);
                self.stats.nonuniform_scale |= approx;
                let hit = props.hit_radius * scale;
                let inverse = parent.affine().inverse();
                let aim = |target: Vec3| -> Option<Quat> {
                    let from = inverse.transform_vector3(rest).try_normalize()?;
                    let to = inverse.transform_vector3(target).try_normalize()?;
                    Some(Quat::from_rotation_arc(from, to).normalize())
                };
                if display.is_none()
                    && chain.torso_contact
                    && let Some(limits) = chain.limits
                {
                    pair.chest_side = Some(limits.chest_side(head, pair.chest_side));
                }
                let delta = if let Some(t) = display {
                    // Reproject interpolated poses without modifying fixed-step history.
                    let rotation = pair.previous.slerp(pair.current, t);
                    let aimed = parent
                        .affine()
                        .transform_vector3(rotation * inverse.transform_vector3(rest));
                    let mut point = head + aimed.try_normalize()? * pair.length_m;
                    if pair.project_display(chain, head, rest, hit, &mut point) {
                        aim(point - head)?
                    } else {
                        rotation
                    }
                } else if seed {
                    let tail = chain
                        .space
                        .affine()
                        .inverse()
                        .transform_point3(end.translation());
                    if !tail.is_finite() {
                        return None;
                    }
                    pair.history = Some(History {
                        prev: tail,
                        tail,
                        world: end.translation(),
                    });
                    Quat::IDENTITY
                } else {
                    let next = pair.integrate(chain, head, rest, props, hit, &mut self.stats)?;
                    pair.previous = pair.current;
                    pair.current = aim(next)?;
                    pair.current
                };
                output[i].rotation = (delta * source[i].rotation).normalize();
                if !clock::valid(&output[i]) {
                    return None;
                }
                // A local rotation under a nonuniform parent sweeps an ellipsoid.
                // Keep the solved direction and move only the endpoint back onto
                // the fitted world sphere, before evaluating any downstream pair.
                if contact::scale(parent).1 {
                    let (&tail, skipped) = pair.path.split_last()?;
                    let tail_parent = skipped
                        .iter()
                        .fold(parent.mul_transform(output[i]), |t, &j| {
                            t.mul_transform(output[j])
                        });
                    let span = tail_parent.transform_point(output[tail].translation) - head;
                    let correction = span.try_normalize()? * pair.length_m - span;
                    if correction.length_squared() > 1e-12 {
                        output[tail].translation +=
                            tail_parent.affine().inverse().transform_vector3(correction);
                        if !clock::valid(&output[tail]) {
                            return None;
                        }
                    }
                }
            }
            globals[i] = parent.mul_transform(output[i]);
        }
        Some(output)
    }

    // Independent measurement from the plugin's final propagation, not the
    // projected point. Skipped nodes belong to the head-to-tail span.
    pub fn measure(
        &self,
        globals: &Query<&GlobalTransform>,
        props: &Query<&SpringJointProps>,
    ) -> Option<Stats> {
        let mut stats = self.stats.clone();
        for node in &self.nodes {
            if let Some(pair) = &node.pair {
                let tail = self.nodes[*pair.path.last()?].entity;
                let head = *globals.get(node.entity).ok()?;
                let point = globals.get(tail).ok()?.translation();
                let length = head.translation().distance(point);
                let hit = props.get(node.entity).ok()?.hit_radius * contact::scale(head).0;
                for &(e, shape) in self.chains[pair.chain].root.colliders.iter() {
                    let shape = Shape::world(shape, *globals.get(e).ok()?);
                    let gap = shape.gap(point, hit);
                    stats.min_unavoidable_overlap_mm = stats
                        .min_unavoidable_overlap_mm
                        .max(-1000. * (shape.gap(head.translation(), hit) + length));
                    if !gap.is_finite() {
                        return None;
                    }
                    stats.max_presented_residual_mm =
                        stats.max_presented_residual_mm.max(-1000. * gap);
                }
                if !length.is_finite() {
                    return None;
                }
                stats.max_length_error_mm = stats
                    .max_length_error_mm
                    .max((length - pair.length_m).abs() * 1000.);
            }
        }
        Some(stats)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn rig() -> (App, Entity, [Entity; 4]) {
        let mut app = App::new();
        app.init_resource::<Time>()
            .insert_resource(super::super::Mode::Xpbd);
        super::super::register(&mut app);
        let world = app.world_mut();
        let owner = world
            .spawn((PlayerRig, Initialized, Transform::default()))
            .id();
        let mut parent = owner;
        let joints = std::array::from_fn(|i| {
            let local = Transform::from_xyz(0., [0., 0.4, 0.6, 1.][i], 0.);
            let mut e = world.spawn((ChildOf(parent), local));
            if i != 1 {
                e.insert(SpringJointProps {
                    drag_force: 0.5,
                    gravity_dir: Vec3::X,
                    gravity_power: 30.,
                    ..default()
                });
            }
            parent = e.id();
            parent
        });
        let mut root = SpringRoot::default();
        root.joints.0 = vec![joints[0], joints[2], joints[3]];
        let mut inventory = Inventory::default();
        inventory.chains = 1;
        inventory.joints.push(root.joints.0.clone());
        world.entity_mut(joints[0]).insert(root);
        world.entity_mut(owner).insert(inventory);
        (app, owner, joints)
    }

    fn step(app: &mut App) {
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(Duration::from_secs_f64(1. / 60.));
        app.update();
    }

    #[test]
    fn floor_projection_preserves_feasible_cone_in_integration_and_display() {
        let (app, owner, _) = rig();
        let mut rig = prepare(app.world(), owner).unwrap();
        let pair = rig.nodes.iter_mut().find_map(|n| n.pair.as_mut()).unwrap();
        let chain = &mut rig.chains[0];
        chain.limits = Limits::sample([GlobalTransform::IDENTITY; 3]);
        let head = Vec3::Y * 0.1;
        let rest = (Vec3::X - Vec3::Y).normalize();
        let trial = head + Vec3::new(0.309975, -0.309975, 0.898794).normalize();
        pair.history = Some(History {
            prev: trial,
            tail: trial,
            world: trial,
        });
        let props = SpringJointProps {
            stiffness: 0.,
            gravity_power: 0.,
            ..default()
        };
        let integrated = head
            + pair
                .integrate(chain, head, rest, &props, 0., &mut Stats::default())
                .unwrap();
        let mut displayed = trial;
        assert!(pair.project_display(chain, head, rest, 0., &mut displayed));
        for p in [integrated, displayed] {
            assert!(p.y.abs() < 1e-6);
            assert!((p.distance(head) - 1.).abs() < 1e-6);
            assert!((p - head).angle_between(rest) <= 65_f32.to_radians() + 1e-6);
        }
    }

    #[test]
    fn torso_rooted_ribbon_keeps_authored_rest_inside_chest() {
        let (mut app, owner, [head, skip, middle, _]) = rig();
        let world = app.world_mut();
        let hips = world
            .spawn((ChildOf(owner), Transform::from_xyz(0., 0.9, 0.)))
            .id();
        let chest = world
            .spawn((ChildOf(owner), Transform::from_xyz(0., 1.2, 0.)))
            .id();
        let neck = world
            .spawn((ChildOf(chest), Transform::from_xyz(0., 0.1, 0.)))
            .id();
        world.entity_mut(owner).insert((
            HipsBoneEntity(hips),
            ChestBoneEntity(chest),
            NeckBoneEntity(neck),
        ));
        world.entity_mut(head).insert(ChildOf(chest));
        for e in [skip, middle] {
            world.get_mut::<Transform>(e).unwrap().translation = Vec3::NEG_Y * 0.05;
        }
        step(&mut app);
        let owned = app.world().get::<Owned>(owner).unwrap();
        let chain = &owned.chains[0];
        assert!(chain.limits.is_some() && chain.shapes.is_empty() && chain.presented.is_empty());
        let pair = owned.nodes.iter().find_map(|n| n.pair.as_ref()).unwrap();
        assert_eq!(pair.chest_side, None);
        assert_eq!(
            app.world().get::<Transform>(head).unwrap().rotation,
            Quat::IDENTITY
        );
    }

    #[test]
    fn stylized_chain_damps_to_equilibrium_and_resets_on_teleport() {
        let (mut app, owner, [head, _, _, _]) = rig();
        let world = app.world_mut();
        let hips = world
            .spawn((ChildOf(owner), Transform::from_xyz(0., 0.9, 0.)))
            .id();
        let chest = world
            .spawn((ChildOf(owner), Transform::from_xyz(0., 1.2, 0.)))
            .id();
        world
            .entity_mut(owner)
            .insert((HipsBoneEntity(hips), ChestBoneEntity(chest)));
        let skull = world
            .spawn((ChildOf(owner), Transform::from_xyz(0., 1.5, 0.)))
            .id();
        world.entity_mut(owner).insert(HeadBoneEntity(skull));
        world.entity_mut(head).insert(ChildOf(skull));
        world.get_mut::<Transform>(head).unwrap().translation = Vec3::Z * 0.3;
        *world.get_mut::<SpringJointProps>(head).unwrap() = SpringJointProps {
            stiffness: 1.,
            drag_force: 0.,
            gravity_dir: Vec3::NEG_Z,
            gravity_power: 0.12,
            ..default()
        };
        for _ in 0..360 {
            step(&mut app);
            assert!(!app.world().get::<Owned>(owner).unwrap().stats.invalid);
        }
        let owned = app.world().get::<Owned>(owner).unwrap();
        let pair = owned.nodes.iter().find_map(|n| n.pair.as_ref()).unwrap();
        let h = pair.history.as_ref().unwrap();
        // A 1 m span with unit stiffness settles about 12.7 mm downwind.
        assert!((h.tail.x - 0.0127).abs() < 0.0005, "tail {:?}", h.tail);
        assert!(h.tail.z < 0.3 && h.tail.distance(h.prev) < 1e-4);
        assert_eq!(owned.chains[0].shapes.len(), 1);
        // The live wind replaces the fixed bias: four times the push, four
        // times the deflection.
        let mut wind = EnvironmentWind::default();
        wind.acceleration.x *= 4.;
        app.insert_resource(wind);
        for _ in 0..360 {
            step(&mut app);
            assert!(!app.world().get::<Owned>(owner).unwrap().stats.invalid);
        }
        let owned = app.world().get::<Owned>(owner).unwrap();
        let pair = owned.nodes.iter().find_map(|n| n.pair.as_ref()).unwrap();
        let tail = pair.history.as_ref().unwrap().tail;
        assert!((tail.x - 0.0508).abs() < 0.002, "tail {tail:?}");
        *app.world_mut().get_mut::<GlobalTransform>(owner).unwrap() =
            GlobalTransform::from_xyz(20., 0., 0.);
        step(&mut app);
        let owned = app.world().get::<Owned>(owner).unwrap();
        assert_eq!(owned.stats.reset, Some("teleport"));
        for pair in owned.nodes.iter().filter_map(|n| n.pair.as_ref()) {
            let h = pair.history.as_ref().unwrap();
            assert_eq!(h.tail, h.prev);
            assert!(h.world.x > 19. && h.world.is_finite());
        }
    }

    #[test]
    fn removing_ownership_returns_roots_markers_and_animation_to_stock() {
        let (mut app, owner, joints) = rig();
        let original = app.world().get::<SpringRoot>(joints[0]).unwrap().clone();
        for _ in 0..3 {
            step(&mut app);
        }
        let world = app.world_mut();
        assert_ne!(
            world.get::<Transform>(joints[0]).unwrap().rotation,
            Quat::IDENTITY
        );
        world.entity_mut(owner).remove::<Owned>();
        world.flush();
        assert_eq!(world.get::<SpringRoot>(joints[0]), Some(&original));
        for joint in joints {
            assert!(world.get::<Managed>(joint).is_none());
            assert_eq!(
                world.get::<Transform>(joint).unwrap().rotation,
                Quat::IDENTITY
            );
        }
        step(&mut app);
        assert!(app.world().get::<Owned>(owner).is_none());
    }

    #[test]
    fn reinitialization_revalidates_restored_roots_and_seeds_new_history() {
        use bevy::gltf::{Gltf, gltf};

        let (mut app, owner, joints) = rig();
        app.init_resource::<Assets<Gltf>>();
        step(&mut app);
        step(&mut app);
        let world = app.world_mut();
        assert!(world.get::<SpringRoot>(joints[0]).is_none());
        for (i, joint) in joints.into_iter().enumerate() {
            world.entity_mut(joint).insert(VrmNodeIndex(i));
        }
        let source = gltf::Gltf::from_slice(
            br#"{
            "asset":{"version":"2.0"}, "nodes":[{},{},{},{}],
            "extensions":{"VRMC_springBone":{"specVersion":"1.0",
                "springs":[{"joints":[{"node":0},{"node":2},{"node":3}]}]}}
        }"#,
        )
        .unwrap();
        let handle = world.resource_mut::<Assets<Gltf>>().add(Gltf {
            source: Some(source),
            scenes: default(),
            named_scenes: default(),
            meshes: default(),
            named_meshes: default(),
            materials: default(),
            named_materials: default(),
            nodes: default(),
            named_nodes: default(),
            skins: default(),
            named_skins: default(),
            animations: default(),
            named_animations: default(),
            default_scene: None,
        });
        world
            .entity_mut(owner)
            .insert(VrmHandle(handle))
            .observe(super::super::bind::inspect);
        world.flush();
        world.entity_mut(owner).insert(Initialized);
        world.flush();
        assert!(world.get::<Inventory>(owner).unwrap().valid());
        assert!(world.get::<SpringRoot>(joints[0]).is_some());
        step(&mut app);
        let world = app.world();
        assert_eq!(world.get::<Owned>(owner).unwrap().stats.reset, Some("seed"));
        assert!(world.get::<SpringRoot>(joints[0]).is_none());
        assert!(world.get::<Managed>(joints[0]).is_some());
    }

    #[test]
    fn reinitialization_keeps_a_new_importer_root_on_failed_rebind() {
        let (mut app, owner, joints) = rig();
        app.init_resource::<Assets<bevy::gltf::Gltf>>();
        step(&mut app);
        let world = app.world_mut();
        world.entity_mut(joints[0]).insert(SpringRoot::default());
        world.entity_mut(owner).observe(super::super::bind::inspect);
        world.flush();
        world.entity_mut(owner).insert(Initialized);
        world.flush();
        assert!(!world.get::<Inventory>(owner).unwrap().valid());
        assert!(world.get::<Owned>(owner).is_none());
        assert_eq!(
            world.get::<SpringRoot>(joints[0]),
            Some(&SpringRoot::default())
        );
        assert!(joints.iter().all(|&e| world.get::<Managed>(e).is_none()));
    }

    #[test]
    fn takeover_is_whole_rig_and_excludes_legacy_wind() {
        let (mut app, owner, joints) = rig();
        let mut response = super::super::Response::default();
        response.step(Vec3::X * 3., Vec3::Z);
        app.world_mut().entity_mut(owner).insert(response);
        let resident = app.world_mut().spawn(SpringRoot::default()).id();
        app.add_systems(
            PostUpdate,
            (move |roots: Query<Entity, With<SpringRoot>>,
                   props: Query<&SpringJointProps, With<Managed>>| {
                assert_eq!(roots.single().unwrap(), resident);
                assert_eq!(props.iter().count(), 3);
                for p in &props {
                    assert_eq!(p.gravity_power, 30.);
                }
            })
            .in_set(VrmSystemSets::SpringBone),
        );
        step(&mut app);
        let world = app.world();
        let owned = world.get::<Owned>(owner).unwrap();
        assert_eq!(owned.chains.len(), 1);
        assert_eq!(owned.nodes.iter().filter(|n| n.pair.is_some()).count(), 2);
        assert!(world.get::<Managed>(joints[1]).is_none());
        assert!(!owned.stats.invalid);

        let (mut app, owner, joints) = rig();
        let mut inventory = app.world_mut().get_mut::<Inventory>(owner).unwrap();
        inventory.chains += 1;
        inventory.joints.push(vec![joints[2], joints[3]]);
        step(&mut app);
        assert!(app.world().get::<SpringRoot>(joints[0]).is_some());
        assert!(app.world().get::<Owned>(owner).is_none());
        assert!(app.world().get::<Managed>(joints[0]).is_none());
    }

    #[test]
    fn uniform_scale_uses_skipped_bone_and_only_writes_pair_rotations() {
        let (mut app, owner, [head, skip, middle, tail]) = rig();
        step(&mut app);
        step(&mut app);
        let axis = Vec3::new(0.5, 1., 0.).normalize();
        let end = axis + (Vec3::Y * 2. + Vec3::X * 0.5 - axis).normalize();
        let owned = app.world().get::<Owned>(owner).unwrap();
        let second = owned
            .nodes
            .iter()
            .find(|n| n.entity == middle)
            .unwrap()
            .pair
            .as_ref()
            .unwrap();
        assert!((second.history.as_ref().unwrap().world - end).length() < 1e-5);
        step(&mut app);
        let tf = |e| *app.world().get::<Transform>(e).unwrap();
        assert!((tf(head).rotation * Vec3::Y - axis).length() < 1e-5);
        assert_eq!(tf(skip).rotation, Quat::IDENTITY);
        assert_eq!(tf(tail).rotation, Quat::IDENTITY);
        assert_eq!(tf(middle).translation, Vec3::Y * 0.6);
        let displayed = tf(head) * tf(skip) * tf(middle) * tf(tail);
        assert!((displayed.translation - end).length() < 1e-5);
    }

    #[test]
    fn inherited_stretch_keeps_both_spans_and_restores_the_animated_offsets() {
        let (mut app, owner, [head, skip, middle, tail]) = rig();
        let parent = GlobalTransform::from_scale(Vec3::new(1.1, 1., 0.9));
        *app.world_mut().get_mut::<GlobalTransform>(owner).unwrap() = parent;
        for _ in 0..8 {
            step(&mut app);
            let tf = |e| *app.world().get::<Transform>(e).unwrap();
            let a = parent.mul_transform(tf(head));
            let b = a.mul_transform(tf(skip)).mul_transform(tf(middle));
            let c = b.mul_transform(tf(tail));
            assert!((a.translation().distance(b.translation()) - 1.).abs() < 1e-5);
            assert!((b.translation().distance(c.translation()) - 1.).abs() < 1e-5);
            assert_eq!(tf(skip).translation, Vec3::Y * 0.4);
        }
        let world = app.world_mut();
        assert_ne!(
            world.get::<Transform>(middle).unwrap().translation,
            Vec3::Y * 0.6
        );
        world.entity_mut(owner).remove::<Owned>();
        assert_eq!(
            world.get::<Transform>(middle).unwrap().translation,
            Vec3::Y * 0.6
        );
        assert_eq!(world.get::<Transform>(tail).unwrap().translation, Vec3::Y);
    }

    #[test]
    fn scaled_animated_parent_and_opposite_target_preserve_the_fitted_span() {
        let (mut app, owner, [head, _, _, _]) = rig();
        *app.world_mut().get_mut::<GlobalTransform>(owner).unwrap() =
            GlobalTransform::from_scale(Vec3::splat(2.));
        app.world_mut()
            .get_mut::<SpringJointProps>(head)
            .unwrap()
            .gravity_power = 0.;
        step(&mut app);
        // Rotate the parent 180 degrees. In world space the inertial tail
        // remains above the head while the bind direction now points down.
        let parent = Transform::from_rotation(Quat::from_rotation_z(std::f32::consts::PI))
            .with_scale(Vec3::splat(2.));
        *app.world_mut().get_mut::<GlobalTransform>(owner).unwrap() = parent.into();
        step(&mut app);
        step(&mut app);
        let local = *app.world().get::<Transform>(head).unwrap();
        let tail = (parent * local).transform_point(Vec3::Y);
        assert!((tail - Vec3::Y * 2.).length() < 1e-5);
        assert!(local.rotation.is_normalized());
    }

    #[test]
    fn center_space_preserves_fitted_length_and_authored_drag() {
        let (app, owner, _) = rig();
        let mut rig = prepare(app.world(), owner).unwrap();
        let pair = rig.nodes.iter_mut().find_map(|n| n.pair.as_mut()).unwrap();
        let chain = &mut rig.chains[0];
        chain.space = GlobalTransform::from_translation(Vec3::X * 10.);
        pair.history = Some(History {
            prev: Vec3::Y * 2. - Vec3::X,
            tail: Vec3::Y * 2.,
            world: Vec3::Y * 2.,
        });
        let props = SpringJointProps {
            stiffness: 6.,
            drag_force: 0.75,
            gravity_power: 3.,
            gravity_dir: Vec3::NEG_Z,
            ..default()
        };
        let result = pair
            .integrate(
                chain,
                Vec3::X * 10.,
                Vec3::Y * 2.,
                &props,
                0.,
                &mut Stats::default(),
            )
            .unwrap();
        assert!((result - 2. * Vec3::new(0.25, 2.1, -0.05).normalize()).length() < 1e-5);
    }

    #[test]
    fn competing_sweep_planes_do_not_leave_the_saved_tail_inside_a_sphere() {
        let (app, owner, _) = rig();
        let mut rig = prepare(app.world(), owner).unwrap();
        let pair = rig.nodes.iter_mut().find_map(|n| n.pair.as_mut()).unwrap();
        let chain = &mut rig.chains[0];
        let sphere = |x, radius| {
            Shape::world(
                ColliderShape::Sphere(bevy_vrm1::prelude::Sphere {
                    offset: [x, 0., 0.],
                    radius,
                }),
                GlobalTransform::IDENTITY,
            )
        };
        let fixed = sphere(-0.12, 0.31);
        chain.old_shapes = vec![fixed, sphere(0.21, 0.01)];
        chain.shapes = vec![fixed, sphere(0.16, 0.01)];
        pair.normals = vec![Vec3::ZERO; 2];
        let end = pair
            .integrate(
                chain,
                Vec3::ZERO,
                Vec3::X * 0.2,
                &default(),
                0.,
                &mut Stats::default(),
            )
            .unwrap();
        assert_eq!(pair.history.as_ref().unwrap().world, end);
        assert!((end.length() - 0.2).abs() < 1e-6);
        assert!(chain.shapes.iter().all(|s| s.gap(end, 0.) >= -1e-5));
    }

    #[test]
    fn length_projection_preserves_radial_capsule_sweep() {
        let (app, owner, _) = rig();
        let mut rig = prepare(app.world(), owner).unwrap();
        let pair = rig.nodes.iter_mut().find_map(|n| n.pair.as_mut()).unwrap();
        let chain = &mut rig.chains[0];
        let capsule = |t: f32| {
            let a = Vec3::new(0.24, 0., 0.).lerp(Vec3::new(0.16, 0., 0.), t);
            let b = Vec3::new(0.24, 0.1, 0.).lerp(Vec3::new(0.22, 0.08, 0.), t);
            Shape::world(
                ColliderShape::Capsule(Capsule {
                    offset: a.into(),
                    tail: b.into(),
                    radius: 0.01,
                }),
                GlobalTransform::IDENTITY,
            )
        };
        chain.old_shapes.push(capsule(0.));
        chain.shapes.push(capsule(1.));
        pair.normals.push(Vec3::ZERO);
        let start = 0.2 * Vec3::X;
        assert!(capsule(1.).gap(start, 0.) > 0.);
        assert!(capsule(0.5).gap(start, 0.) < -0.009);
        let mut stats = Stats::default();
        let end = pair
            .integrate(chain, Vec3::ZERO, start, &default(), 0., &mut stats)
            .unwrap();
        assert!(stats.capsule_pushes > 0);
        assert!((end.length() - 0.2).abs() < 1e-6);
        for step in 0..=100 {
            let t = step as f32 / 100.;
            assert!(
                capsule(t).gap(start.lerp(end, t), 0.) >= -1e-6,
                "crossing at {t}"
            );
        }
    }

    #[test]
    fn capsule_pushout_changes_the_tail_while_stock_leaves_it_inside() {
        let (app, owner, _) = rig();
        let mut rig = prepare(app.world(), owner).unwrap();
        let pair = rig.nodes.iter_mut().find_map(|n| n.pair.as_mut()).unwrap();
        let chain = &mut rig.chains[0];
        let collider = ColliderShape::Capsule(Capsule {
            offset: [-0.05, 1., -0.5],
            tail: [-0.05, 1., 0.5],
            radius: 0.2,
        });
        let pose = GlobalTransform::IDENTITY;
        let mut stock = Vec3::Y;
        collider.apply_collision(&mut stock, &pose, Vec3::ZERO, 0., 1.);
        let mut stats = Stats::default();
        let off = pair
            .integrate(chain, Vec3::ZERO, Vec3::Y, &default(), 0., &mut stats)
            .unwrap();
        assert_eq!(off, stock);
        let shape = Shape::world(collider, pose);
        assert!(shape.gap(stock, 0.) < -0.14);
        chain.shapes.push(shape);
        pair.normals.push(Vec3::ZERO);
        let on = pair
            .integrate(chain, Vec3::ZERO, Vec3::Y, &default(), 0., &mut stats)
            .unwrap();
        assert!(on.x > 0.14 && shape.gap(on, 0.) > -1e-5);
        assert!((on.length() - 1.).abs() < 1e-6);
        assert!(stats.capsule_pushes > 0);
    }
}
