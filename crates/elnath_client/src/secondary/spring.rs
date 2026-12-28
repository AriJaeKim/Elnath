//! Whole-instance ownership. Restore the player's animation channels before each clip sample.
use super::{
    bind::Inventory,
    clock::{self, Clock},
    cloth,
    contact::{self, Shape},
    kawaii::{self, Limits},
    threadfit,
};
use crate::{atmosphere::EnvironmentWind, avatar::PlayerRig, online::Snapshot};
use bevy::{
    ecs::{lifecycle::HookContext, world::DeferredWorld},
    prelude::*,
};
use bevy_vrm1::prelude::*;
use std::{cell::Cell, collections::HashMap, f32::consts::PI};

const VRM_STEP_S: f32 = 1. / 60.;
const PASSES: usize = 4;
// Most authored steps one frame takes over after a hitch: four seconds.
const MAX_CATCH_UP: usize = 240;
// A step shorter than this in both senses has reached equilibrium.
const SETTLED_STEP_M: f32 = 5e-7;
const SETTLED_TURN_RAD: f32 = 2e-6;
// Rest spacing that makes one hem chain an outer layer of another on the same
// side of the pelvis, and the extra standoff each outer layer keeps.
const HEM_RANK_GAP_M: f32 = 0.008;
const HEM_LAYER_M: f32 = 0.004;
const HEM_MAX_LAYER: u8 = 2;
/// Joint rotation drift over [`super::SETTLE_S`] small enough for an XPBD chain to sleep.
const XPBD_STILL_TURN_RAD: f32 = 0.0002;
/// Per-step tail travel small enough for an XPBD chain to sleep, in metres.
const XPBD_STILL_STEP_M: f32 = 5e-5;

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
    // Coat, apron and skirt spans against the fitted thigh, pelvis and torso.
    pub hem_pushes: usize,
    // Fixed-step spans with no pose that clears the body inside every limit.
    pub hem_limit_conflicts: usize,
    pub max_hem_residual_mm: f32,
    pub max_presented_hem_residual_mm: f32,
    min_unavoidable_overlap_mm: f32,
    pub max_length_error_mm: f32,
    pub invalid: bool,
}

#[derive(Default)]
struct Scratch {
    anchors: Vec<Transform>,
    source: Vec<Transform>,
    inputs: Vec<Transform>,
    globals: Vec<GlobalTransform>,
    output: Vec<Transform>,
    fractions: Vec<f32>,
}

#[derive(Default)]
struct Sleep {
    source: Vec<Transform>,
    anchors: Vec<Transform>,
    rotations: Vec<Quat>,
    wind: Option<Vec3>,
    open: bool,
    quiet_s: f32,
    asleep: bool,
    far: bool,
    held: bool,
    settled_output: Vec<Settled>,
}

struct Settled {
    rotation: Quat,
    translation: Option<Vec3>,
}

impl Sleep {
    fn wake(&mut self) {
        self.open = false;
        self.quiet_s = 0.;
        self.asleep = false;
        self.held = false;
    }
}

#[derive(Component, Default)]
#[component(on_remove = give_back)]
pub(crate) struct Owned {
    nodes: Vec<Node>,
    chains: Vec<Chain>,
    anchors: Vec<Entity>,
    body: Option<[usize; 3]>,
    legs: Option<Legs>,
    // Solve order: parents first, and inner hem chains before outer ones.
    order: Vec<usize>,
    clock: Clock,
    previous: Vec<Transform>,
    // World acceleration for the stylized limits. None keeps their default.
    wind: Option<Vec3>,
    scratch: Scratch,
    sleep: Sleep,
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

// Thigh and knee node per side, and the inverse rest rotation of the hips.
struct Legs {
    joints: [usize; 4],
    unrest: Quat,
}

// Left and right thigh, pelvis, torso.
type Garment = [Shape; 4];

impl Legs {
    fn garment(
        &self,
        body: [usize; 3],
        global: impl Fn(usize) -> Option<GlobalTransform>,
    ) -> Option<(Garment, Transform)> {
        let mut hips = clock::basis(global(body[1])?)?;
        hips.rotation = (hips.rotation * self.unrest).normalize();
        let [left, left_knee, right, right_knee] = self.joints;
        let thigh = |hip, knee| {
            Some(threadfit::thigh(
                global(hip)?.translation(),
                global(knee)?.translation(),
                hips.scale.y,
            ))
        };
        let limits = Limits::sample([global(body[0])?, global(body[1])?, global(body[2])?])?;
        Some((
            [
                thigh(left, left_knee)?,
                thigh(right, right_knee)?,
                threadfit::pelvis(hips),
                limits.torso,
            ],
            hips,
        ))
    }
}

// A chain that hangs from the trunk past the hip joints. Coats, aprons and
// skirts qualify by pose, never by joint name.
struct Hem {
    // Rest side of the pelvis in the avatar's own axes. Zero on the midline.
    outward: Vec3,
    layer: u8,
    shapes: Garment,
    // World outward and up for the latest sample.
    aim: [Vec3; 2],
    scale: f32,
    // Head and tail nodes of every span this chain lies over, and where the
    // current evaluation already put them.
    covers: Vec<[usize; 2]>,
    under: Vec<[Vec3; 2]>,
}

struct Chain {
    hem: Option<Hem>,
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
    // Garment capsule index and radius at unit hip scale. The authored rest
    // pose is the fitting room: a capsule never grows past the resting span.
    fit: Vec<(usize, f32)>,
    // Clearance over the covered chains at unit hip scale, if the authored
    // rest pose has any.
    cover_m: Option<f32>,
    // Authored sideways lean out of the hem's outward plane, in radians.
    lean: f32,
}

#[derive(Clone, Copy)]
struct History {
    prev: Vec3,
    tail: Vec3,
    world: Vec3,
}

pub(crate) fn register(app: &mut App) {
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
    let legs = match (
        world.get::<LeftUpperLegBoneEntity>(owner),
        world.get::<LeftLowerLegBoneEntity>(owner),
        world.get::<RightUpperLegBoneEntity>(owner),
        world.get::<RightLowerLegBoneEntity>(owner),
    ) {
        (Some(a), Some(b), Some(c), Some(d)) => Some([
            layout.include(world, a.0, owner)?,
            layout.include(world, b.0, owner)?,
            layout.include(world, c.0, owner)?,
            layout.include(world, d.0, owner)?,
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
                fit: vec![],
                cover_m: None,
                lean: 0.,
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
            hem: None,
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
    let legs = body.zip(legs).and_then(|(body, legs)| {
        fit_hems(world, owner, &mut layout.nodes, &mut chains, body, legs)
    });
    let mut rank = vec![0; layout.nodes.len()];
    for (i, node) in layout.nodes.iter().enumerate() {
        let own = node
            .pair
            .as_ref()
            .and_then(|p| chains[p.chain].hem.as_ref())
            .map_or(0, |hem| hem.layer);
        rank[i] = node.parent.map_or(own, |p| own.max(rank[p]));
    }
    let mut order: Vec<_> = (0..rank.len()).collect();
    order.sort_by_key(|&i| rank[i]);
    let node_count = layout.nodes.len();
    let anchor_count = anchors.len();
    let pair_count = layout.nodes.iter().filter(|n| n.pair.is_some()).count();
    Some(Owned {
        order,
        nodes: layout.nodes,
        body,
        legs,
        chains,
        anchors,
        previous: Vec::with_capacity(node_count),
        scratch: Scratch {
            anchors: Vec::with_capacity(anchor_count),
            source: Vec::with_capacity(node_count),
            inputs: Vec::with_capacity(node_count),
            globals: Vec::with_capacity(node_count),
            output: Vec::with_capacity(node_count),
            fractions: Vec::with_capacity(4),
        },
        sleep: Sleep {
            source: Vec::with_capacity(node_count),
            anchors: Vec::with_capacity(anchor_count),
            rotations: Vec::with_capacity(pair_count),
            settled_output: Vec::with_capacity(node_count),
            ..default()
        },
        ..default()
    })
}

// Trunk-mounted, and not carried by a limb or the neck.
fn hangs_from_trunk(world: &World, owner: Entity, nodes: &[Node], joint: usize) -> bool {
    macro_rules! any {
        ($e:ident: $($bone:ty),*) => {
            false $(|| world.get::<$bone>(owner).is_some_and(|b| b.0 == $e))*
        };
    }
    let mut cursor = Some(joint);
    while let Some(i) = cursor {
        let e = nodes[i].entity;
        if any!(
            e: NeckBoneEntity,
            HeadBoneEntity,
            LeftShoulderBoneEntity,
            RightShoulderBoneEntity,
            LeftUpperArmBoneEntity,
            RightUpperArmBoneEntity,
            LeftLowerLegBoneEntity,
            RightLowerLegBoneEntity
        ) {
            return false;
        }
        if any!(e: HipsBoneEntity) {
            return true;
        }
        cursor = nodes[i].parent;
    }
    false
}

// Fit the garment capsules to the authored rest pose in the avatar's own
// axes. Without usable leg bones every chain keeps its authored contacts.
fn fit_hems(
    world: &World,
    owner: Entity,
    nodes: &mut [Node],
    chains: &mut [Chain],
    body: [usize; 3],
    joints: [usize; 4],
) -> Option<Legs> {
    let mut rest = Vec::<GlobalTransform>::with_capacity(nodes.len());
    for node in nodes.iter() {
        rest.push(match node.parent {
            None => GlobalTransform::IDENTITY,
            Some(p) => rest[p].mul_transform(
                world
                    .get::<RestTransform>(node.entity)
                    .map_or(*world.get::<Transform>(node.entity)?, |t| t.0),
            ),
        });
    }
    let mut legs = Legs {
        joints,
        unrest: Quat::IDENTITY,
    };
    legs.unrest = clock::basis(rest[body[1]])?.rotation.inverse();
    let (garment, hips) = legs.garment(body, |i| rest.get(i).copied())?;
    let scale = hips.scale.y;
    let crotch = garment[0].a.y.min(garment[1].a.y);

    // Outward side and radius of every hem chain, from its lowest joint.
    let mut hems: Vec<(usize, Vec3, f32)> = Vec::new();
    for (index, _) in chains.iter().enumerate() {
        let mut spans = nodes
            .iter()
            .enumerate()
            .filter_map(|(i, n)| Some((i, n.pair.as_ref().filter(|p| p.chain == index)?)));
        let Some((head, first)) = spans.next() else {
            continue;
        };
        let tail = |p: &Pair| p.path.last().map(|&i| rest[i].translation());
        let low = spans
            .map(|(_, p)| p)
            .chain([first])
            .filter_map(tail)
            .min_by(|a, b| a.y.total_cmp(&b.y))?;
        if low.y < crotch && hangs_from_trunk(world, owner, nodes, head) {
            let side = (low - hips.translation).with_y(0.);
            let radius = side.length();
            let outward = if radius > 0.02 * scale {
                side / radius
            } else {
                Vec3::ZERO
            };
            hems.push((index, outward, radius));
        }
    }
    hems.sort_by(|a, b| a.2.total_cmp(&b.2).then(a.0.cmp(&b.0)));
    let mut layers = vec![0_u8; hems.len()];
    let mut covers = vec![Vec::new(); hems.len()];
    for i in 0..hems.len() {
        for j in 0..i {
            if hems[i].1.dot(hems[j].1) > 0.985 && hems[i].2 - hems[j].2 > HEM_RANK_GAP_M * scale {
                layers[i] = layers[i].max(layers[j] + 1);
                covers[i].extend(nodes.iter().enumerate().filter_map(|(head, n)| {
                    let pair = n.pair.as_ref().filter(|p| p.chain == hems[j].0)?;
                    Some([head, *pair.path.last()?])
                }));
            }
        }
    }
    for ((&(index, outward, _), layer), covers) in hems.iter().zip(layers).zip(covers) {
        let under: Vec<_> = covers
            .iter()
            .map(|span: &[usize; 2]| span.map(|i| rest[i].translation()))
            .collect();
        chains[index].hem = Some(Hem {
            layer,
            covers,
            under: under.clone(),
            outward,
            shapes: garment,
            aim: [outward, Vec3::Y],
            scale,
        });
        for (i, node) in nodes.iter_mut().enumerate() {
            let entity = node.entity;
            let Some(pair) = node.pair.as_mut().filter(|p| p.chain == index) else {
                continue;
            };
            let head = rest[i].translation();
            let tail = rest[*pair.path.last()?].translation();
            let hit = world.get::<SpringJointProps>(entity)?.hit_radius * contact::scale(rest[i]).0;
            pair.fit = garment
                .iter()
                .enumerate()
                .filter_map(|(k, shape)| {
                    let wanted =
                        shape.radius + f32::from(layer.min(HEM_MAX_LAYER)) * HEM_LAYER_M * scale;
                    let radius = wanted.min(shape.axis_gap(head, tail) - hit - 1e-4 * scale);
                    (radius > 0.02 * scale).then_some((k, radius / scale))
                })
                .collect();
            pair.lean = (tail - head)
                .normalize_or_zero()
                .dot(outward.cross(Vec3::Y).normalize_or_zero())
                .clamp(-1., 1.)
                .asin();
            pair.cover_m = [1., 0.5, 0.25]
                .map(|k| k * HEM_LAYER_M)
                .into_iter()
                .find(|&m| {
                    let gap = m * scale;
                    !contact::cover(&under, head, gap, [outward, Vec3::Y], &mut tail.clone())
                });
        }
    }
    Some(legs)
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

impl Hem {
    fn fit(garment: Garment, scale: f32, fit: &[(usize, f32)]) -> (Garment, usize) {
        let mut shapes = garment;
        for (slot, &(k, radius)) in fit.iter().enumerate() {
            shapes[slot] = Shape {
                radius: radius * scale,
                ..garment[k]
            };
        }
        (shapes, fit.len())
    }

    fn fitted(&self, fit: &[(usize, f32)]) -> (Garment, usize) {
        Self::fit(self.shapes, self.scale, fit)
    }

    fn gap(&self, fit: &[(usize, f32)], head: Vec3, tail: Vec3, hit: f32) -> f32 {
        let (shapes, count) = self.fitted(fit);
        contact::span_gap(&shapes[..count], head, tail, hit)
    }

    fn pose(&mut self, shapes: Garment, hips: Transform) {
        self.shapes = shapes;
        self.scale = hips.scale.y;
        self.aim = [hips.rotation * self.outward, hips.rotation * Vec3::Y];
    }

    fn outward(&self) -> Option<Vec3> {
        (self.outward != Vec3::ZERO).then_some(self.aim[0])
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
    // Swing the span off the fitted garment capsules, and over the chains it
    // covers. Both only ever lift outward first, so the body stays the last
    // word without undoing the order. Returns true if the span moved.
    fn clear_hem(&self, hem: Option<&Hem>, head: Vec3, hit: f32, point: &mut Vec3) -> bool {
        let Some(hem) = hem else {
            return false;
        };
        let (shapes, count) = hem.fitted(&self.fit);
        let shapes = &shapes[..count];
        let mut moved = contact::rein(head, self.lean, hem.aim, point);
        moved |= contact::swing_clear(shapes, head, hit, hem.aim, point);
        for _ in 0..PASSES {
            let covered = self
                .cover_m
                .is_some_and(|m| contact::cover(&hem.under, head, m * hem.scale, hem.aim, point));
            if !covered {
                break;
            }
            moved = true;
            contact::swing_clear(shapes, head, hit, hem.aim, point);
        }
        moved
    }

    // The garment pass can swing a span past its cone, sideways bound or the
    // floor, or leave it in the body. Bring it to the nearest pose that keeps
    // all four. If they conflict, give up the layer order first, then the cone,
    // the floor and the sideways bound. The body never yields. Returns true
    // only if the final pose keeps the cone, floor, sideways bound and body.
    // If the parent buries the head too deep for any pose to clear, keep the
    // shallowest one. The caller reports what is left.
    fn confine(&self, chain: &Chain, head: Vec3, rest: Vec3, hit: f32, point: &mut Vec3) -> bool {
        let (Some(hem), Some(limits)) = (chain.hem.as_ref(), chain.limits) else {
            return true;
        };
        let outward = hem.outward();
        let in_cone = |p| limits.in_cone(head, rest, outward, p);
        let on_floor = |p| limits.above_floor(hit, p);
        let upright = |mut p: Vec3| !contact::rein(head, self.lean, hem.aim, &mut p);
        let (shapes, count) = hem.fitted(&self.fit);
        let shapes = &shapes[..count];
        let gap = |p| contact::span_gap(shapes, head, p, hit);
        if in_cone(*point) && on_floor(*point) && upright(*point) && gap(*point) >= 0. {
            return true;
        }
        let off_body = |p| contact::span_clear(shapes, head, p, hit);
        let clear = |p| off_body(p) && upright(p);
        let ordered = |mut p: Vec3| {
            !self
                .cover_m
                .is_some_and(|m| contact::cover(&hem.under, head, m * hem.scale, hem.aim, &mut p))
        };
        let mut near = *point;
        limits.project(head, rest, hit, self.chest_side, outward, &mut near);
        contact::rein(head, self.lean, hem.aim, &mut near);
        let mut seek = |ok: &dyn Fn(Vec3) -> bool| {
            let sides = (self.lean, contact::HEM_SIDE_RAD);
            let found = contact::nearest_pose(head, sides, hem.aim, ok, &mut near);
            if found {
                *point = near;
            }
            found
        };
        if seek(&|p| on_floor(p) && in_cone(p) && clear(p) && ordered(p))
            || seek(&|p| on_floor(p) && in_cone(p) && clear(p))
        {
            return true;
        }
        if seek(&|p| on_floor(p) && clear(p))
            || seek(&|p| in_cone(p) && clear(p))
            || seek(&clear)
            || gap(*point) >= 0.
        {
            return false;
        }
        // Only a sideways pose is left. Search every direction.
        let shallowest = Cell::new((gap(*point), *point));
        let any = |p| {
            let depth = gap(p);
            if depth > shallowest.get().0 {
                shallowest.set((depth, p));
            }
            off_body(p)
        };
        *point = if contact::nearest_pose(head, (self.lean, PI), hem.aim, any, &mut near) {
            near
        } else {
            shallowest.get().1
        };
        false
    }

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
        let hem = chain.hem.as_ref();
        if let Some(limits) = chain.limits {
            let outward = hem.and_then(Hem::outward);
            limits.project(head, rest, hit, self.chest_side, outward, point);
        }
        let mut changed = chain.limits.is_some();
        for _ in 0..PASSES {
            changed |= Self::settle(&chain.presented, &self.normals, head, rest, hit, point);
            if !self.clear_hem(hem, head, hit, point) {
                break;
            }
            changed = true;
        }
        self.confine(chain, head, rest, hit, point);
        changed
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
        let history = *self.history.get_or_insert(History {
            prev: seed,
            tail: seed,
            world: head + rest,
        });
        let current = chain.space.transform_point(history.tail);
        let prev = chain.space.transform_point(history.prev);
        // Authored drag and gravity are per 60 Hz step. Humanoid rigs add
        // one fixed-step wind acceleration here, independent of packet timing.
        let length_m = rest.length();
        let mut velocity = current - prev;
        let mut drag = props.drag_force;
        let mut push =
            VRM_STEP_S * (direction * props.stiffness + props.gravity_dir * props.gravity_power);
        if let Some(limits) = chain.limits {
            (velocity, drag) = limits.inertia(velocity, drag, length_m);
            push += limits.breeze(VRM_STEP_S);
        }
        let trial = current - head + velocity * (1. - drag.clamp(0., 1.)) + push;
        if !trial.is_finite() {
            return None;
        }
        let mut next = head + kawaii::unit(trial).unwrap_or(direction) * length_m;
        let hem = chain.hem.as_ref();
        let outward = hem.and_then(Hem::outward);
        for _ in 0..PASSES {
            let mut changed = false;
            if let Some(limits) = chain.limits {
                limits.project(head, rest, hit, self.chest_side, outward, &mut next);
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
            if self.clear_hem(hem, head, hit, &mut next) {
                changed = true;
                stats.hem_pushes += 1;
            }
            if !changed {
                break;
            }
        }
        contact::resolve_overlap(&chain.shapes, head, rest, hit, &mut next);
        if chain.shapes.iter().any(|s| s.gap(next, hit) < -1e-5) {
            Self::settle(&chain.shapes, &self.normals, head, rest, hit, &mut next);
        }
        // The body is the last word. Authored residuals are reported below.
        self.clear_hem(hem, head, hit, &mut next);
        if !self.confine(chain, head, rest, hit, &mut next) {
            stats.hem_limit_conflicts += 1;
        }
        if let Some(hem) = hem {
            stats.max_hem_residual_mm = stats
                .max_hem_residual_mm
                .max(-1000. * hem.gap(&self.fit, head, next, hit));
        }
        for shape in &chain.shapes {
            stats.max_residual_mm = stats.max_residual_mm.max(-1000. * shape.gap(next, hit));
        }
        let tail = inverse.transform_point3(next);
        if !tail.is_finite() {
            return None;
        }
        // Both ends of the stored step have met every constraint.
        self.history = Some(History {
            prev: history.tail,
            tail,
            world: next,
        });
        Some(next - head)
    }
}

type Bones<'w, 's> = Query<
    'w,
    's,
    (
        &'static mut Transform,
        &'static GlobalTransform,
        Option<Ref<'static, SpringJointProps>>,
    ),
>;

fn transforms_still(from: &[Transform], to: &[Transform]) -> bool {
    if from.len() != to.len() {
        return false;
    }
    let turn = cloth::STILL_TURN_RAD * cloth::STILL_TURN_RAD / 8.;
    from.iter().zip(to).all(|(a, b)| {
        let shift = cloth::STILL_SHIFT_M * b.scale.y.abs().max(0.01);
        a.translation.distance_squared(b.translation) <= shift * shift
            && 1. - a.rotation.dot(b.rotation).abs() <= turn
            && (a.scale - b.scale).abs().max_element() <= 1e-4
    })
}

fn wind_still(from: Option<Vec3>, to: Option<Vec3>) -> bool {
    match (from, to) {
        (None, None) => true,
        (Some(a), Some(b)) => {
            a.distance_squared(b) <= cloth::STILL_WIND_MPS2 * cloth::STILL_WIND_MPS2
        }
        _ => false,
    }
}

fn solve(
    time: Res<Time>,
    snapshot: Option<Res<Snapshot>>,
    wind: Option<Res<EnvironmentWind>>,
    captures: super::Captures,
    eyes: super::Eyes,
    mut rigs: Query<(Entity, &mut Owned), With<Initialized>>,
    mut bones: Bones,
) {
    let capturing = captures.running();
    let dt_s = time.delta_secs();
    let now = time.elapsed_secs_f64();
    let packet = snapshot.as_ref().map(|s| s.tick);
    for (owner, mut rig) in &mut rigs {
        rig.stats = default();
        rig.wind = wind.as_ref().map(|w| w.acceleration);
        let distance_m = (!capturing)
            .then(|| {
                let at = bones.get(owner).ok()?.1;
                eyes.iter()
                    .filter(|(camera, _)| camera.is_active)
                    .map(|(_, eye)| eye.translation().distance(at.translation()))
                    .min_by(f32::total_cmp)
            })
            .flatten();
        if rig
            .frame(now, dt_s, packet, distance_m, capturing, &mut bones)
            .is_none()
        {
            rig.stats.invalid = true;
            rig.clock = default();
            rig.sleep.wake();
            rig.sleep.far = false;
        }
    }
}

impl Owned {
    #[cfg(test)]
    pub(super) fn is_asleep(&self) -> bool {
        self.sleep.asleep
    }

    #[cfg(test)]
    pub(super) fn is_far(&self) -> bool {
        self.sleep.far
    }

    #[cfg(test)]
    pub(super) fn is_held(&self) -> bool {
        self.sleep.held
    }

    pub fn matches(&self, inventory: &Inventory) -> bool {
        self.chains.len() == inventory.chains
            && self
                .chains
                .iter()
                .zip(&inventory.joints)
                .all(|(chain, joints)| chain.root.joints.0 == *joints)
    }

    fn frame(
        &mut self,
        now: f64,
        dt_s: f32,
        packet: Option<u64>,
        distance_m: Option<f32>,
        capturing: bool,
        bones: &mut Bones,
    ) -> Option<()> {
        if capturing {
            self.sleep.wake();
        }
        let far = !capturing && cloth::holds(self.sleep.far, distance_m);
        if far != self.sleep.far {
            self.sleep.far = far;
            self.sleep.wake();
            if !far {
                self.clock = default();
                for node in &mut self.nodes {
                    if let Some(pair) = &mut node.pair {
                        pair.reset();
                    }
                }
                for chain in &mut self.chains {
                    chain.shapes.clear();
                }
            }
        }
        if far {
            self.stats.anchors = self.clock.anchors.len();
            if !self.sleep.held {
                self.sleep.held = true;
                let ease = if dt_s > 0. {
                    1. - (-dt_s / super::HOLD_EASE_S).exp()
                } else {
                    0.
                };
                for node in &mut self.nodes {
                    let Some(pair) = &mut node.pair else {
                        continue;
                    };
                    if kawaii::turned(pair.current, Quat::IDENTITY) > super::HELD_RAD {
                        pair.current = pair.current.slerp(Quat::IDENTITY, ease).normalize();
                        self.sleep.held = false;
                    } else {
                        pair.current = Quat::IDENTITY;
                    }
                    pair.previous = pair.current;
                    let mut bone = bones.get_mut(node.entity).ok()?.0;
                    let target = (pair.current * pair.bind).normalize();
                    if bone.rotation != target {
                        pair.saved = Some(bone.rotation);
                        bone.rotation = target;
                    }
                }
            } else {
                for node in &mut self.nodes {
                    let Some(pair) = &mut node.pair else {
                        continue;
                    };
                    let needs_bind = bones.get(node.entity).ok()?.0.rotation != pair.bind;
                    if needs_bind {
                        let mut bone = bones.get_mut(node.entity).ok()?.0;
                        pair.saved = Some(bone.rotation);
                        bone.rotation = pair.bind;
                    }
                }
            }
            return Some(());
        }

        self.scratch.anchors.clear();
        for &e in &self.anchors {
            let (_, global, _) = bones.get(e).ok()?;
            self.scratch.anchors.push(clock::basis(*global)?);
        }
        let mut edited = false;
        self.scratch.source.clear();
        for node in &self.nodes {
            let (local, global, props) = bones.get(node.entity).ok()?;
            if !clock::valid(local) {
                return None;
            }
            if node.pair.is_some() && props.as_ref().is_some_and(|p| p.is_changed()) {
                edited = true;
            }
            let mut pose = if node.parent.is_none() {
                clock::basis(*global)?
            } else {
                *local
            };
            if let Some(pair) = &node.pair {
                pose.rotation = pair.bind;
            }
            self.scratch.source.push(pose);
        }

        let discontinue = self.clock.would_discontinue(now, packet);
        if !capturing
            && self.sleep.asleep
            && !edited
            && !discontinue
            && transforms_still(&self.sleep.anchors, &self.scratch.anchors)
            && transforms_still(&self.sleep.source, &self.scratch.source)
            && wind_still(self.sleep.wind, self.wind)
            && self.sleep.settled_output.len() == self.nodes.len()
        {
            self.clock.hold_at(now, packet);
            self.stats.anchors = self.clock.anchors.len();
            for (node, local) in self.nodes.iter_mut().zip(&self.sleep.settled_output) {
                if let Some(translation) = local.translation {
                    let mut bone = bones.get_mut(node.entity).ok()?.0;
                    node.saved_translation = Some(bone.translation);
                    bone.translation = translation;
                }
                if let Some(pair) = &mut node.pair {
                    let mut bone = bones.get_mut(node.entity).ok()?.0;
                    pair.saved = Some(bone.rotation);
                    bone.rotation = local.rotation;
                }
            }
            return Some(());
        }

        let elapsed_s = self.clock.elapsed_s(now);
        let dropped_s = self.clock.dropped_s(now);
        let batch = self.clock.advance_into(
            now,
            packet,
            &self.scratch.anchors,
            &mut self.scratch.fractions,
            |_| {},
        )?;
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
        self.stats.spring_steps = 0;
        self.stats.reset = batch.reset;
        if batch.reset.is_some() {
            for node in &mut self.nodes {
                if let Some(pair) = &mut node.pair {
                    pair.reset();
                }
            }
            for chain in &mut self.chains {
                chain.shapes.clear();
            }
            self.evaluate_source(bones, None, true)?;
        } else {
            let owed = self.clock.repay(dropped_s);
            self.catch_up(owed, elapsed_s, bones)?;
        }
        self.evaluate_source(bones, Some(self.clock.display()), false)?;
        // Commit only after every pair has a finite result.
        for ((node, local), input) in self
            .nodes
            .iter_mut()
            .zip(&self.scratch.output)
            .zip(&self.scratch.source)
        {
            if node.parent.is_some() && local.translation != input.translation {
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
        self.previous.clear();
        self.previous.extend_from_slice(&self.scratch.source);

        if capturing || batch.reset.is_some() || edited || dt_s <= 0. {
            self.sleep.wake();
        } else {
            let pairs_calm = self.nodes.iter().filter_map(|n| n.pair.as_ref()).all(|p| {
                p.history
                    .is_some_and(|h| h.tail.distance(h.prev) < XPBD_STILL_STEP_M)
                    && kawaii::turned(p.previous, p.current) <= XPBD_STILL_TURN_RAD
            });
            let still = self.sleep.open
                && pairs_calm
                && transforms_still(&self.sleep.anchors, &self.scratch.anchors)
                && transforms_still(&self.sleep.source, &self.scratch.source)
                && wind_still(self.sleep.wind, self.wind)
                && self
                    .sleep
                    .rotations
                    .iter()
                    .zip(self.nodes.iter().filter_map(|n| n.pair.as_ref()))
                    .all(|(&from, p)| kawaii::turned(from, p.current) <= XPBD_STILL_TURN_RAD);
            if still {
                self.sleep.quiet_s += dt_s;
                if self.sleep.quiet_s >= super::SETTLE_S {
                    self.sleep.asleep = true;
                    self.sleep.settled_output.clear();
                    for (node, output) in self.nodes.iter_mut().zip(&self.scratch.output) {
                        // Only replay channels written above. The owner is in world
                        // space and animation can drift within the quiet window.
                        self.sleep.settled_output.push(Settled {
                            rotation: output.rotation,
                            translation: node.saved_translation.map(|_| output.translation),
                        });
                        if let Some(pair) = &mut node.pair {
                            pair.previous = pair.current;
                            if let Some(h) = &mut pair.history {
                                h.prev = h.tail;
                            }
                        }
                    }
                }
            } else {
                self.sleep.wake();
                if pairs_calm {
                    self.sleep.anchors.clear();
                    self.sleep.anchors.extend_from_slice(&self.scratch.anchors);
                    self.sleep.source.clear();
                    self.sleep.source.extend_from_slice(&self.scratch.source);
                    self.sleep.rotations.clear();
                    self.sleep.rotations.extend(
                        self.nodes
                            .iter()
                            .filter_map(|n| n.pair.as_ref().map(|p| p.current)),
                    );
                    self.sleep.wind = self.wind;
                    self.sleep.open = true;
                }
            }
        }
        Some(())
    }

    fn evaluate_source(&mut self, bones: &Bones, display: Option<f32>, seed: bool) -> Option<()> {
        let Self {
            nodes,
            chains,
            order,
            body,
            legs,
            wind,
            stats,
            scratch,
            ..
        } = self;
        evaluate_into(
            nodes,
            chains,
            order,
            *body,
            legs.as_ref(),
            *wind,
            stats,
            bones,
            &scratch.source,
            &mut scratch.globals,
            &mut scratch.output,
            display,
            seed,
        )
    }

    /// Take the authored steps of this frame one at a time: the `owed` ones a hitch
    /// dropped, then the clock's own. Each reads the inputs of its own moment.
    /// The span, cone and collider limits are not linear, so only whole constrained
    /// steps land where an uninterrupted run would.
    fn catch_up(&mut self, owed: usize, elapsed_s: f64, bones: &Bones) -> Option<()> {
        let own = self.scratch.fractions.len();
        let steps = owed.min(MAX_CATCH_UP) + own;
        // Past the cap, fewer steps spread over the same motion.
        let stride = (owed + own) as f64 / steps.max(1) as f64;
        // Springs at rest stay there only while nothing moves them.
        let parked = self.previous == self.scratch.source;
        // One still step may be the top of a swing. Two in a row are the end of it.
        let mut still = 0;
        let mut left = steps;
        while left > 0 {
            left -= 1;
            let t = self.clock.fraction(left as f64 * stride, elapsed_s);
            self.scratch.inputs.clear();
            self.scratch.inputs.extend(
                self.previous
                    .iter()
                    .zip(&self.scratch.source)
                    .map(|(&a, &b)| clock::interpolate(a, b, t)),
            );
            self.evaluate_inputs(bones)?;
            self.stats.spring_steps += 1;
            if !parked || left <= own {
                continue;
            }
            let settled = self.nodes.iter().filter_map(|n| n.pair.as_ref()).all(|p| {
                p.history
                    .is_some_and(|h| h.tail.distance(h.prev) <= SETTLED_STEP_M)
                    && kawaii::turned(p.previous, p.current) <= SETTLED_TURN_RAD
            });
            still = if settled { still + 1 } else { 0 };
            if still == 2 {
                left = own;
            }
        }
        Some(())
    }

    fn evaluate_inputs(&mut self, bones: &Bones) -> Option<()> {
        let Self {
            nodes,
            chains,
            order,
            body,
            legs,
            wind,
            stats,
            scratch,
            ..
        } = self;
        evaluate_into(
            nodes,
            chains,
            order,
            *body,
            legs.as_ref(),
            *wind,
            stats,
            bones,
            &scratch.inputs,
            &mut scratch.globals,
            &mut scratch.output,
            None,
            false,
        )
    }

    // Independent measurement from the plugin's final propagation, not the
    // projected point. Skipped nodes belong to the head-to-tail span.
    pub fn measure(
        &self,
        globals: &Query<&GlobalTransform>,
        props: &Query<&SpringJointProps>,
    ) -> Option<Stats> {
        let mut stats = self.stats.clone();
        let garment = match (self.body, &self.legs) {
            (Some(body), Some(legs)) => Some(legs.garment(body, |i| {
                globals.get(self.nodes.get(i)?.entity).ok().copied()
            })?),
            _ => None,
        };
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
                if let Some((shapes, hips)) = garment {
                    let (shapes, count) = Hem::fit(shapes, hips.scale.y, &pair.fit);
                    let gap = contact::span_gap(&shapes[..count], head.translation(), point, hit);
                    stats.max_presented_hem_residual_mm =
                        stats.max_presented_hem_residual_mm.max(-1000. * gap);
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

#[expect(
    clippy::too_many_arguments,
    reason = "borrows disjoint Owned fields to reuse scratch buffers with zero allocations"
)]
fn evaluate_into(
    nodes: &mut [Node],
    chains: &mut [Chain],
    order: &[usize],
    body: Option<[usize; 3]>,
    legs: Option<&Legs>,
    wind: Option<Vec3>,
    stats: &mut Stats,
    bones: &Bones,
    source: &[Transform],
    globals: &mut Vec<GlobalTransform>,
    output: &mut Vec<Transform>,
    display: Option<f32>,
    seed: bool,
) -> Option<()> {
    globals.clear();
    for (node, &local) in nodes.iter().zip(source) {
        let parent = node.parent.map(|p| globals[p]).unwrap_or_default();
        globals.push(parent.mul_transform(local));
    }
    let limits = match body {
        Some(ids) => {
            let mut limits = Limits::sample(ids.map(|i| globals[i]))?;
            limits.wind = wind.unwrap_or(limits.wind);
            Some(limits)
        }
        None => None,
    };
    let garment = match (body, legs) {
        (Some(body), Some(legs)) => Some(legs.garment(body, |i| globals.get(i).copied())?),
        _ => None,
    };
    for chain in chains.iter_mut() {
        chain.limits = limits;
        if let (Some(hem), Some((shapes, hips))) = (&mut chain.hem, garment) {
            hem.pose(shapes, hips);
        }
        chain.sample(globals, stats, display.is_some());
    }
    // Measure the fitted spans before rotating any ancestor. Under
    // nonuniform scale a solved parent can stretch the next rest vector.
    for (i, node) in nodes.iter_mut().enumerate() {
        if let Some(pair) = &mut node.pair {
            let end = globals[*pair.path.last()?].translation();
            pair.length_m = end.distance(globals[i].translation());
            if !pair.length_m.is_finite() || pair.length_m < 1e-7 {
                return None;
            }
        }
    }
    output.clear();
    output.extend_from_slice(source);
    for &i in order {
        let node = &mut nodes[i];
        let parent = node.parent.map(|p| globals[p]).unwrap_or_default();
        let base = parent.mul_transform(output[i]);
        if let Some(pair) = &mut node.pair {
            let end = pair
                .path
                .iter()
                .fold(base, |t, &j| t.mul_transform(source[j]));
            let head = base.translation();
            let rest = (end.translation() - head).try_normalize()? * pair.length_m;
            let chain = &mut chains[pair.chain];
            if let Some(hem) = &mut chain.hem {
                hem.under.clear();
                let at = |i: usize| globals[i].translation();
                hem.under.extend(hem.covers.iter().map(|s| s.map(at)));
            }
            let chain = &*chain;
            let props = bones.get(node.entity).ok()?.2?;
            let (scale, approx) = contact::scale(base);
            stats.nonuniform_scale |= approx;
            let hit = props.hit_radius * scale;
            let inverse = parent.affine().inverse();
            let aim = |last: Quat, target: Vec3| -> Option<Quat> {
                let from = inverse.transform_vector3(rest).try_normalize()?;
                let to = inverse.transform_vector3(target).try_normalize()?;
                Some(kawaii::frame(last, from, to))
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
                    aim(rotation, point - head)?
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
                let next = pair.integrate(chain, head, rest, &props, hit, stats)?;
                pair.previous = pair.current;
                pair.current = aim(pair.current, next)?;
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
    Some(())
}

// Hips, chest, thigh and shin joints, then the front apron, front coat and
// back coat chains. Joint names never matter, only where the chains hang.
#[cfg(test)]
pub(crate) struct TestHem {
    pub hips: Entity,
    pub chest: Entity,
    pub thighs: [Entity; 2],
    pub shins: [Entity; 2],
    // (side, layer, joints)
    pub chains: Vec<(f32, u8, Vec<Entity>)>,
}

#[cfg(test)]
pub(crate) fn test_hem(world: &mut World, owner: Entity) -> TestHem {
    let mut bone = |parent, x, y, z| {
        world
            .spawn((ChildOf(parent), Transform::from_xyz(x, y, z)))
            .id()
    };
    let hips = bone(owner, 0., 0.85, 0.);
    let chest = bone(hips, 0., 0.32, 0.);
    let head = bone(chest, 0., 0.2, 0.);
    let thighs = [0.083, -0.083].map(|x| bone(hips, x, -0.024, 0.));
    let shins = thighs.map(|e| bone(e, 0., -0.356, 0.));
    let mut chains = Vec::new();
    for (side, layer, z) in [(1., 0, 0.145), (1., 1, 0.17), (-1., 1, -0.17)] {
        for x in [-0.083, 0., 0.083] {
            let mut joints = vec![bone(hips, x, 0.1, z)];
            for _ in 0..5 {
                joints.push(bone(*joints.last().unwrap(), 0., -0.1, 0.004 * side));
            }
            chains.push((side, layer, joints));
        }
    }
    let mut inventory = Inventory::default();
    for (_, _, joints) in &chains {
        for &e in joints {
            world.entity_mut(e).insert(SpringJointProps {
                stiffness: 0.6,
                drag_force: 0.4,
                gravity_dir: Vec3::NEG_Y,
                gravity_power: 0.3,
                hit_radius: 0.008,
            });
        }
        let mut root = SpringRoot::default();
        root.joints.0 = joints.clone();
        world.entity_mut(joints[0]).insert(root);
        inventory.chains += 1;
        inventory.joints.push(joints.clone());
    }
    world.entity_mut(owner).insert((
        HipsBoneEntity(hips),
        ChestBoneEntity(chest),
        HeadBoneEntity(head),
        LeftUpperLegBoneEntity(thighs[0]),
        RightUpperLegBoneEntity(thighs[1]),
        LeftLowerLegBoneEntity(shins[0]),
        RightLowerLegBoneEntity(shins[1]),
        inventory,
    ));
    TestHem {
        hips,
        chest,
        thighs,
        shins,
        chains,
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
    fn sleeping_under_a_moving_parent_preserves_local_animation() {
        let (mut app, owner, [_, skip, _, _]) = rig();
        app.add_plugins(TransformPlugin).configure_sets(
            PostUpdate,
            TransformSystems::Propagate.before(VrmSystemSets::PropagateAfterExpressions),
        );
        let parent = app
            .world_mut()
            .spawn(Transform::from_xyz(5., 0., 0.).with_rotation(Quat::from_rotation_y(0.7)))
            .id();
        let local = Vec3::new(0.12, 0.3, -0.4);
        app.world_mut()
            .entity_mut(owner)
            .insert((ChildOf(parent), Transform::from_translation(local)));
        let asleep = |app: &App| app.world().get::<Owned>(owner).unwrap().is_asleep();
        for _ in 0..360 {
            step(&mut app);
            if asleep(&app) {
                break;
            }
        }
        assert!(asleep(&app));
        let global = |app: &App| {
            app.world()
                .get::<GlobalTransform>(owner)
                .unwrap()
                .translation()
        };
        let start = global(&app);
        for (shift, sleeping) in [(0.0001, true), (-0.0001, true), (0.002, false)] {
            app.world_mut()
                .get_mut::<Transform>(parent)
                .unwrap()
                .translation
                .x = 5. + shift;
            app.world_mut()
                .get_mut::<Transform>(skip)
                .unwrap()
                .translation
                .x = shift;
            step(&mut app);
            assert_eq!(asleep(&app), sleeping);
            assert_eq!(
                app.world().get::<Transform>(owner).unwrap().translation,
                local
            );
            assert_eq!(
                app.world().get::<Transform>(skip).unwrap().translation.x,
                shift
            );
            assert!((global(&app) - start).abs_diff_eq(Vec3::X * shift, 1e-6));
        }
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
    fn a_500_ms_hitch_lands_on_the_settled_pose_without_a_kick() {
        let (mut app, _, joints) = rig();
        let pose = |app: &App| joints.map(|e| app.world().get::<Transform>(e).unwrap().rotation);
        let hitch = |app: &mut App, seconds: f64| {
            app.world_mut()
                .resource_mut::<Time>()
                .advance_by(Duration::from_secs_f64(seconds));
            app.update();
            let now = pose(app);
            assert!(now.iter().all(|q| q.is_finite() && q.is_normalized()));
            now
        };
        // The chain has barely begun to fall toward its sideways gravity.
        for _ in 0..3 {
            step(&mut app);
        }
        for seconds in [0.5, 0.5, 2., 0.07, 30.] {
            hitch(&mut app, seconds);
        }
        let landed = hitch(&mut app, 0.5);
        for _ in 0..600 {
            step(&mut app);
        }
        for (a, b) in landed.into_iter().zip(pose(&app)) {
            assert!(a.angle_between(b) < 0.02, "{a} {b}");
        }
    }

    fn wait(app: &mut App, seconds: f64) {
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(Duration::from_secs_f64(seconds));
        app.update();
    }

    fn tails(app: &App, owner: Entity) -> Vec<[Vec3; 2]> {
        let owned = app.world().get::<Owned>(owner).unwrap();
        assert!(!owned.stats.invalid && owned.stats.reset.is_none());
        let pairs = owned.nodes.iter().filter_map(|n| n.pair.as_ref());
        pairs
            .map(|p| p.history.map(|h| [h.prev, h.tail]).unwrap())
            .collect()
    }

    #[test]
    fn a_hitch_equals_the_same_time_in_single_steps() {
        // Spans of 0.2 m pushed 10 mm per step: straight back along the bind
        // direction, a degree off it, and across it.
        for (pull, moves) in [
            (Vec3::NEG_Y, false),
            (Vec3::new(0.0175, -1., 0.), true),
            (Vec3::X, true),
        ] {
            let run = |hitch: bool| {
                let (mut app, owner, [head, _, middle, tail]) = rig();
                let world = app.world_mut();
                for (e, y) in [(middle, 0.1), (tail, 0.2)] {
                    world.get_mut::<Transform>(e).unwrap().translation.y = y;
                }
                let skipped = world.get::<ChildOf>(middle).unwrap().parent();
                world.get_mut::<Transform>(skipped).unwrap().translation.y = 0.1;
                for e in [head, middle, tail] {
                    *world.get_mut::<SpringJointProps>(e).unwrap() = SpringJointProps {
                        stiffness: 0.,
                        drag_force: 0.4,
                        gravity_dir: pull.normalize(),
                        gravity_power: 0.6,
                        ..default()
                    };
                }
                for _ in 0..3 {
                    step(&mut app);
                }
                let start = tails(&app, owner);
                if hitch {
                    wait(&mut app, 0.5);
                } else {
                    for _ in 0..30 {
                        step(&mut app);
                    }
                }
                (start, tails(&app, owner))
            };
            let ((start, hitched), (_, walked)) = (run(true), run(false));
            for ((from, a), b) in start.iter().zip(&hitched).zip(&walked) {
                for (a, b) in a.iter().zip(b) {
                    assert!((*a - *b).length() < 1e-4, "{pull}: {a} {b}");
                }
                if !moves {
                    assert!((a[1] - from[1]).length() < 1e-5, "{from:?} {a:?}");
                }
            }
        }
    }

    #[test]
    fn a_hitch_of_part_steps_shows_the_pose_of_steady_frames() {
        const HALF_S: f64 = 1. / 120.;
        let run = |halves: u32, hitch: bool| {
            let (mut app, owner, [head, _, middle, _]) = rig();
            for e in [head, middle] {
                let mut props = app.world_mut().get_mut::<SpringJointProps>(e).unwrap();
                props.gravity_dir = Vec3::X;
                props.gravity_power = 0.6;
            }
            for _ in 0..3 {
                step(&mut app);
            }
            let seen = |app: &App| {
                let owned = app.world().get::<Owned>(owner).unwrap();
                let shown = app.world().get::<Transform>(head).unwrap().rotation;
                (tails(app, owner), shown, owned.clock.display())
            };
            let before = seen(&app).1;
            if hitch {
                wait(&mut app, f64::from(halves) * HALF_S);
            } else {
                for _ in 0..halves {
                    wait(&mut app, HALF_S);
                }
            }
            let after = seen(&app);
            // The phase holds, so the frames after the hitch agree as well.
            let later = [(); 3].map(|_| {
                wait(&mut app, HALF_S);
                seen(&app)
            });
            (before, after, later)
        };
        // 41.667 ms is five halves: two steps, and half of the next on show.
        for halves in [5, 6, 7, 9, 13] {
            let ((before, a, later_a), (_, b, later_b)) = (run(halves, true), run(halves, false));
            assert!(before.angle_between(a.1) > 1e-3);
            assert!((a.2 - f32::from(halves % 2 == 1) * 0.5).abs() < 1e-4);
            for (a, b) in [(a, b)].into_iter().chain(later_a.into_iter().zip(later_b)) {
                for (a, b) in a.0.iter().flatten().zip(b.0.iter().flatten()) {
                    assert!(a.distance(*b) < 1e-4, "{halves}: {a} {b}");
                }
                assert!(a.1.angle_between(b.1) < 1e-3, "{halves}");
                assert!((a.2 - b.2).abs() < 1e-4, "{halves}: {} {}", a.2, b.2);
            }
        }
    }

    #[test]
    fn a_hitch_with_a_moving_anchor_matches_steady_frames() {
        const HALF_S: f64 = 1. / 120.;
        let run = |lead: u32, halves: u32, hitch: bool| {
            let (mut app, owner, [head, _, middle, _]) = rig();
            app.add_plugins(TransformPlugin).configure_sets(
                PostUpdate,
                TransformSystems::Propagate.before(VrmSystemSets::PropagateAfterExpressions),
            );
            for e in [head, middle] {
                app.world_mut()
                    .get_mut::<SpringJointProps>(e)
                    .unwrap()
                    .gravity_power = 0.6;
            }
            for _ in 0..3 {
                step(&mut app);
            }
            // The owner walks and turns at a constant rate from here on.
            let mut at = 0;
            let mut walk = |app: &mut App, halves: u32| {
                at += halves;
                let pose = Transform::from_xyz(0.02 * at as f32, 0., 0.01 * at as f32)
                    .with_rotation(Quat::from_rotation_z(0.03 * at as f32));
                *app.world_mut().get_mut::<Transform>(owner).unwrap() = pose;
                wait(app, f64::from(halves) * HALF_S);
            };
            for _ in 0..lead {
                walk(&mut app, 1);
            }
            let mut steps = 0;
            let frames = if hitch { 1 } else { halves };
            for _ in 0..frames {
                walk(&mut app, halves / frames);
                steps += app.world().get::<Owned>(owner).unwrap().stats.spring_steps;
            }
            let shown = app.world().get::<Transform>(head).unwrap().rotation;
            (steps, tails(&app, owner), shown)
        };
        // 50 ms is six halves. An odd lead puts the steps between the frames.
        for lead in [0, 1] {
            for halves in [5, 6, 7, 9, 13] {
                let (a, b) = (run(lead, halves, true), run(lead, halves, false));
                assert_eq!(a.0, ((lead + halves) / 2) as usize, "{lead} {halves}");
                assert_eq!(a.0, b.0, "{lead} {halves}");
                for (a, b) in a.1.iter().flatten().zip(b.1.iter().flatten()) {
                    assert!(a.distance(*b) < 1e-5, "{lead} {halves}: {a} {b}");
                }
                assert!(a.2.angle_between(b.2) < 1e-3, "{lead} {halves}");
            }
        }
    }

    #[test]
    fn a_cone_limited_span_does_not_recoil_after_a_hitch() {
        let (mut app, owner, [head, ..]) = rig();
        let world = app.world_mut();
        let [hips, chest, skull] = [0.9, 1.2, 1.5].map(|y| {
            world
                .spawn((ChildOf(owner), Transform::from_xyz(0., y, 0.)))
                .id()
        });
        world.entity_mut(owner).insert((
            HipsBoneEntity(hips),
            ChestBoneEntity(chest),
            HeadBoneEntity(skull),
        ));
        world.entity_mut(head).insert(ChildOf(skull));
        world.get_mut::<Transform>(head).unwrap().translation = Vec3::Z * 0.3;
        for _ in 0..240 {
            step(&mut app);
        }
        let lean = |app: &App| {
            let owned = app.world().get::<Owned>(owner).unwrap();
            assert!(owned.chains[0].limits.is_some());
            let pair = owned.nodes.iter().find_map(|n| n.pair.as_ref()).unwrap();
            (pair.current * Vec3::Y).angle_between(Vec3::Y).to_degrees()
        };
        assert!((lean(&app) - 65.).abs() < 0.1, "{}", lean(&app));
        wait(&mut app, 0.5);
        assert!((lean(&app) - 65.).abs() < 0.1, "{}", lean(&app));
        for [prev, tail] in tails(&app, owner) {
            assert!(prev.distance(tail) < 1e-4, "{prev} {tail}");
        }
        for _ in 0..5 {
            step(&mut app);
            assert!((lean(&app) - 65.).abs() < 0.1, "{}", lean(&app));
        }
    }

    #[test]
    fn a_huge_finite_pull_points_the_span_without_nan() {
        let (app, owner, _) = rig();
        let mut rig = prepare(app.world(), owner).unwrap();
        let pair = rig.nodes.iter_mut().find_map(|n| n.pair.as_mut()).unwrap();
        let props = SpringJointProps {
            gravity_dir: Vec3::X,
            gravity_power: 2e19 / VRM_STEP_S,
            ..default()
        };
        for _ in 0..3 {
            let end = pair
                .integrate(
                    &rig.chains[0],
                    Vec3::ZERO,
                    Vec3::Y * 0.2,
                    &props,
                    0.,
                    &mut Stats::default(),
                )
                .unwrap();
            assert!((end - Vec3::X * 0.2).length() < 1e-6, "{end}");
        }
    }

    #[test]
    fn a_chain_swung_past_180_degrees_turns_without_flipping() {
        let (mut app, owner, [head, ..]) = rig();
        app.world_mut()
            .get_mut::<SpringJointProps>(head)
            .unwrap()
            .drag_force = 0.4;
        step(&mut app);
        // Swing the authored pull once around the bind direction, passing it a
        // hair off centre on the far side.
        let mut last = app.world().get::<Transform>(head).unwrap().rotation;
        let mut lowest = 1_f32;
        for i in 0..600 {
            let angle = std::f32::consts::TAU * i as f32 / 300.;
            let pull = Vec3::new(angle.sin(), angle.cos(), 0.001).normalize();
            app.world_mut()
                .get_mut::<SpringJointProps>(head)
                .unwrap()
                .gravity_dir = pull;
            step(&mut app);
            assert!(!app.world().get::<Owned>(owner).unwrap().is_asleep());
            let next = app.world().get::<Transform>(head).unwrap().rotation;
            assert!(next.is_finite());
            let turn = next.angle_between(last);
            assert!(turn < 0.5, "frame {i}: {turn} rad");
            lowest = lowest.min((next * Vec3::Y).y);
            last = next;
        }
        assert!(
            lowest < -0.98,
            "the span never passed straight back: {lowest}"
        );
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

    // Drive one apron span against raised thighs, tilted parents and a high
    // floor. A 2 degree search of the allowed poses, independent of the solver,
    // decides whether the limits are compatible at all.
    #[test]
    fn hem_projection_keeps_cone_and_floor_without_entering_the_body() {
        let (mut app, owner, _) = rig();
        test_hem(app.world_mut(), owner);
        let mut rig = prepare(app.world(), owner).unwrap();
        let index = rig
            .chains
            .iter()
            .position(|c| c.hem.as_ref().is_some_and(|h| h.outward.z > 0.9))
            .unwrap();
        let chain = &mut rig.chains[index];
        let pair = rig
            .nodes
            .iter_mut()
            .filter_map(|n| n.pair.as_mut())
            .filter(|p| p.chain == index)
            .nth(1)
            .unwrap();
        assert!(!pair.fit.is_empty());
        let (fit, pair_lean) = (pair.fit.clone(), pair.lean);
        let (hit, length) = (0.008, 0.1);
        let props = SpringJointProps {
            stiffness: 0.,
            gravity_power: 0.,
            ..default()
        };
        let direction = |[out, up]: [Vec3; 2], side: f32, angle: f32| {
            let (side, angle) = (side.to_radians(), angle.to_radians());
            out.cross(up) * side.sin() + (out * angle.sin() - up * angle.cos()) * side.cos()
        };
        let (mut repaired, mut impossible) = (0, 0);
        for case in 0..5 * 5 * 3 * 24 {
            let pitch = [0_f32, 25., 50., 70., 84.][case % 5].to_radians();
            let tilt = [-20., 0., 30., 60., 90.][case / 5 % 5];
            let clearance = [0.03, 0.06, 0.5][case / 25 % 3];
            let swing = (case / 75) as f32 * 15.;
            let head = Vec3::new(0.083, 0.84, 0.147);
            let floor = head.y - clearance;
            chain.limits = Limits::sample([
                GlobalTransform::from_xyz(0., floor, 0.),
                GlobalTransform::from_xyz(0., 0.85, 0.),
                GlobalTransform::from_xyz(0., 1.17, 0.),
            ]);
            let hem = chain.hem.as_mut().unwrap();
            let aim = hem.aim;
            for (shape, x) in hem.shapes.iter_mut().zip([0.083, -0.083]) {
                let hip = Vec3::new(x, 0.826, 0.);
                let knee = hip + Quat::from_rotation_x(-pitch) * Vec3::NEG_Y * 0.356;
                *shape = threadfit::thigh(hip, knee, 1.);
            }
            let limits = chain.limits.unwrap();
            let hem = chain.hem.as_ref().unwrap();
            let outward = hem.outward();
            let rest = direction(aim, 0., tilt) * length;
            let trial = head + direction(aim, 10., swing) * length;
            // Kept apart from the solver's own tests on purpose.
            let across = aim[0].cross(aim[1]).normalize();
            let lean = |p: Vec3| {
                let side = ((p - head).normalize().dot(across)).clamp(-1., 1.).asin();
                (side - pair_lean).abs().to_degrees()
            };
            let inside = |p: Vec3, slack: f32| {
                limits.in_cone(head, rest, outward, p)
                    && p.y >= floor + hit - 2e-6 + slack
                    && hem.gap(&fit, head, p, hit) >= slack
            };
            let mut raw = trial;
            limits.project(head, rest, hit, None, outward, &mut raw);
            pair.clear_hem(Some(hem), head, hit, &mut raw);
            let broken = !limits.in_cone(head, rest, outward, raw)
                || !limits.above_floor(hit, raw)
                || lean(raw) > 20.001
                || hem.gap(&fit, head, raw, hit) < 0.;

            pair.history = Some(History {
                prev: trial,
                tail: trial,
                world: trial,
            });
            let mut stats = Stats::default();
            let solved = head
                + pair
                    .integrate(chain, head, rest, &props, hit, &mut stats)
                    .unwrap();
            let mut displayed = trial;
            assert!(pair.project_display(chain, head, rest, hit, &mut displayed));
            // The body holds in every case, including the conflicts.
            for (path, p) in [("solver", solved), ("display", displayed)] {
                assert!((p.distance(head) - length).abs() < 1e-6);
                let gap = hem.gap(&fit, head, p, hit);
                assert!(gap >= 0., "case {case}, {path}: {gap}");
            }
            assert!(stats.max_hem_residual_mm <= 0., "case {case}");
            if stats.hem_limit_conflicts > 0 {
                let missed = (-10..=10).any(|side| {
                    (0..180).any(|turn| {
                        let d = direction(aim, side as f32 * 1.9, turn as f32 * 2.);
                        inside(head + d * length, 1e-4)
                    })
                });
                assert!(!missed, "case {case} gave up on compatible limits");
                impossible += 1;
                continue;
            }
            repaired += usize::from(broken);
            for (path, p) in [("solver", solved), ("display", displayed)] {
                assert!(inside(p, 0.), "case {case}, {path}: {p}");
                let side = lean(p);
                assert!(side <= 20.001, "case {case}, {path}: {side} degrees");
            }
        }
        println!("{repaired} poses repaired, {impossible} without a common pose");
        assert!(repaired > 50, "only {repaired} projections broke a limit");
    }

    // Hand `confine` poses that keep the cone and floor but break one of the
    // other two limits, then a head no pose of the span can free.
    #[test]
    fn confine_rejects_a_sideways_or_buried_span() {
        let (mut app, owner, _) = rig();
        test_hem(app.world_mut(), owner);
        let mut rig = prepare(app.world(), owner).unwrap();
        let index = rig
            .chains
            .iter()
            .position(|c| c.hem.as_ref().is_some_and(|h| h.outward.z > 0.9))
            .unwrap();
        let chain = &mut rig.chains[index];
        let mut pairs = rig.nodes.iter().filter_map(|n| n.pair.as_ref());
        let pair = pairs.find(|p| p.chain == index).unwrap();
        chain.limits = Limits::sample([
            GlobalTransform::IDENTITY,
            GlobalTransform::from_xyz(0., 0.85, 0.),
            GlobalTransform::from_xyz(0., 1.17, 0.),
        ]);
        let limits = chain.limits.unwrap();
        let hem = chain.hem.as_mut().unwrap();
        let [out, up] = hem.aim;
        let across = out.cross(up).normalize();
        let (hit, rest) = (0.008, Vec3::NEG_Y * 0.1);
        let far = Shape::segment(Vec3::splat(9.), Vec3::splat(9.), 0.);
        let head = Vec3::new(0., 0.7, 0.2);
        // Each pose starts out legal for the cone and floor.
        let check = |chain: &Chain, mut p: Vec3| {
            let hem = chain.hem.as_ref().unwrap();
            assert!(limits.in_cone(head, rest, hem.outward(), p) && limits.above_floor(hit, p));
            let ok = pair.confine(chain, head, rest, hit, &mut p);
            let side = ((p - head).normalize().dot(across)).asin() - pair.lean;
            (
                ok,
                side.to_degrees().abs(),
                hem.gap(&pair.fit, head, p, hit),
            )
        };

        hem.shapes = [far; 4];
        let (sin, cos) = 40_f32.to_radians().sin_cos();
        let (ok, side, gap) = check(chain, head + 0.1 * (across * sin - up * cos));
        assert!(ok && side <= 20.001 && gap >= 0., "{side} degrees, {gap}");

        // A thigh just behind the hanging tail.
        let hem = chain.hem.as_mut().unwrap();
        let behind = head + rest - out * 0.03;
        hem.shapes = [Shape::segment(behind - across, behind + across, 0.); 4];
        assert!(hem.gap(&pair.fit, head, head + rest, hit) < 0.);
        let (ok, side, gap) = check(chain, head + rest);
        assert!(ok && side <= 20.001 && gap >= 0., "{side} degrees, {gap}");

        // The same capsule scaled until it swallows the whole span.
        let hem = chain.hem.as_mut().unwrap();
        hem.shapes = [Shape::segment(head - across, head + across, 0.); 4];
        hem.scale = 10.;
        let start = hem.gap(&pair.fit, head, head + rest, hit);
        let (ok, _, gap) = check(chain, head + rest);
        assert!(!ok && gap < 0. && gap >= start, "{start} to {gap}");
    }

    #[derive(Clone, Copy, Debug)]
    enum Sweep {
        Walk,
        Dance,
        Jump,
        KneeLift,
    }

    // Avatar root, then forward pitch per thigh and chest yaw.
    fn posed(sweep: Sweep, t: f32) -> (Transform, [f32; 2], f32) {
        use std::f32::consts::{PI, TAU};
        let mut root = Transform::default();
        match sweep {
            Sweep::Walk => {
                let swing = (TAU * 0.9 * t).sin();
                root.translation.z = 1.4 * t;
                (root, [0.45 * swing, -0.45 * swing], 0.12 * swing)
            }
            Sweep::Dance => {
                let phase = TAU * 1.6 * t;
                root.translation.x = 0.25 * (0.5 * phase).sin();
                root.rotation = Quat::from_rotation_y(2.5 * t);
                let kick = 0.6 * (2. * phase).sin();
                (root, [kick, -kick], 0.7 * phase.sin())
            }
            Sweep::Jump => {
                let air = ((t - 0.4) / 0.5).clamp(0., 1.);
                let bend = |at: f32| (PI * ((t - at) / 0.4).clamp(0., 1.)).sin();
                let crouch = bend(0.) + bend(0.9);
                root.translation.y = 1.2 * air * (1. - air) - 0.2 * crouch;
                (root, [1.1 * crouch, 1.0 * crouch], 0.)
            }
            Sweep::KneeLift => {
                let pitch = [0.1, 1.1].map(|start| {
                    let ramp = |at: f32| ((t - at) / 0.25).clamp(0., 1.);
                    let k = ramp(start) - ramp(start + 0.6);
                    84_f32.to_radians() * k * k * (3. - 2. * k)
                });
                (root, pitch, 0.)
            }
        }
    }

    #[derive(Debug, Default, Clone, PartialEq)]
    struct Swept {
        // Deepest span sample inside a thigh or the pelvis, mm.
        thigh_mm: f32,
        pelvis_mm: f32,
        // Closest the coat came to the outside of the apron, mm.
        layer_mm: f32,
        pushes: usize,
        solver_mm: f32,
        conflicts: usize,
        bits: Vec<[u32; 3]>,
    }

    // Measures presented joints with plain forward kinematics and 33 samples
    // per span, not with the solver's own distance test.
    fn hem_sweep(sweep: Sweep, contact: bool) -> Swept {
        let (mut app, owner, _) = rig();
        let hem = test_hem(app.world_mut(), owner);
        let mut out = Swept {
            layer_mm: f32::INFINITY,
            ..default()
        };
        for frame in 0..=120 {
            let (root, pitch, yaw) = posed(sweep, frame as f32 / 60.);
            let world = app.world_mut();
            *world.get_mut::<GlobalTransform>(owner).unwrap() = root.into();
            for (e, p) in hem.thighs.into_iter().zip(pitch) {
                world.get_mut::<Transform>(e).unwrap().rotation = Quat::from_rotation_x(-p);
            }
            world.get_mut::<Transform>(hem.chest).unwrap().rotation = Quat::from_rotation_y(yaw);
            step(&mut app);
            if frame == 0 {
                let mut owned = app.world_mut().get_mut::<Owned>(owner).unwrap();
                assert_eq!(owned.chains.iter().filter(|c| c.hem.is_some()).count(), 9);
                assert_eq!(owned.stats.hem_pushes, 0, "the rest pose was moved");
                if !contact {
                    owned.legs = None;
                    for chain in &mut owned.chains {
                        chain.hem = None;
                    }
                }
            }
            let world = app.world();
            let owned = world.get::<Owned>(owner).unwrap();
            assert!(!owned.stats.invalid);
            assert!(owned.stats.max_length_error_mm < 0.01);
            out.pushes += owned.stats.hem_pushes;
            out.conflicts += owned.stats.hem_limit_conflicts;
            out.solver_mm = out.solver_mm.max(owned.stats.max_hem_residual_mm);
            let at = |e: Entity| {
                let mut t = *world.get::<Transform>(e).unwrap();
                let mut parent = world.get::<ChildOf>(e).unwrap().parent();
                while parent != owner {
                    t = *world.get::<Transform>(parent).unwrap() * t;
                    parent = world.get::<ChildOf>(parent).unwrap().parent();
                }
                (root * t).translation
            };
            let hips = root * *world.get::<Transform>(hem.hips).unwrap();
            let thighs = [0, 1].map(|i| threadfit::thigh(at(hem.thighs[i]), at(hem.shins[i]), 1.));
            let pelvis = threadfit::pelvis(hips);
            let lines: Vec<Vec<Vec3>> = hem
                .chains
                .iter()
                .map(|(_, _, joints)| {
                    let points: Vec<_> = joints.iter().map(|&e| at(e)).collect();
                    points
                        .windows(2)
                        .flat_map(|w| (0..=32).map(|i| w[0].lerp(w[1], i as f32 / 32.)))
                        .collect()
                })
                .collect();
            for p in lines.iter().flatten() {
                assert!(p.is_finite());
                for s in thighs {
                    out.thigh_mm = out.thigh_mm.max(-1000. * s.gap(*p, 0.008));
                }
                out.pelvis_mm = out.pelvis_mm.max(-1000. * pelvis.gap(*p, 0.008));
            }
            // Front apron chain i lies under front coat chain i + 3. Order is
            // judged across the strip, seen from the coat's authored azimuth.
            for i in 0..3 {
                let azimuth = Vec3::new([-0.083, 0., 0.083][i], 0., 0.19);
                let across = hips.rotation * Vec3::Y.cross(azimuth).normalize();
                for q in &lines[i + 3] {
                    let (gap, sign) = lines[i]
                        .chunks(33)
                        .map(|span| {
                            let near = Shape::segment(span[0], span[32], 0.).closest(*q);
                            let along = span[32] - span[0];
                            let mut side = (*q - near).dot(along.cross(across));
                            // Past the free end there is no apron to be behind.
                            if span[32] == *lines[i].last().unwrap()
                                && (*q - span[32]).dot(along) > 0.
                            {
                                side = 1.;
                            }
                            (q.distance(near), side.signum())
                        })
                        .min_by(|a, b| a.0.total_cmp(&b.0))
                        .unwrap();
                    out.layer_mm = out.layer_mm.min(1000. * gap * sign);
                }
            }
            out.bits.extend(
                lines
                    .iter()
                    .flatten()
                    .map(|p| p.to_array().map(f32::to_bits)),
            );
        }
        out
    }

    fn check_hem(sweep: Sweep) {
        let before = hem_sweep(sweep, false);
        let after = hem_sweep(sweep, true);
        for (name, s) in [("before", &before), ("after", &after)] {
            println!(
                "{sweep:?} {name}: thigh {:.4} mm, pelvis {:.4} mm, solver {:.4} mm, coat over apron {:.3} mm, pushes {}, limit conflicts {}",
                s.thigh_mm, s.pelvis_mm, s.solver_mm, s.layer_mm, s.pushes, s.conflicts
            );
        }
        assert!(before.thigh_mm > 1., "{sweep:?} never reached the chains");
        assert!(after.pushes > 0);
        assert_eq!(after.thigh_mm, 0., "{sweep:?} thigh");
        assert_eq!(after.pelvis_mm, 0., "{sweep:?} pelvis");
        assert_eq!(after.solver_mm, 0., "{sweep:?} solver");
        assert!(after.layer_mm > 0., "{sweep:?} coat {} mm", after.layer_mm);
        assert!(
            after == hem_sweep(sweep, true),
            "{sweep:?} is not repeatable"
        );
    }

    #[test]
    fn hem_chains_clear_the_thighs_through_a_walk() {
        check_hem(Sweep::Walk);
    }

    #[test]
    fn hem_chains_clear_the_thighs_through_a_dance() {
        check_hem(Sweep::Dance);
    }

    #[test]
    fn hem_chains_clear_the_thighs_through_a_jump() {
        check_hem(Sweep::Jump);
    }

    #[test]
    fn hem_chains_clear_the_thighs_through_an_84_degree_knee_lift() {
        check_hem(Sweep::KneeLift);
    }
}
