//! Cosmetic response on the VRM child. Actor poses are read-only in both modes.
#[cfg(test)]
mod bench;
pub(crate) mod bind;
pub(crate) mod ccd;
mod clock;
mod cloth;
mod contact;
mod corrective;
mod kawaii;
mod region;
pub(crate) mod render;
pub(crate) mod soft_tissue;
pub(crate) mod spring;
mod threadfit;
use crate::{atmosphere::EnvironmentWind, live, online::Snapshot, silk::Aster};
use bevy::{app::AnimationSystems, ecs::reflect::ReflectComponent, math::Affine3A, prelude::*};
use bevy_vrm1::prelude::{
    ChestBoneEntity, RestTransform, SpringJointProps, SpringRoot, VrmSystemSets,
};
use elnath_sim::{ActionKind, ActorAction, DODGE_TICKS, combat::CombatActionState};

pub(crate) const STEP_S: f32 = 1. / elnath_core::TICKS_PER_SECOND as f32;
const MAX_OFFSET_M: f32 = 0.035;
const MAX_WIND_MPS: f32 = 0.65;
/// Stock springs read wind as gravity power. A gale adds about a quarter of a
/// unit, well under the 0.65 a sprint can.
const STOCK_WIND: f32 = 0.025;
/// Curb and step height tolerance (m) kept grounded before airborne dynamics.
/// Exceeds `street::CURB_HEIGHT_M` (0.045 m) plus road crown and capsule skin
/// while staying below tick-1 jump clearance (0.075 m) and real drops (>= 0.08 m).
const CURB_STEP_TOLERANCE_M: f32 = 0.06;
/// Minimum vertical speed (m/s) for a true jump takeoff or hard landing kick.
/// Stepping over a 0.045 m curb in one 60 Hz tick yields ~2.7 m/s, whereas real
/// jumps launch at 4.5 m/s.
const TAKEOFF_SPEED_MPS: f32 = 3.0;

fn ground_height(valley: &crate::Valley, paving: Option<&crate::scenery::Paving>, xz: Vec2) -> f32 {
    let terrain = valley.point(xz).y;
    paving.map_or(terrain, |p| p.height(xz, terrain))
}

#[derive(Resource, Default, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Mode {
    #[default]
    Stock,
    Xpbd,
}

pub fn register(app: &mut App) {
    crate::locomotion::register(app);
    if app.world().get_resource::<Mode>() == Some(&Mode::Xpbd) {
        spring::register(app);
        render::register(app);
    }
    soft_tissue::register(app);
    if app.world().contains_resource::<Snapshot>() {
        app.add_systems(Update, replicated);
    } else {
        app.add_systems(FixedUpdate, solo.after(live::advance));
    }
    app.register_required_components::<SpringRoot, LocalSleep>();
    app.init_resource::<Borrowed>()
        .add_systems(
            PostUpdate,
            breathe
                .after(AnimationSystems)
                .before(TransformSystems::Propagate),
        )
        .add_systems(
            PostUpdate,
            load.after(VrmSystemSets::PropagateAfterExpressions)
                .before(VrmSystemSets::SpringBone),
        )
        .add_systems(PostUpdate, restore.after(VrmSystemSets::SpringBone));
}

/// What one packet shows of an actor's fight.
#[derive(Clone, Copy, Default)]
struct Shown {
    posture: CombatActionState,
    /// The public `seq` of the dodge under way.
    dodge: Option<u8>,
}

impl Shown {
    /// `own` is the private fighter action, which alone knows where a guard
    /// faces. Other players have only the public one, and guard ahead.
    fn of(public: ActorAction, own: Option<CombatActionState>) -> Self {
        use ActionKind::*;
        let posture = own.unwrap_or(match public.kind {
            Neutral | Dodge | Flinch => CombatActionState::Neutral,
            Startup(_) => CombatActionState::Startup,
            Active(_) => CombatActionState::Active,
            Recovery => CombatActionState::Recovery { punishable: true },
            Guard => CombatActionState::Guard {
                facing: [0; 2],
                guard_ticks: 0,
            },
            GuardBroken => CombatActionState::GuardBroken { remaining_ticks: 0 },
            Staggered => CombatActionState::Staggered { remaining_ticks: 0 },
        });
        Self {
            posture: flinching(posture, public.kind == Flinch),
            dodge: (public.kind == Dodge).then_some(public.seq),
        }
    }
}

/// A flinch recoils as a stagger does. It is not a fighter action of its own.
fn flinching(action: CombatActionState, flinch: bool) -> CombatActionState {
    if flinch {
        CombatActionState::Staggered { remaining_ticks: 0 }
    } else {
        action
    }
}

#[derive(Component, Default)]
pub(crate) struct Response {
    pub(crate) gait: crate::locomotion::Gait,
    last_packet: Option<(u64, Vec3, Shown)>,
    /// Ticks left of a replicated dodge's burst. Packets carry no countdown.
    burst_ticks: u16,
    forward: Option<Vec3>,
    velocity: Vec3,
    offset: Vec3,
    rate: Vec3,
}

impl Response {
    // One bounded step per pose tick. Signed yaw pulls trailing attachments
    // sideways. A change in vertical speed drives takeoff and impact once.
    #[cfg(test)]
    fn step(&mut self, velocity: Vec3, forward: Vec3) {
        self.sample(velocity, forward, 0., None);
    }

    fn sample(
        &mut self,
        velocity: Vec3,
        forward: Vec3,
        clearance_m: f32,
        work: Option<elnath_sim::Task>,
    ) {
        if !velocity.is_finite() || !forward.is_finite() || velocity.abs().max_element() > 25. {
            *self = Self::default();
            return;
        }
        let forward = forward.normalize_or_zero();
        let prev = self.forward.replace(forward).unwrap_or(forward);
        let yaw = prev.cross(forward).y.atan2(prev.dot(forward));
        let dv = velocity - self.velocity;
        let was_flying = self.gait.footfall().0;
        let effective_clearance_m = if !was_flying
            && clearance_m <= CURB_STEP_TOLERANCE_M
            && velocity.y <= TAKEOFF_SPEED_MPS
        {
            0.
        } else {
            clearance_m
        };
        let takeoff = self.velocity.y < 1. && velocity.y > TAKEOFF_SPEED_MPS;
        let landing = (was_flying || self.velocity.y < -TAKEOFF_SPEED_MPS)
            && self.velocity.y < -1.
            && velocity.y > -0.8;
        self.gait
            .advance(velocity, dv, yaw, effective_clearance_m, work);
        self.velocity = velocity;
        // Integrating the acceleration over this tick gives delta-v.
        let kick = if landing {
            0.23
        } else if takeoff {
            0.13
        } else {
            0.055
        };
        self.rate -= dv * Vec3::new(0.065, kick, 0.065);
        self.rate += Vec3::Y.cross(forward) * (yaw.clamp(-1.6, 1.6) * 0.17);
        // Semi-implicit Euler, unit mass, natural frequency 21 rad/s.
        self.rate += (-441. * self.offset - 23. * self.rate) * STEP_S;
        self.rate = self.rate.clamp_length_max(1.5);
        self.offset = (self.offset + self.rate * STEP_S).clamp_length_max(MAX_OFFSET_M);
    }

    pub(crate) fn wind(&self) -> Vec3 {
        (self.offset * 16. - self.velocity * 0.055).clamp_length_max(MAX_WIND_MPS)
    }

    fn chest_scale(&self, phase: f32) -> Vec3 {
        let breath = phase.sin() * 0.006;
        let compression = (-self.offset.y * 0.85).clamp(-0.012, 0.025);
        let width = 1. + compression * 0.5;
        Vec3::new(
            width + breath * 0.5,
            1. - compression + breath,
            width + breath * 1.6,
        )
    }
}

pub(crate) fn solo(
    valley: Res<crate::Valley>,
    paving: Option<Res<crate::scenery::Paving>>,
    journal: Res<live::RegionJournal>,
    bout: Option<Res<crate::practice::Bout>>,
    poses: Query<(&live::Motion, &Transform, Has<crate::Player>)>,
    mut rigs: Query<(&ChildOf, &mut Response)>,
) {
    for (actor, mut response) in &mut rigs {
        if let Ok((pose, transform, player)) = poses.get(actor.parent()) {
            let dodge = journal.sim().dodge(0).filter(|_| player);
            response.gait.dodging = dodge.is_some();
            response.gait.dashing = dodge.is_some_and(|dodge| dodge.motion_ticks() > 0);
            response.gait.blow = bout
                .as_ref()
                .filter(|_| player)
                .map_or_else(default, |bout| bout.blow());
            if player {
                response.gait.combat_tick(
                    (journal.sim().fighter(0))
                        .map_or_else(default, |f| flinching(f.action, f.flinch_ticks > 0)),
                );
            }
            let ground_y = ground_height(&valley, paving.as_deref(), pose.current.xz());
            response.sample(
                (pose.current - pose.previous) / STEP_S,
                pose.facing.unwrap_or(transform.rotation) * Vec3::Z,
                pose.current.y - ground_y,
                journal
                    .sim()
                    .task(0)
                    .filter(|_| player)
                    .map(|(task, _)| task),
            );
        }
    }
}

pub(crate) fn replicated(
    snapshot: Res<Snapshot>,
    valley: Res<crate::Valley>,
    paving: Option<Res<crate::scenery::Paving>>,
    poses: Query<(&Transform, Option<&elnath_net::Who>)>,
    mut rigs: Query<(&ChildOf, &mut Response)>,
) {
    for (actor, mut response) in &mut rigs {
        let Ok((pose, who)) = poses.get(actor.parent()) else {
            continue;
        };
        // Packet time must be paired with packet positions, even while the
        // renderer is interpolating a remote rig or predicting our own.
        let at = who
            .and_then(|id| snapshot.poses.get(id))
            .copied()
            .unwrap_or(snapshot.me);
        let position = live::Motion::feet(at);
        let shown = match who {
            None => Shown::of(snapshot.action, Some(snapshot.owner.mastery.fighter.action)),
            // Residents and wildlife have no public action.
            Some(who) => Shown::of(snapshot.actions.get(who).copied().unwrap_or_default(), None),
        };
        let packet = (snapshot.tick, position, shown);
        let Some((tick, old, previous)) = response.last_packet else {
            response.last_packet = Some(packet);
            continue;
        };
        if snapshot.tick == tick {
            continue;
        }
        response.last_packet = Some(packet);
        // A seek or long gap starts a fresh history.
        let ticks = snapshot.tick.saturating_sub(tick);
        if snapshot.tick < tick || ticks > clock::MAX_PACKET_GAP_TICKS {
            *response = Response {
                last_packet: response.last_packet,
                ..default()
            };
        } else {
            let velocity = (position - old) / (ticks as f32 * STEP_S);
            let work = snapshot
                .owner
                .task
                .filter(|_| who.is_none())
                .map(|(task, _)| task);
            for i in 1..=ticks {
                // Hold the last known phase through missing ticks. The new
                // view only describes the actor on the arrival tick.
                let now = if i == ticks { shown } else { previous };
                response.burst_ticks = match now.dodge {
                    None => 0,
                    // One already under way at first sight keeps its recovery
                    // stance: how far along it is, no packet says.
                    seq if seq == previous.dodge => response.burst_ticks.saturating_sub(1),
                    Some(_) => DODGE_TICKS.into(),
                };
                response.gait.dodging = now.dodge.is_some();
                response.gait.dashing = response.burst_ticks > 0;
                response.gait.combat_tick(now.posture);
                let at = old.lerp(position, i as f32 / ticks as f32);
                let ground_y = ground_height(&valley, paving.as_deref(), at.xz());
                response.sample(velocity, pose.rotation * Vec3::Z, at.y - ground_y, work);
            }
        }
    }
}

type AnimatedChest<'w, 's> = Query<
    'w,
    's,
    (
        &'static Response,
        &'static ChestBoneEntity,
        Option<&'static crate::avatar::Timing>,
        Option<&'static render::Skin>,
    ),
    With<Aster>,
>;

// Only Aster guarantees the chest axes and a rotation-only clip.
pub(super) fn breathe(
    time: Res<Time>,
    rigs: AnimatedChest,
    mut bones: Query<(&RestTransform, &mut Transform)>,
) {
    for (response, chest, timing, skin) in &rigs {
        if let Ok((rest, mut bone)) = bones.get_mut(chest.0) {
            if skin.is_some_and(|s| s.healthy) {
                bone.scale = rest.0.scale;
                continue;
            }
            let phase = time.elapsed_secs_wrapped() * 1.65
                + timing.copied().unwrap_or_default().phase_rad();
            bone.scale = rest.0.scale * response.chest_scale(phase);
        }
    }
}

/// How long a chain and everything it reads must keep still before it sleeps.
pub(super) const SETTLE_S: f32 = 0.25;
/// Wind drift that wakes a chain, in units of VRM gravity power. It turns the
/// softest shipped joint about as far as [`cloth::STILL_TURN_RAD`].
const STILL_WIND: f32 = 0.002;
/// Time constant of the ease from the last solved pose into the held one.
pub(super) const HOLD_EASE_S: f32 = 0.3;
/// Extra stiffness a chain returns from a hold with. The solver drags in world
/// space, so a chain let go at rest on a running avatar would snap back.
const RETURN_STIFFNESS: f32 = 160.;
/// Time constant of the fade back to the authored stiffness.
const RETURN_EASE_S: f32 = 0.4;
/// The fade is over once this little is left. The softest joint has 0.4.
const RETURN_DONE: f32 = 0.004;
/// A joint this close to its held pose has arrived.
pub(super) const HELD_RAD: f32 = 0.001;
/// The plugin keeps its tail history private, but registers it for reflection.
const JOINT_STATE: &str = "bevy_vrm1::vrm::spring_bone::SpringJointState";

/// Lets a chain skip the plugin's solver. It sleeps once nothing the solver
/// reads has moved for a while. Far from every camera it holds its authored
/// rest pose instead. Every buffer is reused.
#[derive(Component, Default)]
struct LocalSleep {
    /// The avatar that carries the chain.
    rig: Option<Entity>,
    /// The chain's joints while the solver must not see them.
    parked: Vec<Entity>,
    /// Head parent, colliders and centre when the quiet window opened. Only
    /// the head parent until it stops moving.
    poses: Vec<Affine3A>,
    /// Joint rotations at the same moment.
    bones: Vec<Quat>,
    wind: Vec3,
    open: bool,
    quiet_s: f32,
    far: bool,
    /// Every joint has reached its held pose.
    held: bool,
    /// What is left of [`RETURN_STIFFNESS`].
    returning: f32,
}

impl LocalSleep {
    fn asleep(&self) -> bool {
        self.quiet_s >= SETTLE_S
    }

    fn wake(&mut self) {
        self.poses.clear();
        self.open = false;
        self.quiet_s = 0.;
        self.held = false;
    }

    /// Advance the quiet window. Everything is compared with the moment it
    /// opened, so a slow creep adds up and still wakes the chain.
    fn watch(
        &mut self,
        dt_s: f32,
        wind: Vec3,
        mut poses: impl Iterator<Item = Affine3A> + Clone,
        mut bones: impl Iterator<Item = Quat> + Clone,
    ) {
        let parent = poses.next().unwrap_or_default();
        let stopped = self
            .poses
            .first()
            .is_some_and(|p| kawaii::still(p, &parent));
        if stopped
            && self.open
            && self.wind.distance_squared(wind) <= STILL_WIND * STILL_WIND
            && self.poses[1..]
                .iter()
                .zip(poses.clone())
                .all(|(from, to)| kawaii::still(from, &to))
            // Nothing turns the joints of a sleeping chain.
            && (self.asleep()
                || self
                    .bones
                    .iter()
                    .zip(bones.clone())
                    .all(|(&from, to)| kawaii::turned(from, to) <= cloth::STILL_TURN_RAD))
        {
            self.quiet_s += dt_s;
            return;
        }
        self.wake();
        self.poses.push(parent);
        // A moving avatar pays for one comparison per chain, not a snapshot.
        if stopped {
            self.poses.extend(&mut poses);
            self.bones.clear();
            self.bones.extend(&mut bones);
            self.wind = wind;
            self.open = true;
        }
    }
}

// bevy_vrm1 integrates gravity_dir * gravity_power as world-space external
// velocity. Lend it wind, and extra stiffness after a hold, for one solve. The
// authored props come back right after it.
#[derive(Resource, Default)]
struct Borrowed(Vec<(Entity, SpringJointProps)>);

pub(super) type Eyes<'w, 's> =
    Query<'w, 's, (&'static Camera, &'static GlobalTransform), With<Camera3d>>;
type Joints<'w, 's> = Query<
    'w,
    's,
    (
        &'static mut SpringJointProps,
        Option<&'static mut Transform>,
        Option<&'static RestTransform>,
    ),
    Without<spring::Managed>,
>;

/// Captures always measure the full solver.
#[derive(bevy::ecs::system::SystemParam)]
pub(super) struct Captures<'w> {
    motion: Option<Res<'w, crate::motion_qa::Run>>,
    render: Option<Res<'w, crate::render_qa::Run>>,
    skin: Option<Res<'w, render::Metrics>>,
}

impl Captures<'_> {
    pub(super) fn running(&self) -> bool {
        self.motion.is_some() || self.render.is_some() || self.skin.is_some()
    }
}

/// Give each chain its wind, or park it so the solver skips it. The swaps
/// here and in [`restore`] bypass change detection, so a change flag always
/// means somebody else edited the chain.
#[expect(clippy::too_many_arguments, reason = "one system, disjoint queries")]
fn load(
    mut commands: Commands,
    time: Res<Time>,
    air: Option<Res<EnvironmentWind>>,
    captures: Captures,
    eyes: Eyes,
    parents: Query<&ChildOf>,
    rigs: Query<&Response>,
    globals: Query<&GlobalTransform>,
    mut chains: Query<(Entity, &mut SpringRoot, &mut LocalSleep)>,
    mut props: ParamSet<(Query<(), Changed<SpringJointProps>>, Joints)>,
    mut saved: ResMut<Borrowed>,
) {
    let air = air.map_or(Vec3::ZERO, |w| w.velocity * STOCK_WIND);
    let dt_s = time.delta_secs();
    let edited = !props.p0().is_empty();
    let mut joints = props.p1();
    let capturing = captures.running();
    let pose = |e: Entity| globals.get(e).map_or(Affine3A::IDENTITY, |g| g.affine());
    for (head, mut root, mut sleep) in &mut chains {
        let sleep = &mut *sleep;
        // A new or replaced chain comes with fresh tails.
        if root.is_changed() {
            sleep.rig = None;
            sleep.far = false;
            sleep.returning = 0.;
            sleep.wake();
        }
        let root = root.bypass_change_detection();
        if !sleep.rig.is_some_and(|rig| rigs.contains(rig)) {
            sleep.rig = parents.iter_ancestors(head).find(|&e| rigs.contains(e));
        }
        let Some((rig, response)) = sleep.rig.and_then(|e| Some((e, rigs.get(e).ok()?))) else {
            continue;
        };

        let distance_m = globals.get(rig).ok().and_then(|at| {
            eyes.iter()
                .filter(|(camera, _)| camera.is_active && !capturing)
                .map(|(_, eye)| eye.translation().distance(at.translation()))
                .min_by(f32::total_cmp)
        });
        let far = cloth::holds(sleep.far, distance_m);
        if far != sleep.far {
            sleep.far = far;
            sleep.wake();
            if !far {
                sleep.returning = RETURN_STIFFNESS;
                commands.queue(move |world: &mut World| reseed(world, head));
            }
        }
        if far {
            if !sleep.held {
                sleep.held = true;
                let ease = 1. - (-dt_s / HOLD_EASE_S).exp();
                for &joint in &root.joints.0 {
                    let Ok((_, Some(mut bone), Some(rest))) = joints.get_mut(joint) else {
                        continue;
                    };
                    let rest = rest.0.rotation;
                    if kawaii::turned(bone.rotation, rest) > HELD_RAD {
                        bone.rotation = bone.rotation.slerp(rest, ease);
                        sleep.held = false;
                    } else {
                        bone.rotation = rest;
                    }
                }
            }
            sleep.parked = std::mem::take(&mut root.joints.0);
            continue;
        }

        let wind = response.wind() + air;
        if sleep.returning > 0. {
            sleep.returning *= (-dt_s / RETURN_EASE_S).exp();
            if sleep.returning < RETURN_DONE {
                sleep.returning = 0.;
            }
        }
        if edited || sleep.returning > 0. {
            sleep.wake();
        }
        sleep.watch(
            dt_s,
            wind,
            parents
                .get(head)
                .into_iter()
                .map(ChildOf::parent)
                .chain(root.colliders.0.iter().map(|c| c.0))
                .chain(root.center_node.0)
                .map(pose),
            root.joints.0.iter().map(|&joint| {
                joints
                    .get(joint)
                    .ok()
                    .and_then(|(_, bone, _)| bone)
                    .map_or(Quat::IDENTITY, |bone| bone.rotation)
            }),
        );
        if sleep.asleep() {
            sleep.parked = std::mem::take(&mut root.joints.0);
            continue;
        }
        if wind.length_squared() < 1e-10 && sleep.returning == 0. {
            continue;
        }
        for &joint in &root.joints.0 {
            let Ok((mut props, ..)) = joints.get_mut(joint) else {
                continue;
            };
            let props = props.bypass_change_detection();
            saved.0.push((joint, *props));
            let force = props.gravity_dir * props.gravity_power + wind;
            props.gravity_dir = force.normalize_or_zero();
            props.gravity_power = force.length();
            props.stiffness += sleep.returning;
        }
    }
}

/// Start a chain at rest in its current pose. The tails it kept through a
/// hold are wherever the avatar was when the hold began.
fn reseed(world: &mut World, head: Entity) {
    let Some(root) = world.get::<SpringRoot>(head).cloned() else {
        return;
    };
    let Some(registry) = world.get_resource::<AppTypeRegistry>().cloned() else {
        return;
    };
    let registry = registry.read();
    let Some(state) = registry
        .get_with_type_path(JOINT_STATE)
        .and_then(|kind| kind.data::<ReflectComponent>())
    else {
        return;
    };
    let centre = root
        .center_node
        .0
        .and_then(|e| world.get::<GlobalTransform>(e))
        .map(|g| g.affine().inverse());
    for pair in root.joints.0.windows(2) {
        let Some(tail) = world.get::<GlobalTransform>(pair[1]) else {
            continue;
        };
        let mut tail = tail.translation();
        if let Some(centre) = centre {
            tail = centre.transform_point3(tail);
        }
        let Ok(joint) = world.get_entity_mut(pair[0]) else {
            continue;
        };
        if let Some(mut state) = state.reflect_mut(joint)
            && let Ok(state) = state.reflect_mut().as_struct()
        {
            for field in ["prev_tail", "current_tail"] {
                if let Some(field) = state.field_mut(field) {
                    field.apply(&tail);
                }
            }
        }
    }
}

fn restore(
    mut chains: Query<(&mut SpringRoot, &mut LocalSleep)>,
    mut joints: Query<&mut SpringJointProps>,
    mut saved: ResMut<Borrowed>,
) {
    for (mut root, mut sleep) in &mut chains {
        if !sleep.parked.is_empty() {
            root.bypass_change_detection().joints.0 = std::mem::take(&mut sleep.parked);
        }
    }
    // Backwards, so a joint listed twice ends on its authored value.
    for (joint, authored) in saved.0.drain(..).rev() {
        if let Ok(mut props) = joints.get_mut(joint) {
            *props.bypass_change_detection() = authored;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn takeoff_landing_turn_and_rest() {
        let mut r = Response::default();
        r.step(Vec3::Y * 4.5, Vec3::Z);
        assert!(r.wind().y < -0.2);
        for i in 1..=54 {
            r.step(Vec3::Y * (4.5 - i as f32 * 0.165), Vec3::Z);
        }
        let before = r.offset.y;
        r.step(Vec3::ZERO, Vec3::Z);
        assert!(r.offset.y < before && r.chest_scale(0.).y < 0.995);
        r.step(Vec3::ZERO, Vec3::X);
        assert!(r.wind().z < -0.02);
        for _ in 0..120 {
            r.step(Vec3::ZERO, Vec3::X);
        }
        assert!(r.wind().length() < 1e-6 && r.rate.length() < 1e-6);
        assert!(r.chest_scale(0.).abs_diff_eq(Vec3::ONE, 1e-6));
        assert!(r.chest_scale(1.).z > 1.);
    }

    #[test]
    fn violent_reversals_teleports_and_nonfinite_samples_are_bounded() {
        let mut r = Response::default();
        for i in 0..10_000 {
            let sign = if i % 2 == 0 { 1. } else { -1. };
            r.step(Vec3::splat(24. * sign), Vec3::Z * sign);
            assert!(r.wind().length() <= MAX_WIND_MPS + 1e-6);
            assert!(r.offset.length() <= MAX_OFFSET_M + 1e-6);
            assert!(r.chest_scale(i as f32).abs_diff_eq(Vec3::ONE, 0.04));
        }
        for bad in [f32::MAX, f32::INFINITY, f32::NAN] {
            r.step(Vec3::splat(bad), Vec3::Z);
            assert_eq!(r.wind(), Vec3::ZERO);
        }
    }

    fn spawn_chain(app: &mut App, rig: Entity, props: SpringJointProps) -> Entity {
        let world = app.world_mut();
        let joint = world.spawn((ChildOf(rig), props)).id();
        let mut chain = SpringRoot::default();
        chain.joints.0.push(joint);
        world.entity_mut(joint).insert(chain);
        joint
    }

    #[test]
    fn spring_solver_sees_wind_then_recovers_authored_gravity() {
        let mut app = App::new();
        app.init_resource::<Time>();
        register(&mut app);
        let mut r = Response::default();
        r.step(Vec3::X * 4., Vec3::X);
        let root = app.world_mut().spawn(r).id();
        let props = SpringJointProps {
            gravity_dir: Vec3::NEG_Y,
            gravity_power: 0.1,
            stiffness: 3.,
            drag_force: 0.53,
            ..default()
        };
        let joint = spawn_chain(&mut app, root, props);
        app.add_systems(
            PostUpdate,
            (|joint: Single<&SpringJointProps>| {
                let force = joint.gravity_dir * joint.gravity_power;
                assert!(force.x < -0.2 && (force.y + 0.1).abs() < 1e-6);
            })
            .in_set(VrmSystemSets::SpringBone),
        );
        for _ in 0..2 {
            app.update();
            assert_eq!(app.world().get::<SpringJointProps>(joint), Some(&props));
        }
    }

    #[test]
    fn stock_springs_feel_the_environment_wind_and_recover() {
        #[derive(Resource, Default)]
        struct Force(Vec3);

        let mut app = App::new();
        app.init_resource::<Time>().init_resource::<Force>();
        register(&mut app);
        let root = app.world_mut().spawn(Response::default()).id();
        let props = SpringJointProps {
            gravity_dir: Vec3::NEG_Y,
            gravity_power: 0.1,
            ..default()
        };
        let joint = spawn_chain(&mut app, root, props);
        app.add_systems(
            PostUpdate,
            (|joint: Single<&SpringJointProps>, mut force: ResMut<Force>| {
                force.0 = joint.gravity_dir * joint.gravity_power;
            })
            .in_set(VrmSystemSets::SpringBone),
        );
        app.update();
        assert_eq!(app.world().resource::<Force>().0, Vec3::NEG_Y * 0.1);
        for speed in [1.2, crate::atmosphere::MAX_WIND_MPS] {
            app.insert_resource(EnvironmentWind {
                velocity: Vec3::X * speed,
                ..default()
            });
            app.update();
            let push = app.world().resource::<Force>().0 + Vec3::Y * 0.1;
            assert!(push.abs_diff_eq(Vec3::X * speed * STOCK_WIND, 1e-6));
            assert!(push.length() < MAX_WIND_MPS);
            assert_eq!(app.world().get::<SpringJointProps>(joint), Some(&props));
        }
    }

    fn sleeping(rig: &mut bench::Rig) -> usize {
        let mut chains = rig.app.world_mut().query::<&LocalSleep>();
        let count = |s: &&LocalSleep| s.asleep();
        chains.iter(rig.app.world()).filter(count).count()
    }

    fn bones(rig: &bench::Rig) -> Vec<Quat> {
        let world = rig.app.world();
        let bone = |&e: &Entity| world.get::<Transform>(e).unwrap().rotation;
        rig.joints.iter().map(bone).collect()
    }

    fn largest_turn(a: &[Quat], b: &[Quat]) -> f32 {
        a.iter()
            .zip(b)
            .map(|(&a, &b)| kawaii::turned(a, b))
            .fold(0., f32::max)
    }

    /// The same avatar with its chains kept awake.
    fn tick_awake(rig: &mut bench::Rig) {
        let mut chains = rig.app.world_mut().query::<&mut LocalSleep>();
        for mut sleep in chains.iter_mut(rig.app.world_mut()) {
            sleep.wake();
        }
        rig.tick();
    }

    fn air(rig: &mut bench::Rig, x_mps: f32) {
        rig.app.insert_resource(EnvironmentWind {
            velocity: Vec3::X * x_mps,
            ..default()
        });
    }

    #[test]
    fn resting_chains_sleep_without_drift() {
        const MAX_ERROR_RAD: f32 = 0.01;
        let (mut rig, mut awake) = (bench::Rig::yura(), bench::Rig::yura());
        assert_eq!(rig.chains.len(), 23);
        let authored: Vec<_> = rig.chains.iter().map(|&e| chain(&rig, e)).collect();
        for _ in 0..600 {
            rig.tick();
            tick_awake(&mut awake);
        }
        assert_eq!((sleeping(&mut rig), sleeping(&mut awake)), (23, 0));
        let rest = bones(&rig);
        for _ in 0..1200 {
            rig.tick();
            tick_awake(&mut awake);
            assert_eq!(bones(&rig), rest);
        }
        let error = largest_turn(&rest, &bones(&awake));
        println!("asleep against awake: {error} rad");
        assert!(error < MAX_ERROR_RAD);
        // Nobody outside the solve ever sees a parked chain.
        for (&e, authored) in rig.chains.iter().zip(&authored) {
            assert_eq!(&chain(&rig, e), authored);
        }
    }

    fn chain(rig: &bench::Rig, head: Entity) -> SpringRoot {
        rig.app.world().get::<SpringRoot>(head).unwrap().clone()
    }

    #[test]
    fn motion_and_wind_wake_every_chain_on_the_same_tick_without_a_jump() {
        // Largest joint difference from an avatar that never slept.
        const MAX_JUMP_RAD: f32 = 0.01;
        type Stir = fn(&mut bench::Rig, u32);
        let shove: Stir = |rig, i| {
            let mut root = rig.app.world_mut().get_mut::<Transform>(rig.root).unwrap();
            root.translation.x = 0.01 * (i + 1) as f32;
        };
        let turn: Stir = |rig, i| {
            let mut root = rig.app.world_mut().get_mut::<Transform>(rig.root).unwrap();
            root.rotation = Quat::from_rotation_y(0.02 * (i + 1) as f32);
        };
        let gust: Stir = |rig, _| air(rig, 6.5);
        // Too slow for any one tick to matter, so it has to add up.
        let creep: Stir = |rig, i| air(rig, 0.002 * i as f32);
        for (name, stir, at_once) in [
            ("shove", shove, true),
            ("turn", turn, true),
            ("gust", gust, true),
            ("creep", creep, false),
        ] {
            let (mut rig, mut awake) = (bench::Rig::yura(), bench::Rig::yura());
            for _ in 0..600 {
                rig.tick();
                tick_awake(&mut awake);
            }
            assert_eq!(sleeping(&mut rig), 23);
            let (mut worst, mut stirred) = (0_f32, false);
            for i in 0..120 {
                stir(&mut rig, i);
                stir(&mut awake, i);
                rig.tick();
                tick_awake(&mut awake);
                stirred |= sleeping(&mut rig) == 0;
                assert!(i > 0 || stirred == at_once, "{name}");
                worst = worst.max(largest_turn(&bones(&rig), &bones(&awake)));
            }
            println!("{name}: {worst} rad from the avatar that never slept");
            assert!(stirred && worst < MAX_JUMP_RAD, "{name} {worst}");
        }
    }

    #[test]
    fn editing_a_joint_wakes_its_chain() {
        let mut rig = bench::Rig::yura();
        for _ in 0..600 {
            rig.tick();
        }
        assert_eq!(sleeping(&mut rig), 23);
        let joint = rig.joints[0];
        let mut props = rig.app.world_mut().get_mut(joint).unwrap();
        SpringJointProps::clone_from(&mut props, &SpringJointProps::default());
        rig.tick();
        assert_eq!(sleeping(&mut rig), 0);
    }

    #[test]
    fn far_chains_hold_the_rest_pose_and_return_without_a_jump() {
        const FRAMES: u32 = 600;
        // Four degrees in one tick, at ten metres or more.
        const MAX_TURN_RAD: f32 = 0.07;
        let mut rig = bench::Rig::yura();
        // The most a joint turns in one tick of an ordinary run.
        let mut stride = 0_f32;
        let mut last = bones(&rig);
        for i in 0..FRAMES {
            rig.run(i);
            rig.tick();
            let now = bones(&rig);
            if i > 120 {
                stride = stride.max(largest_turn(&last, &now));
            }
            last = now;
        }
        let world = rig.app.world_mut();
        let eye = world
            .spawn((Camera3d::default(), Transform::default()))
            .id();
        let look = |rig: &mut bench::Rig, x: f32| {
            let mut eye = rig.app.world_mut().get_mut::<Transform>(eye).unwrap();
            eye.translation = Vec3::X * x;
        };
        look(&mut rig, 60.);
        let mut ease = 0_f32;
        for i in FRAMES..FRAMES * 2 {
            rig.run(i);
            rig.tick();
            let now = bones(&rig);
            ease = ease.max(largest_turn(&last, &now));
            last = now;
        }
        let rest: Vec<_> = rig
            .joints
            .iter()
            .map(|&e| rig.app.world().get::<RestTransform>(e).unwrap().0.rotation)
            .collect();
        // Ten more seconds of running moves nothing.
        for i in FRAMES * 2..FRAMES * 3 {
            rig.run(i);
            rig.tick();
            assert_eq!(bones(&rig), rest);
        }
        look(&mut rig, 0.);
        let mut back = 0_f32;
        for i in FRAMES * 3..FRAMES * 4 {
            rig.run(i);
            rig.tick();
            let now = bones(&rig);
            back = back.max(largest_turn(&last, &now));
            last = now;
        }
        println!("largest turn per tick, rad: run {stride}, into hold {ease}, back {back}");
        assert!(last != rest);
        assert!(ease < MAX_TURN_RAD && back < MAX_TURN_RAD);
    }

    #[test]
    fn captures_never_hold_a_far_chain() {
        let mut rig = bench::Rig::yura();
        rig.app.init_resource::<render::Metrics>();
        rig.app
            .world_mut()
            .spawn((Camera3d::default(), Transform::from_xyz(60., 0., 0.)));
        for i in 0..60 {
            rig.run(i);
            rig.tick();
        }
        let mut chains = rig.app.world_mut().query::<&LocalSleep>();
        assert!(chains.iter(rig.app.world()).all(|s| !s.far));
    }

    #[test]
    fn sleep_and_hold_replay_bit_for_bit() {
        let play = || {
            let mut rig = bench::Rig::yura();
            let mut seen = Vec::new();
            for i in 0..900 {
                if (300..420).contains(&i) {
                    rig.run(i);
                }
                if i == 700 {
                    air(&mut rig, 4.);
                }
                rig.tick();
                seen.extend(
                    bones(&rig)
                        .into_iter()
                        .map(|q| q.to_array().map(f32::to_bits)),
                );
            }
            seen
        };
        assert_eq!(play(), play());
    }

    #[test]
    fn spring_ticks_never_allocate_once_warm() {
        let mut rig = bench::Rig::yura();
        rig.cost(600, |_, _| {});
        assert_eq!(rig.cost(120, |_, _| {}).1, 0.);
        rig.cost(120, bench::Rig::run);
        assert_eq!(rig.cost(120, |rig, i| rig.run(i + 120)).1, 0.);
        rig.app
            .world_mut()
            .spawn((Camera3d::default(), Transform::from_xyz(60., 0., 0.)));
        rig.cost(120, bench::Rig::run);
        assert_eq!(rig.cost(120, |rig, i| rig.run(i + 120)).1, 0.);
    }

    #[test]
    fn xpbd_chains_sleep_hold_wake_and_allocate_zero_heap_once_warm() {
        use bevy::ecs::schedule::SingleThreadedExecutor;
        use std::time::Duration;

        #[derive(Resource, Default)]
        struct Meter {
            before: u64,
            allocs: u64,
        }

        let mut app = App::new();
        app.init_resource::<Time>()
            .init_resource::<Meter>()
            .insert_resource(Mode::Xpbd);
        register(&mut app);
        app.add_systems(
            PostUpdate,
            (
                (|mut m: ResMut<Meter>| m.before = crate::heap::count())
                    .after(load)
                    .before(VrmSystemSets::SpringBone),
                (|mut m: ResMut<Meter>| m.allocs += crate::heap::count() - m.before)
                    .after(VrmSystemSets::SpringBone)
                    .before(restore),
            ),
        )
        .edit_schedule(PostUpdate, |s| {
            s.set_executor(SingleThreadedExecutor::new());
        });

        let world = app.world_mut();
        let owner = world
            .spawn((
                crate::avatar::PlayerRig,
                bevy_vrm1::prelude::Initialized,
                Transform::default(),
                GlobalTransform::default(),
            ))
            .id();
        let hem = spring::test_hem(world, owner);
        // Populate initial GlobalTransforms for every spawned entity.
        let mut queue = vec![(owner, GlobalTransform::IDENTITY)];
        while let Some((e, parent_global)) = queue.pop() {
            let local = *world.get::<Transform>(e).unwrap();
            let global = if e == owner {
                GlobalTransform::from(local)
            } else {
                parent_global.mul_transform(local)
            };
            world.entity_mut(e).insert(global);
            if let Some(children) = world.get::<Children>(e) {
                let kids: Vec<Entity> = children.iter().collect();
                for kid in kids {
                    queue.push((kid, global));
                }
            }
        }

        let tick = |app: &mut App| {
            app.world_mut()
                .resource_mut::<Time>()
                .advance_by(Duration::from_secs_f32(STEP_S));
            app.update();
        };
        let measure = |app: &mut App, frames: u32, step_fn: &mut dyn FnMut(&mut App, u32)| {
            app.world_mut().resource_mut::<Meter>().allocs = 0;
            for i in 0..frames {
                step_fn(app, i);
                tick(app);
            }
            app.world().resource::<Meter>().allocs
        };

        // Warm up and settle at rest until XPBD chains sleep.
        for _ in 0..240 {
            tick(&mut app);
        }
        let owned = app.world().get::<spring::Owned>(owner).unwrap();
        assert!(owned.is_asleep(), "resting XPBD rig should be asleep");
        assert!(!owned.is_far());
        let settled_rot = app
            .world()
            .get::<Transform>(hem.chains[0].2[0])
            .unwrap()
            .rotation;

        // Steady-state sleeping ticks allocate 0 heap buffers and hold exact pose.
        let sleep_allocs = measure(&mut app, 60, &mut |_, _| {});
        assert_eq!(sleep_allocs, 0, "sleeping XPBD ticks must allocate 0 heap");
        assert!(app.world().get::<spring::Owned>(owner).unwrap().is_asleep());
        assert_eq!(
            app.world()
                .get::<Transform>(hem.chains[0].2[0])
                .unwrap()
                .rotation,
            settled_rot
        );

        // Motion wakes XPBD immediately on the same tick and stays 0-alloc once warm.
        let thigh = hem.thighs[0];
        let mut move_thigh = move |app: &mut App, i: u32| {
            let pitch = 0.5 * ((i as f32 + 1.) * 0.1).sin();
            app.world_mut()
                .get_mut::<Transform>(thigh)
                .unwrap()
                .rotation = Quat::from_rotation_x(-pitch);
        };
        move_thigh(&mut app, 0);
        tick(&mut app);
        assert!(
            !app.world().get::<spring::Owned>(owner).unwrap().is_asleep(),
            "motion must wake XPBD rig on the same tick"
        );
        // Steady-state awake ticks allocate 0 heap.
        let awake_allocs = measure(&mut app, 60, &mut move_thigh);
        assert_eq!(awake_allocs, 0, "awake XPBD ticks must allocate 0 heap");

        // Wind gust wakes a sleeping XPBD rig.
        app.world_mut()
            .get_mut::<Transform>(thigh)
            .unwrap()
            .rotation = Quat::IDENTITY;
        for _ in 0..240 {
            tick(&mut app);
        }
        assert!(app.world().get::<spring::Owned>(owner).unwrap().is_asleep());
        app.insert_resource(EnvironmentWind {
            acceleration: Vec3::new(6., 0., 0.),
            ..default()
        });
        tick(&mut app);
        assert!(
            !app.world().get::<spring::Owned>(owner).unwrap().is_asleep(),
            "wind gust must wake sleeping XPBD rig"
        );

        // Distance hold beyond 11 m eases to rest pose, allocates 0 heap, and resumes cleanly.
        let eye = app
            .world_mut()
            .spawn((Camera3d::default(), GlobalTransform::from_xyz(0., 0., 25.)))
            .id();
        for _ in 0..180 {
            tick(&mut app);
        }
        let owned = app.world().get::<spring::Owned>(owner).unwrap();
        assert!(owned.is_far() && owned.is_held());
        let far_allocs = measure(&mut app, 60, &mut |_, _| {});
        assert_eq!(far_allocs, 0, "far-held XPBD ticks must allocate 0 heap");

        // Returning near resumes the solver cleanly.
        *app.world_mut().get_mut::<GlobalTransform>(eye).unwrap() =
            GlobalTransform::from_xyz(0., 0., 3.);
        tick(&mut app);
        tick(&mut app);
        let owned = app.world().get::<spring::Owned>(owner).unwrap();
        assert!(!owned.is_far() && !owned.stats.invalid);

        // Active QA captures disable both XPBD sleep and far hold.
        app.init_resource::<render::Metrics>();
        *app.world_mut().get_mut::<GlobalTransform>(eye).unwrap() =
            GlobalTransform::from_xyz(0., 0., 25.);
        for _ in 0..240 {
            tick(&mut app);
        }
        let owned = app.world().get::<spring::Owned>(owner).unwrap();
        assert!(
            !owned.is_asleep() && !owned.is_far(),
            "QA captures must disable XPBD sleep and far hold"
        );
    }

    #[test]
    fn a_solo_flinch_recoils_as_a_stagger_and_returns_to_neutral() {
        // The training spirit is about to hit a player who stands still, after
        // a strike of their own that missed.
        let mut app = live::tests::client_from(crate::sound::tests::missed_atlas());
        let world = app.world_mut();
        let player = world
            .query_filtered::<Entity, With<crate::Player>>()
            .single(world)
            .unwrap();
        let [rig, ..] = crate::locomotion::test_rig(world, player);
        app.add_systems(PostUpdate, solo);
        // The same rig, told of a stagger for as long as the flinch lasts.
        let mut staggered = crate::locomotion::Gait::default();
        let (mut flinched, mut rest, mut last, mut peak) = (0, 0, 0., 0.);
        for _ in 0..400 {
            live::tests::frame(&mut app, 17);
            let fighter = live::tests::sim(&app).fighter(0).unwrap();
            let flinching = fighter.flinch_ticks > 0;
            if flinched > 0 || flinching {
                assert_eq!(fighter.action, CombatActionState::Neutral);
            }
            staggered.combat_tick(if flinching {
                CombatActionState::Staggered { remaining_ticks: 9 }
            } else {
                fighter.action
            });
            let gait = &app.world().get::<Response>(rig).unwrap().gait;
            let weights = gait.combat_weights();
            assert_eq!(weights, staggered.combat_weights());
            let [wind, hit, guard, recoil] = weights;
            if flinched > 0 || flinching {
                assert!(wind + hit + guard < 1e-3, "{weights:?}");
            }
            if flinching {
                assert!(recoil >= last, "the recoil only grows: {recoil} {last}");
                flinched += 1;
                peak = recoil;
            } else if flinched > 0 {
                assert!(recoil <= last, "then it only fades: {recoil} {last}");
                rest += 1;
            } else {
                assert_eq!(recoil, 0.);
            }
            last = recoil;
            if rest == 40 {
                break;
            }
        }
        assert!(flinched > 0 && rest == 40, "{flinched} {rest}");
        assert!(peak > 0.95, "{peak}");
        assert!(last < 1e-3, "{last}");
    }

    #[test]
    fn curb_step_045m_stays_grounded_while_real_jump_and_drop_enter_airborne() {
        const CURB_M: f32 = 0.045;
        let mut r = Response::default();
        // Walk forward at 1.55 m/s, step up a 0.045 m curb in one tick (vy = 2.7 m/s),
        // walk across the curb with capsule skin (0.049 m), then step back down.
        for _ in 0..10 {
            r.sample(Vec3::new(0., 0., 1.55), Vec3::Z, 0.004, None);
            assert!(!r.gait.footfall().0);
        }
        let step_up_vy = CURB_M / STEP_S;
        r.sample(
            Vec3::new(0., step_up_vy, 1.55),
            Vec3::Z,
            CURB_M + 0.004,
            None,
        );
        assert!(
            !r.gait.footfall().0,
            "0.045 m curb step-up must stay grounded"
        );
        for _ in 0..30 {
            r.sample(Vec3::new(0., 0., 1.55), Vec3::Z, CURB_M + 0.004, None);
            assert!(
                !r.gait.footfall().0,
                "walking on 0.045 m curb must stay grounded"
            );
        }
        r.sample(Vec3::new(0., -step_up_vy, 1.55), Vec3::Z, 0.004, None);
        assert!(
            !r.gait.footfall().0,
            "0.045 m curb step-down must stay grounded"
        );

        // Real jump (tick 1: 0.075 m clearance, 4.5 m/s upward) must enter airborne.
        r.sample(Vec3::new(0., 4.5, 1.55), Vec3::Z, 0.075, None);
        assert!(r.gait.footfall().0, "real jump must enter airborne");
        // Settle back on flat ground.
        for _ in 0..20 {
            r.sample(Vec3::ZERO, Vec3::Z, 0.004, None);
        }
        assert!(!r.gait.footfall().0);

        // Real drop (>= 0.085 m clearance) must enter airborne.
        r.sample(Vec3::new(0., -1.2, 1.55), Vec3::Z, 0.09, None);
        assert!(r.gait.footfall().0, "real drop must enter airborne");

        // Verify solo() accounts for Paving curb height directly.
        let mut app = App::new();
        let mut paving = crate::scenery::Paving::default();
        paving.slab(Vec3::new(1., CURB_M, 1.), Vec2::splat(2.));
        let atlas =
            elnath_sim::Atlas::new(crate::REGION.seed, 1, elnath_worldgen::generate).unwrap();
        app.insert_resource(crate::Valley {
            id: crate::REGION,
            ground: crate::HeightMap::new(3, 3, 1.),
            houses: vec![],
        })
        .insert_resource(paving)
        .insert_resource(live::RegionJournal::new(atlas))
        .add_systems(Update, solo);
        let actor = app
            .world_mut()
            .spawn((
                crate::Player,
                Transform::from_xyz(1., CURB_M, 1.),
                live::Motion {
                    previous: Vec3::new(1., 0., 1.),
                    current: Vec3::new(1., CURB_M, 1.),
                    facing: Some(Quat::IDENTITY),
                },
            ))
            .id();
        let rig = app
            .world_mut()
            .spawn((ChildOf(actor), Response::default()))
            .id();
        app.update();
        assert!(
            !app.world().get::<Response>(rig).unwrap().gait.footfall().0,
            "solo() stepping onto 0.045 m Paving curb must stay grounded"
        );
    }
}
