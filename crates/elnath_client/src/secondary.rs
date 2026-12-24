//! Cosmetic response on the VRM child. Actor poses are read-only in both modes.
pub(crate) mod bind;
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
use bevy::{app::AnimationSystems, prelude::*};
use bevy_vrm1::prelude::{ChestBoneEntity, RestTransform, SpringJointProps, VrmSystemSets};

pub(crate) const STEP_S: f32 = 1. / elnath_core::TICKS_PER_SECOND as f32;
const MAX_OFFSET_M: f32 = 0.035;
const MAX_WIND_MPS: f32 = 0.65;
/// Stock springs read wind as gravity power. A gale adds about a quarter of a
/// unit, well under the 0.65 a sprint can.
const STOCK_WIND: f32 = 0.025;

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
    app.init_resource::<Gravity>()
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

#[derive(Component, Default)]
pub(crate) struct Response {
    pub(crate) gait: crate::locomotion::Gait,
    last_packet: Option<(u64, Vec3)>,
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
        let takeoff = self.velocity.y < 1. && velocity.y > 2.;
        let landing = self.velocity.y < -1. && velocity.y > -0.8;
        self.gait.advance(velocity, dv, yaw, clearance_m, work);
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
            response.sample(
                (pose.current - pose.previous) / STEP_S,
                pose.facing.unwrap_or(transform.rotation) * Vec3::Z,
                pose.current.y - valley.point(pose.current.xz()).y,
                journal
                    .sim()
                    .task(0)
                    .filter(|_| player)
                    .map(|(task, _)| task),
            );
        }
    }
}

fn replicated(
    snapshot: Res<Snapshot>,
    valley: Res<crate::Valley>,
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
        let Some((tick, old)) = response.last_packet.replace((snapshot.tick, position)) else {
            continue;
        };
        let ticks = snapshot.tick.saturating_sub(tick);
        // Reset on a long network gap. A duplicate packet has no new velocity.
        if ticks > clock::MAX_PACKET_GAP_TICKS {
            *response = Response {
                last_packet: response.last_packet,
                ..default()
            };
        } else if ticks > 0 {
            let velocity = (position - old) / (ticks as f32 * STEP_S);
            let work = snapshot
                .owner
                .task
                .filter(|_| who.is_none())
                .map(|(task, _)| task);
            for i in 1..=ticks {
                let at = old.lerp(position, i as f32 / ticks as f32);
                response.sample(
                    velocity,
                    pose.rotation * Vec3::Z,
                    at.y - valley.point(at.xz()).y,
                    work,
                );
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
        Entity,
        Option<&'static render::Skin>,
    ),
    With<Aster>,
>;

// Only Aster guarantees the chest axes and a rotation-only clip.
fn breathe(
    time: Res<Time>,
    rigs: AnimatedChest,
    mut bones: Query<(&RestTransform, &mut Transform)>,
) {
    for (response, chest, entity, skin) in &rigs {
        if let Ok((rest, mut bone)) = bones.get_mut(chest.0) {
            if skin.is_some_and(|s| s.healthy) {
                bone.scale = rest.0.scale;
                continue;
            }
            let phase = time.elapsed_secs_wrapped() * 1.65 + (entity.index().index() % 17) as f32;
            bone.scale = rest.0.scale * response.chest_scale(phase);
        }
    }
}

// bevy_vrm1 integrates gravity_dir * gravity_power as world-space external
// velocity. Borrow only those two fields for its solve, preserving authored
// gravity and any per-avatar stiffness, drag and collision settings.
#[derive(Resource, Default)]
struct Gravity(Vec<(Entity, Vec3, f32)>);

fn load(
    parents: Query<&ChildOf>,
    rigs: Query<&Response>,
    mut joints: Query<(Entity, &mut SpringJointProps), Without<spring::Managed>>,
    mut saved: ResMut<Gravity>,
    air: Option<Res<EnvironmentWind>>,
) {
    let air = air.map_or(Vec3::ZERO, |w| w.velocity * STOCK_WIND);
    for (joint, mut props) in &mut joints {
        let Some(rig) = parents.iter_ancestors(joint).find_map(|e| rigs.get(e).ok()) else {
            continue;
        };
        let wind = rig.wind() + air;
        if wind.length_squared() < 1e-10 {
            continue;
        }
        saved
            .0
            .push((joint, props.gravity_dir, props.gravity_power));
        let force = props.gravity_dir * props.gravity_power + wind;
        props.gravity_dir = force.normalize_or_zero();
        props.gravity_power = force.length();
    }
}

fn restore(mut joints: Query<&mut SpringJointProps>, mut saved: ResMut<Gravity>) {
    for (joint, direction, power) in saved.0.drain(..) {
        if let Ok(mut props) = joints.get_mut(joint) {
            props.gravity_dir = direction;
            props.gravity_power = power;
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
        let joint = app.world_mut().spawn((ChildOf(root), props)).id();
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
        let joint = app.world_mut().spawn((ChildOf(root), props)).id();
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
}
