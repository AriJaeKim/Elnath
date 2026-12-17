//! Model-space humanoid poses. Only the VRM child is written. The actor's
//! interpolated feet and the terrain under them are presentation inputs.
use crate::{
    Player, Resident, Valley,
    expression::Reply,
    secondary::{Response, STEP_S},
};
use bevy::{app::AnimationSystems, prelude::*};
use bevy_vrm1::prelude::*;
use elnath_sim::Task;
use std::f32::consts::{PI, TAU};

const RUN_MPS: f32 = elnath_sim::MM_PER_TICK as f32 * 0.001 / STEP_S;
const WALK_MPS: f32 = 1.55;

pub fn register(app: &mut App) {
    app.init_resource::<ClipPose>()
        .add_systems(Update, bind)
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
    actors: Query<(Has<Player>, Option<&Resident>)>,
    mut rigs: Query<(&ChildOf, &mut Response)>,
) {
    for cue in cues.read() {
        for (parent, mut response) in &mut rigs {
            let Ok((player, resident)) = actors.get(parent.parent()) else {
                continue;
            };
            if player || resident.is_some_and(|r| r.slot == cue.slot) {
                response.gait.social_s = 0.65;
                response.gait.offer = player && cue.happy;
            }
        }
    }
}

#[derive(Default, Debug)]
pub(crate) struct Gait {
    phase: f32,
    speed: f32,
    bank: f32,
    lean: f32,
    air: f32,
    flying: bool,
    impact: f32,
    crouch: f32,
    work_s: f32,
    gather: f32,
    craft: f32,
    social_s: f32,
    offer: bool,
}

fn smooth(x: f32) -> f32 {
    let t = x.clamp(0., 1.);
    t * t * (3. - 2. * t)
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
        self.speed += (speed - self.speed) * 0.19;
        self.lean = (self.lean * 0.87 + acceleration * 0.04).clamp(-0.09, 0.18);
        self.bank = (self.bank * 0.87 - yaw * 0.19 * speed / RUN_MPS).clamp(-0.19, 0.19);
        // Hysteresis keeps the jump at its apex and ignores capsule skin.
        let airborne =
            clearance_m > 0.105 || (clearance_m > 0.045 && (self.flying || velocity.y > 2.));
        if self.flying && !airborne {
            self.impact = ((dv.y - velocity.y) / 4.5).clamp(0.35, 1.);
        }
        self.flying = airborne;
        self.air += (f32::from(airborne) - self.air) * if airborne { 0.25 } else { 0.42 };
        self.crouch += (self.impact - self.crouch) * 0.32;
        self.impact *= 0.86;
        let stride_m = self.stride_m();
        self.phase =
            (self.phase + TAU * STEP_S * self.speed * (1. - self.air) / stride_m).rem_euclid(TAU);

        self.social_s = (self.social_s - STEP_S).max(0.);
        self.work_s = if work.is_some() {
            (self.work_s + STEP_S) % 1.
        } else {
            0.
        };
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
    fn contact_phase(&self) -> (f32, f32) {
        let contact = 0.5 - 0.2 * self.weights().1;
        (
            (self.phase / TAU - 0.25 + contact * 0.5).rem_euclid(1.),
            contact,
        )
    }

    pub(crate) fn footfall(&self) -> (bool, bool, bool) {
        (
            self.flying,
            self.contact_phase().0 >= 0.5,
            self.speed > 0.35,
        )
    }

    fn foot_path(&self, side: usize) -> (f32, f32) {
        let (walking, _) = self.weights();
        let (phase, contact) = self.contact_phase();
        let t = (phase + side as f32 * 0.5).rem_euclid(1.);
        let swing = ((t - contact) / (1. - contact)).max(0.);
        let distance = self.stride_m() * (contact * 0.5 - t + smooth(swing));
        let amplitude = walking * (1. - self.air);
        (distance * amplitude, (PI * swing).sin().powi(2) * amplitude)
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
    arm: Joint,
    elbow: Joint,
}

#[derive(Component)]
pub(crate) struct Skeleton {
    hips: Joint,
    spine: Joint,
    chest: Option<Joint>,
    head: Joint,
    sides: [Side; 2],
}

type Unbound = (With<Response>, With<Initialized>, Without<Skeleton>);

fn bind(
    mut commands: Commands,
    roots: Query<EntityRef, Unbound>,
    bones: Query<(&RestTransform, &RestGlobalTransform)>,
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
                sides: [
                    Side {
                        thigh: bone!(LeftUpperLegBoneEntity),
                        shin: bone!(LeftLowerLegBoneEntity),
                        foot: bone!(LeftFootBoneEntity),
                        arm: bone!(LeftUpperArmBoneEntity),
                        elbow: bone!(LeftLowerArmBoneEntity),
                    },
                    Side {
                        thigh: bone!(RightUpperLegBoneEntity),
                        shin: bone!(RightLowerLegBoneEntity),
                        foot: bone!(RightFootBoneEntity),
                        arm: bone!(RightUpperArmBoneEntity),
                        elbow: bone!(RightLowerArmBoneEntity),
                    },
                ],
            })
        };
        if let Some(rig) = skeleton() {
            commands.entity(root.id()).insert(rig);
        }
    }
}

// Restore before sampling the next clip, including joints without animation
// tracks. Never feed last frame's procedural contribution back into a blend.
#[derive(Resource, Default)]
struct ClipPose(Vec<(Entity, Quat, Vec3)>);

fn restore_clip(mut saved: ResMut<ClipPose>, mut bones: Query<&mut Transform>) {
    for (id, rotation, translation) in saved.0.drain(..) {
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
    roll: f32,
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

fn pose(
    valley: Option<Res<Valley>>,
    rigs: Query<(Entity, &ChildOf, &Response, &Skeleton)>,
    mut bones: Query<&mut Transform>,
    mut saved: ResMut<ClipPose>,
) {
    let Some(valley) = valley else { return };
    for (entity, parent, response, rig) in &rigs {
        let Ok(&actor) = bones.get(parent.parent()) else {
            continue;
        };
        let Ok(root) = bones.get(entity) else {
            continue;
        };
        let scale = root.scale.y.max(0.01);
        let ground = |local: Vec3| {
            let at = actor.translation + actor.rotation * (local * scale);
            ((valley.point(at.xz()).y - actor.translation.y) / scale).clamp(-0.22, 0.22)
        };
        let gait = &response.gait;
        let (walking, run) = gait.weights();
        let stride = walking * (1. - gait.air);
        let (sin, cos) = gait.phase.sin_cos();
        let sway = (0.025 - 0.012 * run) * sin * stride;
        let twist = -0.105 * cos * stride;
        let steps = [0, 1].map(|i| {
            let side = rig.sides[i];
            let upper = side
                .thigh
                .model
                .translation
                .distance(side.shin.model.translation);
            let lower = side
                .shin
                .model
                .translation
                .distance(side.foot.model.translation);
            let (travel, swing) = gait.foot_path(i);
            let reach = (upper + lower) * 0.6;
            let forward = (travel / scale).clamp(-reach, reach);
            let ankle = side.foot.model.translation + Vec3::new(sway, 0., forward);
            let heel = ground(ankle - Vec3::Z * 0.08);
            let toe = ground(ankle + Vec3::Z * 0.16);
            let slope = ((heel - toe) / 0.24).atan().clamp(-0.5, 0.5);
            let cross = Vec3::X * 0.065;
            let roll = ((ground(ankle + cross) - ground(ankle - cross)) / 0.13)
                .atan()
                .clamp(-0.45, 0.45);
            let rise = ground(ankle).max((2. * heel + toe) / 3.) + swing * (0.09 + 0.13 * run);
            Step {
                upper,
                lower,
                forward,
                rise,
                slope,
                roll,
                swing,
            }
        });
        // Lower the shared pelvis enough for both legs to reach. Preserve
        // jump height instead of chasing the floor during flight.
        let support = steps[0].support().min(steps[1].support());
        let bob = stride * sin * sin * (0.025 + run * 0.027);
        let pelvis = (support - 0.003 - bob - 0.135 * gait.crouch) * (1. - gait.air);
        let social = (PI * gait.social_s / 0.65).sin().powi(2);
        let reach = if gait.offer { social } else { 0. };
        let nod = 0.21 * social + 0.14 * gait.gather + 0.09 * gait.craft;
        let lean =
            gait.lean + 0.17 * run + 0.18 * gait.crouch + 0.24 * gait.gather + 0.1 * gait.craft;
        let moving = walking.max(gait.air).max(gait.crouch);
        let mut apply = |joint: Joint, delta: Quat, weight: f32| {
            let Ok(mut bone) = bones.get_mut(joint.entity) else {
                return;
            };
            saved
                .0
                .push((joint.entity, bone.rotation, bone.translation));
            let target = joint.rotated(delta);
            if bone.rotation.is_normalized() && target.is_normalized() {
                bone.rotation = bone
                    .rotation
                    .slerp(target, weight.clamp(0., 1.))
                    .normalize();
            }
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
        let torso = moving.max(gait.gather).max(gait.craft).max(social);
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
        for (i, step) in steps.into_iter().enumerate() {
            let side = rig.sides[i];
            let sign = if i == 0 { 1. } else { -1. };
            let [hip, knee, ankle] = step.angles(pelvis);
            let flight = |angle, target| angle + (target - angle) * gait.air;
            apply(side.thigh, pitch(flight(hip, -0.68 - sign * 0.28)), 1.);
            apply(side.shin, pitch(flight(knee, 1.18 + sign * 0.1)), 1.);
            apply(
                side.foot,
                pitch(flight(ankle, -0.22)) * turn(Vec3::Z, step.roll * (1. - gait.air)),
                1.,
            );
            let swing = sign * cos * (0.31 + 0.38 * run) * stride;
            let action = if i == 1 {
                gait.gather * 0.7 + reach * 0.98
            } else {
                reach * 0.42
            };
            let lift = action + 0.74 * gait.craft;
            let spread = 1.34 - 0.07 * run - 0.53 * gait.air;
            let arm_weight = moving.max(lift).max(gait.craft);
            apply(
                side.arm,
                pitch(swing - lift - 0.28 * gait.air) * turn(Vec3::Z, -sign * spread),
                arm_weight,
            );
            apply(
                side.elbow,
                turn(
                    Vec3::Y,
                    -sign * (0.24 + 0.85 * run + 0.39 * gait.air + 0.43 * gait.craft),
                ),
                arm_weight,
            );
        }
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
        sides: [0, 1].map(|_| Side {
            thigh: joint(0.83),
            shin: joint(0.47),
            foot: joint(0.1),
            arm: joint(1.26),
            elbow: joint(1.26),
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
mod tests {
    use super::*;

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
                assert!(change < 0.22, "{before} -> {}", gait.phase);
            }
        }
        assert!(gait.weights().0 < 1e-5);
    }

    #[test]
    fn planted_feet_track_travel_and_switch_sides_half_a_cycle_apart() {
        for speed in [WALK_MPS, RUN_MPS] {
            let mut gait = Gait {
                speed,
                phase: TAU * 0.2,
                ..default()
            };
            let (before, lift) = gait.foot_path(0);
            assert_eq!(lift, 0.);
            assert!(gait.foot_path(1).1 > 0.8);
            gait.advance(Vec3::Z * speed, Vec3::ZERO, 0., 0., None);
            let (after, lift) = gait.foot_path(0);
            assert_eq!(lift, 0.);
            assert!((before - after - speed * STEP_S).abs() < 1e-5);
            gait.phase += PI;
            assert!((gait.foot_path(1).0 - after).abs() < 1e-5);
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
        assert!(!gait.flying && first > 0. && gait.air < 0.6);
        for i in 0..120 {
            gait.advance(Vec3::ZERO, Vec3::ZERO, 0., 0.01, None);
            if i == 2 {
                assert!(gait.crouch > first);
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
            roll: 0.,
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
