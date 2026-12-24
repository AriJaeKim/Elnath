//! Model-space humanoid poses. Only the VRM child is written. The actor's
//! interpolated feet and the terrain under them are presentation inputs.
use crate::{
    Player, Resident, Valley,
    expression::Reply,
    secondary::{Response, STEP_S},
};
use bevy::{
    app::AnimationSystems,
    light::NotShadowCaster,
    mesh::skinning::{SkinnedMesh, SkinnedMeshInverseBindposes},
    prelude::*,
};
use bevy_vrm1::prelude::*;
use elnath_sim::Task;
use std::f32::consts::{PI, TAU};

#[path = "hand_pose.rs"]
mod hand_pose;

const SOCIAL_S: f32 = 0.65;
const RUN_MPS: f32 = elnath_sim::MM_PER_TICK as f32 * 0.001 / STEP_S;
const WALK_MPS: f32 = 1.55;

// Critically damped rates in rad/s. Each step reaches 80% of its target in
// 3 divided by the rate: 188 ms into flight, 100 ms out of it, 125 ms into a
// crouch. The slow takeoff is what keeps a nearly straight knee under its limit.
const TAKEOFF_RATE: f32 = 16.;
// The ride speed. Input steps from rest to a run in one tick, and the legs
// take up that speed without a jump in their own. The cap spreads the gain
// evenly over a start, so the feet catch up sooner for the same peak.
const SPEED_RATE: f32 = 20.;
const SPEED_GAIN_MPS2: f32 = 22.;
// The stride phase takes up a speed ahead of the stride length and drops it
// almost at once. A leg that keeps cycling after the actor has stopped drags
// its planted foot back.
const PACE_RATE: f32 = 24.;
const BRAKE_RATE: f32 = 100.;
// Share of the gap to the stride speed that the phase makes up at once when the
// actor moves again in the middle of a brake. Without it the feet drag for the
// whole new gain. Closing all of it snaps a leg after a five tick release.
const RESUME_SHARE: f32 = 0.7;
// Stride weight below which the legs stand and the phase cannot be seen. It
// moves a foot by less than 0.1 mm.
const REST_WEIGHT: f32 = 1e-4;
// Where a standing stride waits, in radians after a half cycle. One foot is
// halfway through its stance and pushes off, the other is already in swing.
const REST_PHASE: f32 = 2.;
const LANDING_RATE: f32 = 30.;
const PLANT_RATE: f32 = 33.;
const COAST_RATE: f32 = 16.;
const TUCK_RATE: f32 = 30.;
const CROUCH_RATE: f32 = 24.;
// 75% of the dash pose in 100 ms of the 167 ms burst, and out again through
// the 200 ms recovery.
const DASH_RATE: f32 = 27.;
// The full dash pose: pelvis drop in model metres, then radians.
const DASH_DROP_M: f32 = 0.09;
const DASH_LEAN: f32 = 0.46;
const DASH_ARM_SWEEP: f32 = 0.44;
const DASH_ARM_SPREAD: f32 = 0.18;
// The legs reach for the ground this long before a fall meets it.
const REACH_S: f32 = 0.12;
// Model metres of support difference over which the pelvis changes legs, for a
// walk and the extra for a run.
const HANDOVER_M: [f32; 2] = [0.06, 0.06];
// The extra while the reaching legs take the weight of a landing.
const LANDING_HANDOVER_M: f32 = 0.12;
// Rounds which of two bent legs is the lower one, in model metres.
const SINK_BLEND_M: f32 = 0.02;
// Hip, knee and ankle pitch in flight: legs tucked, then reaching to land. The
// second row is the lead of the left leg, mirrored for the right.
const TUCK: [[f32; 3]; 2] = [[-0.68, 1.18, -0.22], [-0.28, 0.1, 0.]];
const REACH: [[f32; 3]; 2] = [[-0.22, 0.42, -0.16], [-0.06, 0., 0.]];

pub fn register(app: &mut App) {
    if app.world().contains_resource::<Assets<Mesh>>() {
        app.add_systems(Update, bind).add_systems(
            Update,
            lighten
                .after(bind)
                .run_if(resource_exists::<crate::detail::Effects>),
        );
    }
    app.init_resource::<ClipPose>()
        .add_systems(PostUpdate, restore_clip.before(AnimationSystems))
        .add_systems(
            PostUpdate,
            pose.after(AnimationSystems)
                .after(restore_clip)
                .before(TransformSystems::Propagate),
        );
}

pub(crate) fn react(
    mut cues: MessageReader<Reply>,
    mut products: MessageReader<crate::sound::Cue>,
    actors: Query<(Has<Player>, Option<&Resident>)>,
    mut rigs: Query<(&ChildOf, &mut Response)>,
) {
    // A second reader of confirmed results, independent of audio playback.
    use crate::sound::Cue;
    for product in products.read() {
        if matches!(product, Cue::Gather | Cue::Forge) {
            for (parent, mut response) in &mut rigs {
                if matches!(actors.get(parent.parent()), Ok((true, _))) {
                    response.gait.hands.carry();
                }
            }
        }
    }
    for cue in cues.read() {
        for (parent, mut response) in &mut rigs {
            let Ok((player, resident)) = actors.get(parent.parent()) else {
                continue;
            };
            if player || resident.is_some_and(|r| r.slot == cue.slot) {
                response.gait.social_s = SOCIAL_S;
                response.gait.offer = player && cue.happy;
            }
        }
    }
}

#[derive(Default, Debug)]
pub(crate) struct Gait {
    phase: f32,
    speed: f32,
    speed_rate: f32,
    // Ground speed of the stride phase. It leads `speed`, which shapes the
    // stride.
    pace: f32,
    pace_rate: f32,
    bank: f32,
    lean: f32,
    air: f32,
    air_rate: f32,
    tuck: f32,
    tuck_rate: f32,
    flying: bool,
    // 1 while the legs answer to the ground they are about to meet or just met.
    plant: f32,
    plant_rate: f32,
    // The stride stops at takeoff. Its last speed runs out through this offset,
    // in radians of phase, so the legs do not stop dead.
    stride_rate: f32,
    coast: f32,
    coast_rate: f32,
    impact: f32,
    crouch: f32,
    crouch_rate: f32,
    work_s: f32,
    gather: f32,
    craft: f32,
    social_s: f32,
    offer: bool,
    /// Set through recovery, for the hands. `dashing` covers only the burst.
    pub(crate) dodging: bool,
    pub(crate) dashing: bool,
    dash: f32,
    dash_rate: f32,
    pub(crate) blow: crate::practice::Blow,
    hands: hand_pose::Layer,
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

fn lerp3(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    [0, 1, 2].map(|i| lerp(a[i], b[i], t))
}

pub(crate) fn smooth(x: f32) -> f32 {
    let t = x.clamp(0., 1.);
    t * t * (3. - 2. * t)
}

// Exact critically damped step. A held target gives no overshoot, and a target
// that jumps changes the acceleration, never the velocity.
fn settle(x: &mut f32, rate: &mut f32, target: f32, omega: f32) {
    let offset = *x - target;
    let slope = (*rate + omega * offset) * STEP_S;
    let decay = (-omega * STEP_S).exp();
    *x = target + (offset + slope) * decay;
    *rate = (*rate - omega * slope) * decay;
}

// Follow a speed with a bounded gain and an unbounded loss.
fn follow(x: &mut f32, rate: &mut f32, target: f32, omega: f32) {
    let old = *x;
    settle(x, rate, target, omega);
    if *rate > SPEED_GAIN_MPS2 {
        *rate = SPEED_GAIN_MPS2;
        *x = x.min(old + SPEED_GAIN_MPS2 * STEP_S);
    }
}

// The smaller value, rounded where the two cross. Exact once they differ by
// `width`, and never above the true minimum.
fn soft_min(a: f32, b: f32, width: f32) -> f32 {
    let overlap = (width - (a - b).abs()).max(0.);
    a.min(b) - overlap * overlap / (4. * width.max(1e-6))
}

impl Gait {
    pub(crate) fn advance(
        &mut self,
        velocity: Vec3,
        dv: Vec3,
        yaw: f32,
        clearance_m: f32,
        work: Option<Task>,
    ) {
        let speed = velocity.xz().length().min(RUN_MPS);
        let acceleration = speed - (velocity - dv).xz().length().min(RUN_MPS);
        follow(&mut self.speed, &mut self.speed_rate, speed, SPEED_RATE);
        let rate = if speed < self.pace {
            BRAKE_RATE
        } else {
            PACE_RATE
        };
        if speed > self.pace && self.pace_rate < 0. {
            self.pace_rate = 0.;
            self.pace += RESUME_SHARE * (self.speed.min(speed) - self.pace).max(0.);
        }
        follow(&mut self.pace, &mut self.pace_rate, speed, rate);
        // A stride never turns backwards.
        if self.pace < 0. {
            self.pace = 0.;
            self.pace_rate = self.pace_rate.max(0.);
        }
        self.lean = (self.lean * 0.87 + acceleration * 0.04).clamp(-0.09, 0.18);
        self.bank = (self.bank * 0.87 - yaw * 0.19 * speed / RUN_MPS).clamp(-0.19, 0.19);
        // Hysteresis keeps the jump at its apex and ignores capsule skin.
        let airborne =
            clearance_m > 0.105 || (clearance_m > 0.045 && (self.flying || velocity.y > 2.));
        if self.flying && !airborne {
            self.impact = ((dv.y - velocity.y) / 4.5).clamp(0.35, 1.);
        }
        if airborne && !self.flying {
            self.coast_rate += self.stride_rate;
        }
        self.flying = airborne;
        let landing = velocity.y < 0. && clearance_m < -velocity.y * REACH_S;
        let tucked = f32::from(airborne && !landing);
        settle(
            &mut self.air,
            &mut self.air_rate,
            f32::from(airborne),
            if airborne { TAKEOFF_RATE } else { LANDING_RATE },
        );
        let planting = landing || (!airborne && self.air > 0.02);
        settle(
            &mut self.plant,
            &mut self.plant_rate,
            f32::from(planting),
            PLANT_RATE,
        );
        settle(&mut self.coast, &mut self.coast_rate, 0., COAST_RATE);
        settle(&mut self.tuck, &mut self.tuck_rate, tucked, TUCK_RATE);
        settle(
            &mut self.crouch,
            &mut self.crouch_rate,
            self.impact,
            CROUCH_RATE,
        );
        self.impact *= 0.86;
        settle(
            &mut self.dash,
            &mut self.dash_rate,
            f32::from(self.dashing),
            DASH_RATE,
        );
        self.stride_rate = if airborne {
            0.
        } else {
            TAU * self.pace * (1. - self.air) / self.stride_m()
        };
        self.phase = (self.phase + STEP_S * self.stride_rate).rem_euclid(TAU);
        // The same half cycle keeps the next step on the same foot.
        if self.weights().0 < REST_WEIGHT {
            self.phase = (self.phase / PI).floor() * PI + REST_PHASE;
        }

        self.social_s = (self.social_s - STEP_S).max(0.);
        self.work_s = if work.is_some() {
            (self.work_s + STEP_S) % 1.
        } else {
            0.
        };
        let action = hand_pose::Action {
            work,
            work_s: self.work_s,
            social_s: self.social_s,
            offer: self.offer,
            dodging: self.dodging,
            striking: self.blow.weight > 0.,
            flying: self.flying,
            run: self.weights().1,
        };
        self.hands.advance(&action, STEP_S);
        let pulse = 0.78 - 0.22 * (TAU * self.work_s * 2.).cos();
        self.gather += (pulse * f32::from(work == Some(Task::Gather)) - self.gather) * 0.18;
        self.craft += (pulse * f32::from(matches!(work, Some(Task::Craft(_)))) - self.craft) * 0.18;
    }

    fn stride_m(&self) -> f32 {
        1.26 + 0.94 * self.weights().1
    }

    // During stance, travel back by exactly the distance the actor moves.
    // A cubic return matches that velocity at lift-off and touchdown. Shorter
    // ground contact at speed leaves a brief unsupported running phase.
    fn contact_phase(&self, phase: f32) -> (f32, f32) {
        let contact = 0.5 - 0.2 * self.weights().1;
        ((phase / TAU - 0.25 + contact * 0.5).rem_euclid(1.), contact)
    }

    pub(crate) fn footfall(&self) -> (bool, bool, bool) {
        (
            self.flying,
            self.contact_phase(self.phase).0 >= 0.5,
            self.speed > 0.35,
        )
    }

    pub(crate) fn stance(&self) -> [f32; 2] {
        let grounded = 1. - self.air;
        [0, 1].map(|i| (1. - self.foot_path(i, self.phase + self.coast, grounded).1) * grounded)
    }

    // Forward travel in metres and swing height from 0 to 1.
    fn foot_path(&self, side: usize, phase: f32, amplitude: f32) -> (f32, f32) {
        let (walking, _) = self.weights();
        let (phase, contact) = self.contact_phase(phase);
        let t = (phase + side as f32 * 0.5).rem_euclid(1.);
        let swing = ((t - contact) / (1. - contact)).max(0.);
        let distance = self.stride_m() * (contact * 0.5 - t + smooth(swing));
        let amplitude = walking * amplitude;
        (distance * amplitude, (PI * swing).sin().powi(2) * amplitude)
    }

    fn flight_pose(&self, sign: f32) -> [f32; 3] {
        let at = |pose: [[f32; 3]; 2], i: usize| pose[0][i] + sign * pose[1][i];
        [0, 1, 2].map(|i| at(REACH, i) + (at(TUCK, i) - at(REACH, i)) * self.tuck)
    }

    fn weights(&self) -> (f32, f32) {
        (
            smooth(self.speed / WALK_MPS),
            smooth((self.speed - WALK_MPS) / (RUN_MPS - WALK_MPS)),
        )
    }
}

#[derive(Clone, Copy)]
struct Joint {
    entity: Entity,
    rest: Transform,
    model: Transform,
}

impl Joint {
    // Conjugate a model-axis delta into the joint's local rest frame. This
    // also handles authoring tools with rotated parents and bone rolls.
    fn rotated(self, delta: Quat) -> Quat {
        let basis = self.model.rotation;
        (self.rest.rotation * basis.inverse() * delta * basis).normalize()
    }
}

#[derive(Clone, Copy)]
struct Side {
    thigh: Joint,
    shin: Joint,
    foot: Joint,
    sole_y: f32,
    shadow: Option<Entity>,
    arm: Joint,
    elbow: Joint,
    wrist: Option<Joint>,
}

#[derive(Component)]
pub(crate) struct Skeleton {
    hips: Joint,
    spine: Joint,
    chest: Option<Joint>,
    head: Joint,
    sides: [Side; 2],
    hands: hand_pose::Hands,
}

impl Skeleton {
    // Measure after transform propagation, independently of the IK target.
    pub(crate) fn sole_positions(&self, globals: &Query<&GlobalTransform>) -> Option<[Vec3; 2]> {
        let position = |side: Side| {
            let foot = side.foot;
            let mut sole = foot.model.translation;
            sole.y = side.sole_y;
            let local = foot.model.compute_affine().inverse().transform_point3(sole);
            Some(globals.get(foot.entity).ok()?.transform_point(local))
        };
        Some([position(self.sides[0])?, position(self.sides[1])?])
    }

    pub(crate) fn head(&self) -> Entity {
        self.head.entity
    }

    /// Elbow and wrist of the left arm, then the right.
    pub(crate) fn forearms(&self) -> Option<[[Entity; 2]; 2]> {
        let [left, right] = self
            .sides
            .map(|side| Some([side.elbow.entity, side.wrist?.entity]));
        Some([left?, right?])
    }

    fn tea_arms(&self, lift: f32) -> Option<[[Quat; 3]; 2]> {
        let arm = |i: usize| {
            let side = self.sides[i];
            crate::tea::Arm {
                shoulder: side.arm.model.translation,
                elbow: side.elbow.model.translation,
                wrist: side.wrist?.model.translation,
                head: self.head.model.translation,
            }
            .hold(i == 1, lift)
        };
        Some([arm(0)?, arm(1)?])
    }

    // Every joint `pose` writes except the optional fingers.
    fn joints_mut(&mut self) -> Vec<(&'static str, &mut Joint)> {
        let mut out = vec![
            ("hips", &mut self.hips),
            ("spine", &mut self.spine),
            ("head", &mut self.head),
        ];
        out.extend(self.chest.as_mut().map(|chest| ("chest", chest)));
        let [left, right] = &mut self.sides;
        out.extend([
            ("left_thigh", &mut left.thigh),
            ("left_shin", &mut left.shin),
            ("left_foot", &mut left.foot),
            ("left_arm", &mut left.arm),
            ("left_elbow", &mut left.elbow),
            ("right_thigh", &mut right.thigh),
            ("right_shin", &mut right.shin),
            ("right_foot", &mut right.foot),
            ("right_arm", &mut right.arm),
            ("right_elbow", &mut right.elbow),
        ]);
        out
    }

    /// Named entities in a stable order for the motion QA trace.
    pub(crate) fn joints(&self) -> Vec<(&'static str, Entity)> {
        let mut copy = self.without_hands();
        copy.joints_mut()
            .into_iter()
            .map(|(name, joint)| (name, joint.entity))
            .collect()
    }

    fn without_hands(&self) -> Self {
        Self {
            hips: self.hips,
            spine: self.spine,
            chest: self.chest,
            head: self.head,
            sides: self.sides.map(|side| Side {
                shadow: None,
                ..side
            }),
            hands: default(),
        }
    }

    /// Run the player's pose system over one steady gait cycle on flat ground.
    /// The scratch world leaves the live scene untouched. The hidden input
    /// script never walks long enough to complete a cycle.
    pub(crate) fn gait_cycle(&self, run: bool) -> (Vec<Vec<(&'static str, Quat)>>, f32) {
        let mut world = World::new();
        world.insert_resource(Valley {
            id: crate::REGION,
            ground: crate::HeightMap::new(3, 3, 1.),
            houses: vec![],
        });
        world.init_resource::<ClipPose>();
        let mut rig = self.without_hands();
        for (_, joint) in rig.joints_mut() {
            joint.entity = world.spawn(joint.rest).id();
        }
        let joints = rig.joints();
        let speed = if run { RUN_MPS } else { WALK_MPS };
        let gait = Gait { speed, ..default() };
        let period_s = gait.stride_m() / speed;
        // Whole frames close the cycle exactly at just under or over 60 Hz.
        let frames = (period_s / STEP_S).round();
        let actor = world.spawn(Transform::from_xyz(1., 0., 1.)).id();
        let mut response = Response::default();
        response.gait = gait;
        let root = world
            .spawn((ChildOf(actor), Transform::default(), response, rig))
            .id();
        let mut schedule = Schedule::default();
        schedule.add_systems((restore_clip, pose).chain());
        let cycle = (0..frames as u32)
            .map(|i| {
                world.get_mut::<Response>(root).unwrap().gait.phase = TAU * i as f32 / frames;
                schedule.run(&mut world);
                joints
                    .iter()
                    .map(|&(name, e)| (name, world.get::<Transform>(e).unwrap().rotation))
                    .collect()
            })
            .collect();
        (cycle, period_s / frames)
    }
}

type Unbound = (With<Response>, With<Initialized>, Without<Skeleton>);

// One feathered oval shared by all feet. No per-frame material edits or
// additional shadow-map casters. Local units follow the fitted VRM scale.
struct ContactShadow(Handle<Mesh>, Handle<StandardMaterial>);

// Unit-oval vertex tint. The feathered alpha sets the footprint, and a darker
// core under the sole keeps the same peak opacity.
fn contact_tone(p: Vec3) -> [f32; 4] {
    let falloff = (1. - p.length_squared()).max(0.);
    let core = (1. - p.length_squared() / 0.3).max(0.);
    let tone = 1. - 0.55 * core;
    [tone, tone, tone, falloff * falloff]
}

#[derive(Component)]
struct Footprint;

/// The ovals carry less of the weight where the renderer traces contact shadows.
fn footprint(traced: bool) -> Color {
    Color::srgba(0.12, 0.075, 0.17, if traced { 0.2 } else { 0.45 })
}

fn lighten(
    effects: Res<crate::detail::Effects>,
    added: Query<(), Added<Footprint>>,
    ovals: Query<&MeshMaterial3d<StandardMaterial>, With<Footprint>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    if !effects.is_changed() && added.is_empty() {
        return;
    }
    // Every foot wears the same material.
    if let Some(oval) = ovals.iter().next()
        && let Some(mut material) = materials.get_mut(&oval.0)
    {
        material.base_color = footprint(effects.contact);
    }
}

impl FromWorld for ContactShadow {
    fn from_world(world: &mut World) -> Self {
        let mut mesh = Plane3d::default()
            .mesh()
            .size(2., 2.)
            .subdivisions(15)
            .build();
        let colors: Vec<_> = mesh
            .attribute(Mesh::ATTRIBUTE_POSITION)
            .unwrap()
            .as_float3()
            .unwrap()
            .iter()
            .map(|&p| contact_tone(Vec3::from(p)))
            .collect();
        mesh.insert_attribute(Mesh::ATTRIBUTE_COLOR, colors);
        Self(
            world.resource_mut::<Assets<Mesh>>().add(mesh),
            world
                .resource_mut::<Assets<StandardMaterial>>()
                .add(StandardMaterial {
                    base_color: footprint(false),
                    alpha_mode: AlphaMode::Blend,
                    unlit: true,
                    ..default()
                }),
        )
    }
}

#[derive(bevy::ecs::system::SystemParam)]
struct Footwear<'w, 's> {
    meshes: Res<'w, Assets<Mesh>>,
    binds: Option<Res<'w, Assets<SkinnedMeshInverseBindposes>>>,
    parts: Query<'w, 's, (&'static Mesh3d, &'static SkinnedMesh)>,
    children: Query<'w, 's, &'static Children>,
}

impl Footwear<'_, '_> {
    // Bevy already computed per-joint bounds at import. Recover the bottom
    // in rig space once, including shoes and optional separately weighted toes.
    fn sole(&self, root: Entity, foot: Joint, toes: Option<Joint>) -> f32 {
        let mut bottom = f32::INFINITY;
        for entity in self.children.iter_descendants(root) {
            let Ok((mesh, skin)) = self.parts.get(entity) else {
                continue;
            };
            let Some(bounds) = self.meshes.get(mesh).and_then(Mesh::skinned_mesh_bounds) else {
                continue;
            };
            let Some(binds) = self
                .binds
                .as_ref()
                .and_then(|b| b.get(&skin.inverse_bindposes))
            else {
                continue;
            };
            for (index, bounds) in bounds.iter() {
                let i = index.0 as usize;
                let (Some(&id), Some(bind)) = (skin.joints.get(i), binds.get(i)) else {
                    continue;
                };
                let Some(joint) = [Some(foot), toes]
                    .into_iter()
                    .flatten()
                    .find(|j| j.entity == id)
                else {
                    continue;
                };
                let model = joint.model.to_matrix() * *bind;
                let y = model.transform_point3(bounds.center).y
                    - model.row(1).truncate().abs().dot(bounds.half_size);
                if y.is_finite() && y <= foot.model.translation.y {
                    bottom = bottom.min(y);
                }
            }
        }
        if bottom.is_finite() { bottom } else { 0. }
    }
}

fn bind(
    mut commands: Commands,
    roots: Query<EntityRef, Unbound>,
    bones: Query<(&RestTransform, &RestGlobalTransform)>,
    footwear: Footwear,
    shadow: Local<ContactShadow>,
) {
    for root in &roots {
        let Some(prefix) = root.get::<RestWorldTransform>() else {
            continue;
        };
        let joint = |e| {
            let (local, global) = bones.get(e).ok()?;
            let model = global.0.reparented_to(&prefix.0);
            (model.translation.is_finite()
                && model.rotation.is_normalized()
                && local.0.rotation.is_normalized())
            .then_some(Joint {
                entity: e,
                rest: local.0,
                model,
            })
        };
        macro_rules! bone {
            ($holder:ty) => {
                joint(root.get::<$holder>()?.0)?
            };
        }
        let skeleton = || {
            Some(Skeleton {
                hips: bone!(HipsBoneEntity),
                spine: bone!(SpineBoneEntity),
                chest: root.get::<ChestBoneEntity>().and_then(|c| joint(c.0)),
                head: bone!(HeadBoneEntity),
                hands: hand_pose::Hands::bind(&root, joint),
                sides: [
                    Side {
                        thigh: bone!(LeftUpperLegBoneEntity),
                        shin: bone!(LeftLowerLegBoneEntity),
                        foot: bone!(LeftFootBoneEntity),
                        sole_y: 0.,
                        shadow: None,
                        arm: bone!(LeftUpperArmBoneEntity),
                        elbow: bone!(LeftLowerArmBoneEntity),
                        wrist: root.get::<LeftHandBoneEntity>().and_then(|h| joint(h.0)),
                    },
                    Side {
                        thigh: bone!(RightUpperLegBoneEntity),
                        shin: bone!(RightLowerLegBoneEntity),
                        foot: bone!(RightFootBoneEntity),
                        sole_y: 0.,
                        shadow: None,
                        arm: bone!(RightUpperArmBoneEntity),
                        elbow: bone!(RightLowerArmBoneEntity),
                        wrist: root.get::<RightHandBoneEntity>().and_then(|h| joint(h.0)),
                    },
                ],
            })
        };
        if let Some(mut rig) = skeleton() {
            if root.contains::<crate::silk::Aster>() || root.contains::<crate::silk::CustomAvatar>()
            {
                let toes = [
                    root.get::<LeftToesBoneEntity>().and_then(|t| joint(t.0)),
                    root.get::<RightToesBoneEntity>().and_then(|t| joint(t.0)),
                ];
                for (side, toe) in rig.sides.iter_mut().zip(toes) {
                    side.sole_y = footwear.sole(root.id(), side.foot, toe);
                    side.shadow = Some(
                        commands
                            .spawn((
                                ChildOf(root.id()),
                                Footprint,
                                Mesh3d(shadow.0.clone()),
                                MeshMaterial3d(shadow.1.clone()),
                                NotShadowCaster,
                            ))
                            .id(),
                    );
                }
            }
            commands.entity(root.id()).insert(rig);
        }
    }
}

// Restore before sampling the next clip, including joints without animation
// tracks. Never feed last frame's procedural contribution back into a blend.
#[derive(Resource, Default)]
struct ClipPose(Vec<(Entity, Quat, Vec3)>);

fn restore_clip(mut saved: ResMut<ClipPose>, mut bones: Query<&mut Transform>) {
    // Newest first, so a joint posed twice ends on its sampled value.
    for (id, rotation, translation) in saved.0.drain(..).rev() {
        if let Ok(mut bone) = bones.get_mut(id) {
            bone.rotation = rotation;
            bone.translation = translation;
        }
    }
}

fn turn(axis: Vec3, angle: f32) -> Quat {
    if angle.is_finite() {
        Quat::from_axis_angle(axis, angle.clamp(-2.2, 2.2))
    } else {
        Quat::IDENTITY
    }
}

// A zero weight or an invalid rotation keeps the sampled clip bit for bit.
fn blend(sampled: Quat, target: Quat, weight: f32) -> Quat {
    if weight > 0. && sampled.is_normalized() && target.is_normalized() {
        sampled.slerp(target, weight.min(1.)).normalize()
    } else {
        sampled
    }
}

fn pitch(angle: f32) -> Quat {
    turn(Vec3::X, angle)
}

// The stance ankle follows the ground. The other foot rolls off the toe,
// clears the terrain, then extends for heel contact. Distances are model metres.
#[derive(Clone, Copy)]
struct Step {
    upper: f32,
    lower: f32,
    forward: f32,
    rise: f32,
    slope: f32,
    swing: f32,
}

impl Step {
    fn support(self) -> f32 {
        let length = self.upper + self.lower;
        self.rise + (length * length - self.forward.powi(2)).max(0.).sqrt() - length
    }

    fn angles(self, pelvis: f32) -> [f32; 3] {
        let down = self.upper + self.lower + pelvis - self.rise;
        let distance = down.hypot(self.forward).max(0.001);
        let cosine = |a: f32, b: f32, c: f32| {
            ((a * a + b * b - c * c) / (2. * a * b).max(1e-6))
                .clamp(-1., 1.)
                .acos()
        };
        let hip = -self.forward.atan2(down) - cosine(self.upper, distance, self.lower);
        let knee = PI - cosine(self.upper, self.lower, distance);
        [hip, knee, self.slope - hip - knee + self.swing * 0.26]
    }
}

// One leg of the bind pose. A pre-bent knee has different rest pitches and
// less vertical reach than a straight leg.
#[derive(Clone, Copy)]
struct Leg {
    upper: f32,
    lower: f32,
    thigh: Vec3,
    foot: Vec3,
    // Ankle height over the sole.
    lever: f32,
    // Ankle height that leaves the leg straight at the bind pelvis height.
    rest: f32,
    // Bind pitches of the thigh and shin.
    pitch: [f32; 2],
    // Hip, knee and ankle in flight, in leg pitch.
    flight: [f32; 3],
}

impl Leg {
    fn new(side: &Side, flight: [f32; 3]) -> Self {
        let [thigh, knee, foot] =
            [side.thigh, side.shin, side.foot].map(|joint| joint.model.translation);
        let upper = (knee - thigh).yz().length();
        let lower = (foot - knee).yz().length();
        let pitch = [knee - thigh, foot - knee].map(|v| (-v.z).atan2(-v.y));
        let [hip, bend, ankle] = flight;
        Self {
            upper,
            lower,
            thigh,
            foot,
            lever: foot.y - side.sole_y,
            rest: upper + lower - (thigh.y - foot.y) - side.sole_y,
            pitch,
            flight: [hip + pitch[0], bend - pitch[0] + pitch[1], ankle - pitch[1]],
        }
    }

    // `advance` is measured from the bind foot, `rise` from flat ground.
    fn step(&self, advance: f32, rise: f32, slope: f32, swing: f32) -> Step {
        Step {
            upper: self.upper,
            lower: self.lower,
            forward: self.foot.z - self.thigh.z + advance,
            rise: self.rest + rise,
            slope,
            swing,
        }
    }

    fn advance(&self, travel: f32) -> f32 {
        let reach = (self.upper + self.lower) * 0.6;
        travel.clamp(-reach, reach)
    }

    // Where the flight pose holds the ankle: its advance, how far the bent leg
    // lifts it, and the pitch of the foot.
    fn aloft(&self) -> (f32, f32, f32) {
        let [hip, knee, ankle] = self.flight;
        let shin = hip + knee;
        let forward = -self.upper * hip.sin() - self.lower * shin.sin();
        let bent = self.upper * (1. - hip.cos()) + self.lower * (1. - shin.cos());
        (forward - (self.foot.z - self.thigh.z), bent, shin + ankle)
    }
}

fn pose(
    valley: Option<Res<Valley>>,
    paving: Option<Res<crate::scenery::Paving>>,
    (qa, tea): (
        Option<Res<crate::secondary::render::Metrics>>,
        Option<Res<crate::tea::TeaBreak>>,
    ),
    journal: Option<Res<crate::RegionJournal>>,
    rigs: Query<(
        Entity,
        &ChildOf,
        &Response,
        &Skeleton,
        Has<crate::avatar::PlayerRig>,
    )>,
    mut bones: Query<&mut Transform>,
    mut saved: ResMut<ClipPose>,
) {
    let Some(valley) = valley else { return };
    for (entity, parent, response, rig, player) in &rigs {
        let clip = if player && qa.is_some() {
            journal.as_ref().map_or(0, |j| j.sim().tick())
        } else {
            0
        };
        let squat = crate::motion_qa::hold(clip, 1020, 1080);
        let high = crate::motion_qa::hold(clip, 1080, 1140);
        let arm_raise = crate::motion_qa::hold(clip, 660, 740);
        let Ok(&actor) = bones.get(parent.parent()) else {
            continue;
        };
        let Ok(root) = bones.get(entity) else {
            continue;
        };
        let scale = root.scale.y.max(0.01);
        let height = |local: Vec3| {
            let at = actor.translation + actor.rotation * (local * scale);
            let terrain = valley.point(at.xz()).y;
            paving
                .as_ref()
                .map_or(terrain, |p| p.height(at.xz(), terrain))
        };
        // The ground under the actor, and the relief under each foot against
        // it. A landing must follow the relief before the actor is down.
        let origin = height(Vec3::ZERO);
        let base = ((origin - actor.translation.y) / scale).clamp(-0.22, 0.22);
        let relief = |local: Vec3| ((height(local) - origin) / scale).clamp(-0.22, 0.22);
        let gait = &response.gait;
        let (walking, run) = gait.weights();
        let (air, plant) = (gait.air, gait.plant);
        // Lets go of the ground as fast as the actor leaves it.
        let hold = (1. - air).powi(4);
        let stride = walking * (1. - air);
        let phase = gait.phase + gait.coast;
        let (sin, cos) = phase.sin_cos();
        let sway = (0.025 - 0.012 * run) * sin * stride;
        let twist = -0.105 * cos * stride;
        let yaw = turn(Vec3::Y, twist);
        // Solve in the sagittal plane.
        let legs = [0, 1].map(|i| Leg::new(&rig.sides[i], gait.flight_pose([1., -1.][i])));
        let ankle_at = |leg: &Leg, advance: f32| {
            let hips = rig.hips.model.translation;
            hips + Vec3::X * sway + yaw * (leg.foot + Vec3::Z * advance - hips)
        };
        // Ankle rise, pitch and roll that rest the sole on the relief.
        let footing = |leg: &Leg, advance: f32| {
            let ankle = ankle_at(leg, advance);
            let heel = relief(ankle - yaw * Vec3::Z * 0.08);
            let toe = relief(ankle + yaw * Vec3::Z * 0.16);
            let slope = ((heel - toe) / 0.24).atan().clamp(-0.5, 0.5);
            let cross = yaw * Vec3::X * 0.065;
            let roll = ((relief(ankle + cross) - relief(ankle - cross)) / 0.13)
                .atan()
                .clamp(-0.45, 0.45);
            // A tilted foot holds its ankle higher over the same ground.
            let tilt = Vec3::new(slope.tan(), 1., roll.tan()).length() - 1.;
            let floor = relief(ankle).max((2. * heel + toe) / 3.) + leg.lever * tilt;
            (floor, slope, roll)
        };
        let clear = 0.09 + 0.13 * run;
        let handover = walking * (HANDOVER_M[0] + HANDOVER_M[1] * run);
        let bob = |phase: f32| walking * phase.sin().powi(2) * (0.025 + run * 0.027);
        let dash = gait.dash;
        let crouch = 0.003 + 0.135 * gait.crouch + DASH_DROP_M * dash;
        let rolls = [0, 1].map(|i| {
            let (travel, swing) = gait.foot_path(i, phase, 1. - air);
            let advance = legs[i].advance(travel / scale);
            let (_, slope, roll) = footing(&legs[i], advance);
            if let Some(mut shadow) = rig.sides[i].shadow.and_then(|id| bones.get_mut(id).ok()) {
                let centre = ankle_at(&legs[i], advance) + yaw * Vec3::Z * 0.04;
                let ground = (base + relief(centre)).clamp(-0.22, 0.22);
                let strength = lerp(hold, 1. - air, plant) * (1. - swing);
                shadow.translation = Vec3::new(centre.x, ground + 0.0006 / scale, centre.z);
                shadow.rotation = yaw * pitch(slope) * turn(Vec3::Z, roll);
                shadow.scale = Vec3::new(0.115 * strength, 1., 0.205 * strength);
            }
            roll * (1. - air)
        });
        // The stride on the ground. Lower the shared pelvis enough for both
        // legs to reach. A hard minimum would snap both knees as support
        // changes sides.
        let striding = |phase: f32| {
            let steps = [0, 1].map(|i| {
                let (travel, swing) = gait.foot_path(i, phase, 1.);
                let advance = legs[i].advance(travel / scale);
                let (floor, slope, _) = footing(&legs[i], advance);
                legs[i].step(advance, floor + base * hold + swing * clear, slope, swing)
            });
            let support = soft_min(steps[0].support(), steps[1].support(), handover);
            let pelvis = support - bob(phase) - crouch - 0.56 * squat;
            (steps.map(|step| step.angles(pelvis)), pelvis)
        };
        // Takeoff blends joints, not ankles. A nearly straight knee turns very
        // fast as its ankle starts to rise. The stride runs out
        // along the line of its last frame rather than around its own bends.
        let (mut joints, mut pelvis) = striding(gait.phase);
        let last = TAU * STEP_S * gait.speed / gait.stride_m();
        if last > 1e-4 && gait.coast.abs() > 1e-6 {
            let (before, low) = striding(gait.phase - last);
            let ahead = 1. + gait.coast / last;
            joints = [0, 1].map(|i| lerp3(before[i], joints[i], ahead));
            pelvis = lerp(low, pelvis, ahead);
        }
        joints = [0, 1].map(|i| lerp3(joints[i], legs[i].flight, air));
        let [left, right] = legs.map(|leg| leg.step(0., 0., 0., 0.).support());
        let aloft = left.min(right);
        pelvis = lerp(pelvis, aloft, air);
        // Landing blends ankles, so a sole follows the relief under where it is
        // and not under where the stride would have put it.
        if plant > 1e-4 {
            let weight = 1. - air * (1. - plant);
            let under = base.max(0.) * weight + base.min(0.) * (1. - air);
            let steps = [0, 1].map(|i| {
                let (travel, swing) = gait.foot_path(i, phase, 1. - air);
                let (forward, bent, foot) = legs[i].aloft();
                let advance = lerp(legs[i].advance(travel / scale), forward, air);
                let (floor, slope, _) = footing(&legs[i], advance);
                let lift = swing * clear;
                let rise = floor * weight + under + lift;
                let step = legs[i].step(advance, rise, lerp(slope, foot, air), swing);
                (step, bent * air, lift)
            });
            let support = soft_min(
                steps[0].0.support(),
                steps[1].0.support(),
                handover * (1. - air) + LANDING_HANDOVER_M * air * plant,
            );
            // Bent legs hang above the ground. Lower the body until one meets it.
            let [left, right] = steps.map(|(_, bent, lift)| bent + lift);
            let sink = plant * air * soft_min(left, right, SINK_BLEND_M);
            let low = aloft + (support - aloft - under) * weight + under
                - (bob(phase) + crouch) * (1. - air)
                - 0.56 * squat
                - sink;
            joints = [0, 1].map(|i| {
                let (step, bent, _) = steps[i];
                let rise = step.rise + bent - sink;
                lerp3(joints[i], Step { rise, ..step }.angles(low), plant)
            });
            pelvis = lerp(pelvis, low, plant);
        }
        let social = (PI * gait.social_s / SOCIAL_S).sin().powi(2);
        let reach = if gait.offer { social } else { 0. };
        let nod = 0.21 * social + 0.14 * gait.gather + 0.09 * gait.craft;
        let lean = gait.lean
            + 0.17 * run
            + 0.18 * gait.crouch
            + 0.24 * gait.gather
            + 0.1 * gait.craft
            + 0.12 * gait.blow.weight
            + DASH_LEAN * dash;
        // A smooth union. Switching the largest weight kinks the arms.
        let moving = 1. - (1. - walking) * (1. - gait.air) * (1. - gait.crouch) * (1. - dash);
        // Fades under a landing, a dash or a stride that is still coasting to rest.
        let tea = tea.as_ref().filter(|_| player).and_then(|tea| {
            let weight = tea.weight() * (1. - moving) * (1. - gait.blow.weight);
            (weight > 0.).then_some((weight, rig.tea_arms(tea.lift())?))
        });
        let mut apply = |joint: Joint, delta: Quat, weight: f32| {
            let Ok(mut bone) = bones.get_mut(joint.entity) else {
                return;
            };
            saved
                .0
                .push((joint.entity, bone.rotation, bone.translation));
            bone.rotation = blend(bone.rotation, joint.rotated(delta), weight);
            if joint.entity == rig.hips.entity {
                let offset = Vec3::new(sway, pelvis, 0.);
                let parent = joint.model.compute_affine() * joint.rest.compute_affine().inverse();
                let local = parent.inverse().transform_vector3(offset);
                if local.is_finite() {
                    bone.translation = joint.rest.translation + local;
                }
            }
        };
        apply(rig.hips, turn(Vec3::Y, twist), 1.);
        let torso = moving
            .max(gait.gather)
            .max(gait.craft)
            .max(social)
            .max(gait.blow.weight);
        let chest_share = if rig.chest.is_some() { 0.45 } else { 0. };
        let bend = |weight| {
            turn(Vec3::Z, gait.bank * weight)
                * pitch(lean * weight)
                * turn(Vec3::Y, -twist * 2.1 * weight)
        };
        apply(rig.spine, bend(1. - chest_share), torso);
        if let Some(chest) = rig.chest {
            apply(chest, bend(chest_share), torso);
        }
        apply(
            rig.head,
            pitch(nod - lean * 0.48) * turn(Vec3::Y, twist),
            torso,
        );
        for i in 0..2 {
            let side = rig.sides[i];
            let sign = if i == 0 { 1. } else { -1. };
            // Solved in leg pitch. Apply as turns from the bind pose.
            let ([hip, knee, ankle], [upper, lower]) = (joints[i], legs[i].pitch);
            let (hip, knee, ankle) = (hip - upper, knee + upper - lower, ankle + lower);
            let lift = if i == 0 { high } else { 0. };
            let bend = squat + lift;
            let hip = hip * (1. - bend) - 1.31 * squat - 1.922 * lift;
            apply(
                side.thigh,
                pitch(hip) * turn(Vec3::Z, -sign * 0.103 * squat),
                1.,
            );
            apply(
                side.shin,
                pitch(knee * (1. - bend) + 1.85 * lift) * Quat::from_rotation_x(2.60 * squat),
                1.,
            );
            apply(
                side.foot,
                pitch(ankle * (1. - bend) - 1.29 * squat) * turn(Vec3::Z, rolls[i]),
                1.,
            );
            let swing = sign * cos * (0.31 + 0.38 * run) * stride;
            let action = if i == 1 {
                gait.gather * 0.7 + reach * 0.98
            } else {
                reach * 0.42
            };
            let lift = action + 0.74 * gait.craft;
            let spread = 1.34 - 0.07 * run - 0.53 * gait.air - DASH_ARM_SPREAD * dash;
            let raise = if i == 0 { arm_raise } else { 0. };
            // The right arm strikes. Its weight is separate because the lift
            // passes one radian.
            let blow = if i == 1 { gait.blow } else { default() };
            let arm_weight = moving.max(lift).max(gait.craft).max(raise).max(blow.weight);
            apply(
                side.arm,
                // The arms swing less and trail behind a dash.
                pitch(
                    (swing * (1. - 0.5 * dash) + DASH_ARM_SWEEP * dash) * (1. - blow.weight)
                        - lift
                        - blow.lift
                        - 0.28 * gait.air,
                ) * turn(Vec3::Y, -sign * 1.3 * raise)
                    * turn(Vec3::Z, -sign * spread * (1. - raise)),
                arm_weight,
            );
            apply(
                side.elbow,
                turn(
                    Vec3::Y,
                    -sign
                        * (1.48 * raise
                            + 0.24
                            + 0.85 * run * (1. - 0.7 * dash)
                            + 0.39 * gait.air
                            + 0.43 * gait.craft),
                ),
                arm_weight,
            );
            if let Some((weight, arms)) = tea {
                apply(side.arm, arms[i][0], weight);
                apply(side.elbow, arms[i][1], weight);
            }
        }
        let tea = tea.map(|(weight, arms)| (weight, arms.map(|[_, _, wrist]| wrist)));
        rig.hands.blend_hands(&gait.hands, tea, |id, pose| {
            if let Ok(mut bone) = bones.get_mut(id) {
                saved.0.push((id, bone.rotation, bone.translation));
                bone.rotation = pose(bone.rotation);
            }
        });
    }
}

#[cfg(test)]
pub(crate) fn test_rig(world: &mut World, actor: Entity) -> [Entity; 4] {
    // A minimalist rig with no chest or animation player exercises the
    // unkeyed bones and the optional-chest fallback in the CPU scene.
    let mut joint = |y| {
        let model = Transform::from_xyz(0., y, 0.);
        Joint {
            entity: world.spawn(model).id(),
            model,
            rest: model,
        }
    };
    let skeleton = Skeleton {
        hips: joint(0.85),
        spine: joint(1.),
        chest: None,
        head: joint(1.4),
        hands: default(),
        sides: [0, 1].map(|_| Side {
            thigh: joint(0.83),
            shin: joint(0.47),
            foot: joint(0.1),
            sole_y: 0.,
            shadow: None,
            arm: joint(1.26),
            elbow: joint(1.26),
            wrist: None,
        }),
    };
    let [head, arm, knee] = [
        skeleton.head.entity,
        skeleton.sides[1].arm.entity,
        skeleton.sides[0].shin.entity,
    ];
    let rig = world
        .spawn((
            ChildOf(actor),
            Transform::default(),
            Response::default(),
            skeleton,
        ))
        .id();
    [rig, head, arm, knee]
}

#[cfg(test)]
#[path = "gait_continuity.rs"]
mod gait_continuity;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contact_blob_has_a_darker_core_inside_the_same_feather() {
        let [core, _, _, peak] = contact_tone(Vec3::ZERO);
        let [mid, _, _, soft] = contact_tone(Vec3::X * 0.7);
        assert_eq!((peak, mid), (1., 1.));
        assert!(core < mid && soft < peak);
        assert_eq!(contact_tone(Vec3::X)[3], 0.);
    }

    #[test]
    fn fitted_soles_and_shadows_meet_the_paving() {
        let mut app = App::new();
        let mut paving = crate::scenery::Paving::default();
        let top = 0.019;
        paving.slab(Vec3::new(1., top, 1.), Vec2::splat(2.));
        app.insert_resource(paving)
            .insert_resource(Valley {
                id: crate::REGION,
                ground: crate::HeightMap::new(3, 3, 1.),
                houses: vec![],
            })
            .init_resource::<ClipPose>()
            .add_systems(Update, pose);
        let world = app.world_mut();
        let actor = world.spawn(Transform::from_xyz(1., 0.004, 1.)).id();
        let [root, ..] = test_rig(world, actor);
        let shadows = [0, 1].map(|_| world.spawn(Transform::default()).id());
        let mut rig = world.get_mut::<Skeleton>(root).unwrap();
        for (i, side) in rig.sides.iter_mut().enumerate() {
            side.sole_y = [0.006, -0.003][i];
            side.shin.model.translation.z = 0.035;
            side.shadow = Some(shadows[i]);
        }
        for scale in [0.88, 1., 1.12] {
            app.world_mut().get_mut::<Transform>(root).unwrap().scale = Vec3::splat(scale);
            app.update();
            let world = app.world();
            let rig = world.get::<Skeleton>(root).unwrap();
            let pose = |joint: Joint| *world.get::<Transform>(joint.entity).unwrap();
            for side in rig.sides {
                let hip = pose(side.thigh).rotation;
                let knee = hip * pose(side.shin).rotation;
                let thigh = side.thigh.model.translation;
                let shin = side.shin.model.translation;
                let foot = side.foot.model.translation;
                let ankle = thigh + pose(rig.hips).translation - rig.hips.rest.translation
                    + hip * (shin - thigh)
                    + knee * (foot - shin);
                let sole =
                    ankle + knee * pose(side.foot).rotation * Vec3::Y * (side.sole_y - foot.y);
                assert!((0.004 + scale * sole.y - top).abs() <= 0.002);
                let shadow = world.get::<Transform>(side.shadow.unwrap()).unwrap();
                assert!((0.004 + scale * shadow.translation.y - top).abs() < 0.001);
                assert!(shadow.scale.x > 0.);
            }
        }
    }

    #[test]
    fn stride_phase_survives_speed_changes_and_wraps() {
        let mut gait = Gait {
            phase: TAU - 0.02,
            ..default()
        };
        let mut prev = Vec3::ZERO;
        for speed in [WALK_MPS, RUN_MPS, 0.] {
            for _ in 0..90 {
                let before = gait.phase;
                let v = Vec3::Z * speed;
                gait.advance(v, v - prev, 0., 0., None);
                prev = v;
                let change = (gait.phase - before).rem_euclid(TAU);
                // A stand may move the phase, but only within its half cycle.
                if gait.weights().0 < REST_WEIGHT {
                    assert_eq!((gait.phase / PI) as i32, (before / PI) as i32);
                } else {
                    assert!(change < 0.22, "{before} -> {}", gait.phase);
                }
            }
        }
        assert!(gait.weights().0 < 1e-5);
        assert!((gait.phase % PI - REST_PHASE).abs() < 1e-5);
    }

    #[test]
    fn planted_feet_track_travel_and_switch_sides_half_a_cycle_apart() {
        for speed in [WALK_MPS, RUN_MPS] {
            let mut gait = Gait {
                speed,
                pace: speed,
                phase: TAU * 0.2,
                ..default()
            };
            let (before, lift) = gait.foot_path(0, gait.phase, 1.);
            assert_eq!(lift, 0.);
            assert!(gait.foot_path(1, gait.phase, 1.).1 > 0.8);
            gait.advance(Vec3::Z * speed, Vec3::ZERO, 0., 0., None);
            let (after, lift) = gait.foot_path(0, gait.phase, 1.);
            assert_eq!(lift, 0.);
            assert!((before - after - speed * STEP_S).abs() < 1e-5);
            gait.phase += PI;
            assert!((gait.foot_path(1, gait.phase, 1.).0 - after).abs() < 1e-5);
        }
    }

    #[test]
    fn speed_blends_monotonically_and_turns_decay() {
        let mut gait = Gait::default();
        assert_eq!(gait.weights(), (0., 0.));
        let mut old = (0., 0.);
        for i in 1..=100 {
            gait.speed = RUN_MPS * i as f32 / 100.;
            let (walk, run) = gait.weights();
            assert!(walk >= old.0 && run >= old.1 && run <= walk);
            old = (walk, run);
        }
        assert_eq!(old, (1., 1.));
        let v = Vec3::Z * RUN_MPS;
        gait.advance(v, v, PI / 2., 0., None);
        assert!(gait.bank < 0. && gait.lean > 0.);
        for _ in 0..100 {
            gait.advance(v, Vec3::ZERO, 0., 0., None);
        }
        assert!(gait.bank.abs() + gait.lean.abs() < 1e-5);
    }

    #[test]
    fn takeoff_apex_landing_and_recovery_are_bounded() {
        let mut gait = Gait::default();
        let mut prev = Vec3::ZERO;
        for i in 0..54 {
            let v = Vec3::Y * (4.5 - 0.165 * i as f32);
            gait.advance(
                v,
                v - prev,
                0.,
                0.075 + 0.065 * (i.min(53 - i)) as f32,
                None,
            );
            assert!(gait.flying && gait.air > 0. && gait.crouch == 0.);
            if i == 27 {
                assert!(gait.air > 0.99);
            }
            prev = v;
        }
        gait.advance(Vec3::ZERO, -prev, 0., 0.01, None);
        let first = gait.crouch;
        assert!(!gait.flying && first > 0.);
        // The blend keeps its velocity on contact, so it leaves slowly.
        assert!((0.8..1.).contains(&gait.air));
        for i in 0..120 {
            gait.advance(Vec3::ZERO, Vec3::ZERO, 0., 0.01, None);
            if i == 2 {
                assert!(gait.crouch > first);
            }
            if i == 5 {
                assert!(gait.air < 0.15 && gait.crouch > 0.25, "{gait:?}");
            }
            assert!((0.0..=1.).contains(&gait.crouch));
        }
        assert!(gait.crouch + gait.air < 1e-5);
    }

    #[test]
    fn stance_reaches_both_heights_and_matches_pitch() {
        let step = Step {
            upper: 0.356,
            lower: 0.374,
            forward: 0.24,
            rise: 0.06,
            slope: -0.24,
            swing: 0.,
        };
        let opposite = Step {
            forward: -0.24,
            rise: -0.06,
            ..step
        };
        let pelvis = step.support().min(opposite.support()) - 0.003;
        for leg in [step, opposite] {
            let [hip, knee, foot] = leg.angles(pelvis);
            let offset =
                pitch(hip) * Vec3::NEG_Y * leg.upper + pitch(hip + knee) * Vec3::NEG_Y * leg.lower;
            assert!((offset.z - leg.forward).abs() < 1e-5);
            assert!((offset.y + leg.upper + leg.lower + pelvis - leg.rise).abs() < 1e-5);
            assert!((hip + knee + foot - leg.slope).abs() < 1e-5);
        }
    }

    #[test]
    fn rotated_rest_axes_and_extreme_inputs_stay_normalized() {
        let rest = Transform::from_rotation(Quat::from_rotation_z(PI / 2.));
        let joint = Joint {
            entity: Entity::PLACEHOLDER,
            rest,
            model: rest,
        };
        for angle in [f32::NAN, f32::INFINITY, -1e20, 1e20, PI / 2.] {
            let r = joint.rotated(pitch(angle));
            assert!(r.is_normalized() && r.angle_between(rest.rotation) <= 2.2001);
            assert!((r * Vec3::X).abs_diff_eq(pitch(angle) * Vec3::Y, 1e-5));
        }
    }
}
