//! Breathing on the shipped rigs. Presentation only: it turns bones after the
//! gait posed them, never scales them, and nothing here reaches the journal.
use super::Response;
use crate::{
    avatar::{ShippedId, Timing},
    locomotion::ClipPose,
    silk::Aster,
};
use bevy::prelude::*;
use bevy_vrm1::prelude::{
    ChestBoneEntity, LeftShoulderBoneEntity, LeftUpperArmBoneEntity, NeckBoneEntity,
    RestGlobalTransform, RestTransform, RestWorldTransform, RightShoulderBoneEntity,
    RightUpperArmBoneEntity, UpperChestBoneEntity,
};
use std::f32::consts::TAU;

/// Breaths per minute at rest and after a hard run.
const CALM_BPM: f32 = 14.5;
const SPENT_BPM: f32 = 30.;
/// How much deeper a spent breath is than a calm one.
const SPENT_DEPTH: f32 = 2.1;
/// Time constants. Breath comes up with effort faster than it settles.
const EXERT_S: f32 = 4.;
const RECOVER_S: f32 = 12.;
/// Chest pitch and shoulder roll either side of a calm breath.
const CHEST_RAD: f32 = 0.012;
const SHOULDER_RAD: f32 = 0.01;
/// Share of the chest pitch an upper chest takes when a rig has one.
const UPPER_SHARE: f32 = 0.4;
/// Forward pitch per metre of landing recoil, and its limits.
const SLUMP_RAD_PER_M: f32 = 1.;
const SLUMP_RAD: [f32; 2] = [-0.012, 0.03];

fn rad_per_s(bpm: f32) -> f32 {
    bpm / 60. * TAU
}

/// Kept through a reset of the [`Response`] around it, so a teleport or a
/// packet gap does not skip a breath.
#[derive(Clone, Copy, Default)]
pub(super) struct Breath {
    /// None until the first frame, which takes it from the clock.
    phase_rad: Option<f32>,
    /// 0 at rest, 1 when spent.
    exertion: f32,
}

impl Breath {
    fn advance(&mut self, time: &Time, timing: Timing, effort: f32) {
        // A calm rig is at the same point of its breath whenever it was spawned.
        let Some(phase) = self.phase_rad else {
            let clock = time.elapsed_secs_f64() * f64::from(rad_per_s(CALM_BPM));
            let clock = clock.rem_euclid(f64::from(TAU)) as f32;
            self.phase_rad = Some((clock + timing.phase_rad()).rem_euclid(TAU));
            return;
        };
        let dt_s = time.delta_secs();
        let goal = if effort.is_finite() {
            effort.clamp(0., 1.)
        } else {
            0.
        };
        let ease_s = if goal > self.exertion {
            EXERT_S
        } else {
            RECOVER_S
        };
        self.exertion += (goal - self.exertion) * (1. - (-dt_s / ease_s).exp());
        let bpm = CALM_BPM.lerp(SPENT_BPM, self.exertion);
        self.phase_rad = Some((phase + rad_per_s(bpm) * dt_s).rem_euclid(TAU));
    }

    /// 1 at the top of a breath, -1 at the bottom.
    pub(super) fn swell(&self) -> f32 {
        self.phase_rad.map_or(0., f32::sin)
    }

    /// The same, deeper with effort.
    fn depth(&self) -> f32 {
        self.swell() * 1_f32.lerp(SPENT_DEPTH, self.exertion)
    }
}

impl Response {
    /// Forward pitch of the chest in radians as a landing folds it.
    pub(super) fn slump_rad(&self) -> f32 {
        let [back, forward] = SLUMP_RAD;
        (-self.offset.y * SLUMP_RAD_PER_M).clamp(back, forward)
    }

    /// Whether the breath is off its neutral pose.
    pub(crate) fn breathing(&self) -> bool {
        self.breath.depth() != 0.
    }
}

/// The bones a breath may turn. Neither shipped rig has an upper chest, and
/// Aster has no shoulders.
#[derive(bevy::ecs::query::QueryData)]
pub(crate) struct Bones {
    chest: &'static ChestBoneEntity,
    upper: Option<&'static UpperChestBoneEntity>,
    neck: Option<&'static NeckBoneEntity>,
    left: Option<(
        &'static LeftShoulderBoneEntity,
        &'static LeftUpperArmBoneEntity,
    )>,
    right: Option<(
        &'static RightShoulderBoneEntity,
        &'static RightUpperArmBoneEntity,
    )>,
}

type Breathing<'w, 's> = Query<
    'w,
    's,
    (
        &'static mut Response,
        Option<&'static Timing>,
        Option<&'static RestWorldTransform>,
        Option<Bones>,
        Has<Aster>,
        Has<ShippedId>,
    ),
>;

/// Turns a posed bone by `delta`, given in model axes.
fn over(
    root: Quat,
    (rest, global): (&RestTransform, &RestGlobalTransform),
    posed: Quat,
    delta: Quat,
) -> Quat {
    // The rest frame of the bone's parent, in the model.
    let parent = root.inverse() * global.0.rotation() * rest.0.rotation.inverse();
    let target = parent.inverse() * delta * parent * posed;
    if posed.is_normalized() && target.is_finite() {
        target.normalize()
    } else {
        posed
    }
}

/// Runs after `locomotion::Posed`. `locomotion::restore_clip` takes the turns
/// back before the next clip sample, so they never add up.
pub(crate) fn breathe(
    time: Res<Time>,
    mut rigs: Breathing,
    rests: Query<(&RestTransform, &RestGlobalTransform)>,
    mut bones: Query<&mut Transform>,
    mut saved: ResMut<ClipPose>,
) {
    for (mut response, timing, root, rig, aster, shipped) in &mut rigs {
        let effort = response.gait.effort();
        // The regional cages of a local rig read this breath too.
        response
            .breath
            .advance(&time, timing.copied().unwrap_or_default(), effort);
        // Other rigs keep their authored chest.
        let Some(rig) = rig.filter(|_| aster || shipped) else {
            continue;
        };
        let root = root.map_or(Quat::IDENTITY, |root| root.0.rotation());
        let mut nudge = |bone: Entity, delta: Quat| {
            if let Ok(rest) = rests.get(bone) {
                saved.repose(&mut bones, bone, |posed| over(root, rest, posed, delta));
            }
        };
        let depth = response.breath.depth();
        // +X pitches forward, so a full chest leans back.
        let pitch = -CHEST_RAD * depth;
        let chest = pitch + response.slump_rad();
        let upper = rig.upper.map_or(0., |_| UPPER_SHARE);
        nudge(rig.chest.0, Quat::from_rotation_x(chest * (1. - upper)));
        if let Some(bone) = rig.upper {
            nudge(bone.0, Quat::from_rotation_x(chest * upper));
        }
        // The head stays level over the breath and follows a landing.
        if let Some(neck) = rig.neck {
            nudge(neck.0, Quat::from_rotation_x(-pitch));
        }
        // The arms turn back, so hands and what they hold stay put.
        let lift = SHOULDER_RAD * depth;
        for (bones, roll) in [
            (rig.left.map(|(s, a)| [s.0, a.0]), lift),
            (rig.right.map(|(s, a)| [s.0, a.0]), -lift),
        ] {
            if let Some([shoulder, arm]) = bones {
                nudge(shoulder, Quat::from_rotation_z(roll));
                nudge(arm, Quat::from_rotation_z(-roll));
            }
        }
    }
}

/// Breathing alone, for scenes without a skeleton to pose.
#[cfg(test)]
pub(crate) fn register_alone(app: &mut App) {
    app.init_resource::<ClipPose>().add_systems(
        PostUpdate,
        (crate::locomotion::restore_clip, breathe).chain(),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::secondary::{STEP_S, bench};
    use std::time::Duration;

    const RUN: Vec3 = Vec3::new(0., 0., 4.5);

    struct Scene {
        app: App,
        rig: Entity,
        /// Every node of the file with its rest pose.
        nodes: Vec<(Entity, Transform)>,
        chest: Entity,
    }

    impl Scene {
        /// The bones of a shipped file, bound as the importer binds them.
        fn shipped(file: &str, marker: impl Bundle) -> Self {
            let json = bench::read_json(file);
            let mut app = App::new();
            app.init_resource::<Time>();
            register_alone(&mut app);
            let world = app.world_mut();
            let rig = world
                .spawn((Response::default(), Transform::default(), marker))
                .id();
            let entities = bench::spawn_nodes(world, rig, &json);
            let nodes: Vec<_> = entities
                .iter()
                .map(|&e| (e, *world.get::<Transform>(e).unwrap()))
                .collect();
            for &(e, rest) in &nodes {
                let mut global = rest;
                let mut at = e;
                while let Some(parent) = world.get::<ChildOf>(at).map(ChildOf::parent) {
                    global = *world.get::<Transform>(parent).unwrap() * global;
                    at = parent;
                }
                world
                    .entity_mut(e)
                    .insert(RestGlobalTransform(global.into()));
            }
            let human = &json["extensions"]["VRMC_vrm"]["humanoid"]["humanBones"];
            let bone = |name: &str| {
                let node = human[name]["node"].as_u64()?;
                Some(entities[node as usize])
            };
            let chest = bone("chest").unwrap();
            let mut rig_mut = world.entity_mut(rig);
            rig_mut.insert(ChestBoneEntity(chest));
            macro_rules! bind {
                ($($name:literal => $holder:ident),*) => {
                    $(if let Some(e) = bone($name) {
                        rig_mut.insert($holder(e));
                    })*
                };
            }
            bind!(
                "upperChest" => UpperChestBoneEntity,
                "neck" => NeckBoneEntity,
                "leftShoulder" => LeftShoulderBoneEntity,
                "leftUpperArm" => LeftUpperArmBoneEntity,
                "rightShoulder" => RightShoulderBoneEntity,
                "rightUpperArm" => RightUpperArmBoneEntity
            );
            Self {
                app,
                rig,
                nodes,
                chest,
            }
        }

        fn both() -> [(&'static str, Self); 2] {
            [
                ("Yura", Self::shipped("yura.vrm", crate::avatar::YURA.id)),
                ("Aster", Self::shipped("traveler-layered.vrm", Aster)),
            ]
        }

        fn response(&mut self) -> Mut<'_, Response> {
            self.app.world_mut().get_mut(self.rig).unwrap()
        }

        fn frame(&mut self, dt_s: f32) {
            self.app
                .world_mut()
                .resource_mut::<Time>()
                .advance_by(Duration::from_secs_f32(dt_s));
            self.app.world_mut().run_schedule(PostUpdate);
        }

        fn rotation(&self, bone: Entity) -> Quat {
            self.app.world().get::<Transform>(bone).unwrap().rotation
        }

        /// Forward pitch of the chest off its rest pose.
        fn pitch(&self) -> f32 {
            let rest = self.nodes.iter().find(|(e, _)| *e == self.chest).unwrap().1;
            (self.rotation(self.chest) * rest.rotation.inverse())
                .to_scaled_axis()
                .x
        }

        /// Moves at `velocity` and returns the breaths taken. Every frame must
        /// keep the authored scale and turn every bone smoothly.
        fn breaths(&mut self, seconds: u32, velocity: Vec3, label: &str) -> u32 {
            let mut breaths = 0;
            for _ in 0..seconds * 60 {
                let before: Vec<_> = self.nodes.iter().map(|n| self.rotation(n.0)).collect();
                let was = self.pitch();
                self.response().step(velocity, Vec3::Z);
                self.frame(STEP_S);
                breaths += u32::from(was >= 0. && self.pitch() < 0.);
                for (&(e, rest), before) in self.nodes.iter().zip(before) {
                    let now = *self.app.world().get::<Transform>(e).unwrap();
                    assert_eq!(now.scale, rest.scale, "{label}");
                    assert_eq!(now.scale, Vec3::ONE, "{label}");
                    assert_eq!(now.translation, rest.translation, "{label}");
                    assert!(now.rotation.is_normalized(), "{label}");
                    let [off, step] =
                        [rest.rotation, before].map(|q| now.rotation.angle_between(q));
                    assert!(
                        off < 0.06 && step < 0.006,
                        "{label}: {off} rad, {step} a frame"
                    );
                }
            }
            breaths
        }
    }

    #[test]
    fn both_shipped_rigs_breathe_faster_and_deeper_with_effort_by_rotation_alone() {
        for (label, mut scene) in Scene::both() {
            let reach = |scene: &mut Scene| {
                (0..300).fold(0_f32, |most, _| {
                    scene.frame(STEP_S);
                    most.max(scene.pitch().abs())
                })
            };
            let calm = scene.breaths(120, Vec3::ZERO, label);
            assert!((28..=30).contains(&calm), "{label}: {calm} calm breaths");
            let shallow = reach(&mut scene);
            // Long enough to be spent, then two minutes at a steady run.
            scene.breaths(30, RUN, label);
            let spent = scene.breaths(120, RUN, label);
            assert!((59..=61).contains(&spent), "{label}: {spent} spent breaths");
            let deep = reach(&mut scene);
            assert!(deep > shallow * 1.8, "{label}: {shallow} to {deep} rad");
            // A rest brings the calm breath back.
            scene.breaths(90, Vec3::ZERO, label);
            let rested = scene.breaths(120, Vec3::ZERO, label);
            assert!((28..=30).contains(&rested), "{label}: {rested} rested");
        }
    }

    #[test]
    fn a_landing_folds_the_chest_and_every_turn_is_taken_back() {
        for (label, mut scene) in Scene::both() {
            scene.frame(STEP_S);
            let level = scene.pitch();
            scene.response().step(Vec3::Y * -4.5, Vec3::Z);
            for _ in 0..3 {
                scene.response().step(Vec3::ZERO, Vec3::Z);
            }
            scene.frame(STEP_S);
            assert!(scene.pitch() > level + 0.01, "{label}");
            scene
                .app
                .world_mut()
                .run_system_cached(crate::locomotion::restore_clip)
                .unwrap();
            for &(e, rest) in &scene.nodes {
                assert_eq!(*scene.app.world().get::<Transform>(e).unwrap(), rest);
            }
        }
    }

    #[test]
    fn resets_and_invalid_input_never_skip_a_breath() {
        for (label, mut scene) in Scene::both() {
            scene.breaths(20, RUN, label);
            for bad in [f32::NAN, f32::INFINITY, f32::MAX] {
                let before = scene.pitch();
                let recoil = scene.response().slump_rad();
                scene.response().step(Vec3::splat(bad), Vec3::Z);
                scene.frame(STEP_S);
                let step = (scene.pitch() - (before - recoil)).abs();
                assert!(step < 0.003, "{label}: {step} rad");
            }
            // An invalid effort reads as rest.
            let mut breath = scene.response().breath;
            let time = *scene.app.world().resource::<Time>();
            for effort in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
                breath.advance(&time, Timing::default(), effort);
                assert!(breath.depth().is_finite() && breath.exertion < 1.);
            }
        }
    }

    #[test]
    fn the_breath_does_not_depend_on_the_frame_rate() {
        let trace = |hz: u32| {
            let mut scene = Scene::shipped("yura.vrm", crate::avatar::YURA.id);
            for _ in 0..90 {
                scene.response().step(RUN, Vec3::Z);
            }
            scene.frame(0.);
            for _ in 0..20 * hz {
                scene.frame(1. / hz as f32);
            }
            scene.response().breath
        };
        let baseline = trace(60);
        for hz in [30, 120, 144] {
            let breath = trace(hz);
            assert!((breath.exertion - baseline.exertion).abs() < 1e-3);
            assert!((breath.swell() - baseline.swell()).abs() < 0.06, "{hz} Hz");
        }
    }

    #[test]
    fn a_rolled_bone_turns_about_the_model_axes() {
        let roll = Quat::from_euler(EulerRot::XYZ, 0.4, -1.1, 2.);
        let parent = Quat::from_euler(EulerRot::XYZ, -0.7, 0.3, 0.9);
        let root = Quat::from_rotation_y(1.3);
        let rest = RestTransform(Transform::from_rotation(roll));
        let global = RestGlobalTransform(Transform::from_rotation(root * parent * roll).into());
        let delta = Quat::from_rotation_x(0.02);
        let posed = over(root, (&rest, &global), roll, delta);
        assert!((parent * posed).abs_diff_eq(delta * parent * roll, 1e-5));
        // A broken pose stays as it was.
        let broken = Quat::from_xyzw(0., 0., 0., 0.);
        assert_eq!(over(root, (&rest, &global), broken, delta), broken);
    }

    #[test]
    fn only_shipped_rigs_breathe() {
        let mut scene = Scene::shipped("yura.vrm", crate::silk::CustomAvatar);
        scene.frame(STEP_S);
        for _ in 0..120 {
            scene.frame(STEP_S);
            assert_eq!(scene.pitch(), 0.);
        }
        assert!(scene.response().breathing(), "the cages still read it");
    }

    #[test]
    fn breathing_never_allocates_once_warm() {
        for (label, scene) in Scene::both() {
            let Scene { mut app, rig, .. } = scene;
            let world = app.world_mut();
            let mut restore = IntoSystem::into_system(crate::locomotion::restore_clip);
            let mut system = IntoSystem::into_system(breathe);
            restore.initialize(world);
            system.initialize(world);
            let mut frame = |world: &mut World, i: u32| {
                world
                    .resource_mut::<Time>()
                    .advance_by(Duration::from_secs_f32(STEP_S));
                let velocity = if i % 400 < 200 { RUN } else { Vec3::ZERO };
                world
                    .get_mut::<Response>(rig)
                    .unwrap()
                    .step(velocity, Vec3::Z);
                restore.run((), world).unwrap();
                system.run((), world).unwrap();
            };
            (0..32).for_each(|i| frame(world, i));
            let used = crate::heap::allocs(|| (32..1232).for_each(|i| frame(world, i)));
            assert_eq!(used, 0, "{label}");
        }
    }
}
