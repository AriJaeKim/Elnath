//! Test-only heap counter and a headless copy of a shipped avatar's springs.
//! The plugin's own solver runs on them, with no renderer or GPU.
use super::{Response, load, restore};
use bevy::{
    ecs::{reflect::ReflectComponent, schedule::SingleThreadedExecutor},
    prelude::*,
    transform::{
        TransformPlugin,
        systems::{propagate_parent_transforms, sync_simple_transforms},
    },
};
use bevy_vrm1::{
    prelude::{ColliderShape, RestTransform, SpringJointProps, SpringRoot, VrmSystemSets},
    vrm::spring_bone::VrmSpringBonePlugin,
};
use std::{
    alloc::{GlobalAlloc, Layout, System as Heap},
    cell::Cell,
    time::{Duration, Instant},
};

thread_local! {
    // Const and without Drop, so the allocator can use it at any time.
    // Per thread, so parallel tests do not count each other.
    static ALLOCS: Cell<u64> = const { Cell::new(0) };
}

/// Forwards to the system allocator. Linked into this unit test binary only.
struct Counting;

// SAFETY: every call goes to the system allocator with unchanged arguments.
// Counting touches only an integer cell and never allocates or unwinds.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOCS.set(ALLOCS.get() + 1);
        unsafe { Heap.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { Heap.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        ALLOCS.set(ALLOCS.get() + 1);
        unsafe { Heap.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static COUNTING: Counting = Counting;

/// Allocations and reallocations this thread made during `run`.
pub(super) fn allocs(run: impl FnOnce()) -> u64 {
    let before = ALLOCS.get();
    run();
    ALLOCS.get() - before
}

// The parts of VRMC_springBone the shipped file fills in. The plugin keeps
// its own reader private.
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct Springs {
    colliders: Vec<Collider>,
    collider_groups: Vec<ColliderGroup>,
    springs: Vec<Spring>,
}

#[derive(serde::Deserialize)]
struct Collider {
    node: usize,
    shape: ColliderShape,
}

#[derive(serde::Deserialize)]
struct ColliderGroup {
    colliders: Vec<usize>,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct Spring {
    joints: Vec<Joint>,
    #[serde(default)]
    collider_groups: Vec<usize>,
    center: Option<usize>,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct Joint {
    node: usize,
    drag_force: f32,
    gravity_dir: [f32; 3],
    gravity_power: f32,
    hit_radius: f32,
    stiffness: f32,
}

/// Everything from the wind load to its restore, which brackets the solver.
#[derive(Resource)]
struct Meter {
    began: Instant,
    allocs: u64,
    spent: Duration,
    heap: u64,
}

pub(super) struct Rig {
    pub app: App,
    pub root: Entity,
    /// Chain heads in file order.
    pub chains: Vec<Entity>,
    pub joints: Vec<Entity>,
}

impl Rig {
    pub fn yura() -> Self {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../assets/avatars/yura.vrm");
        let bytes = std::fs::read(path).unwrap();
        // A GLB opens with a 12-byte header, then the JSON chunk length and kind.
        let end = 20 + u32::from_le_bytes(bytes[12..16].try_into().unwrap()) as usize;
        let json: serde_json::Value = serde_json::from_slice(&bytes[20..end]).unwrap();
        let springs: Springs =
            serde_json::from_value(json["extensions"]["VRMC_springBone"].clone()).unwrap();

        let mut app = App::new();
        app.init_resource::<Time>()
            .insert_resource(Meter {
                began: Instant::now(),
                allocs: 0,
                spent: Duration::ZERO,
                heap: 0,
            })
            .add_plugins((TransformPlugin, VrmSpringBonePlugin));
        super::register(&mut app);
        app.add_systems(
            PostUpdate,
            (
                (sync_simple_transforms, propagate_parent_transforms)
                    .chain()
                    .in_set(VrmSystemSets::PropagateAfterExpressions)
                    .after(TransformSystems::Propagate),
                (sync_simple_transforms, propagate_parent_transforms)
                    .chain()
                    .after(stop),
                start
                    .after(VrmSystemSets::PropagateAfterExpressions)
                    .before(load),
                stop.after(restore).after(VrmSystemSets::SpringBone),
            ),
        )
        .edit_schedule(PostUpdate, |s| {
            s.set_executor(SingleThreadedExecutor::new());
        });

        let nodes = json["nodes"].as_array().unwrap();
        let world = app.world_mut();
        let root = world
            .spawn((Response::default(), Transform::default()))
            .id();
        let entities: Vec<_> = nodes
            .iter()
            .map(|node| {
                let v = |key: &str| {
                    serde_json::from_value::<Vec<f32>>(node[key].clone()).unwrap_or_default()
                };
                let rest = Transform {
                    translation: v("translation")
                        .try_into()
                        .map_or(Vec3::ZERO, Vec3::from_array),
                    rotation: v("rotation")
                        .try_into()
                        .map_or(Quat::IDENTITY, Quat::from_array),
                    scale: v("scale").try_into().map_or(Vec3::ONE, Vec3::from_array),
                };
                world.spawn((rest, RestTransform(rest))).id()
            })
            .collect();
        for (node, &entity) in nodes.iter().zip(&entities) {
            for child in node["children"].as_array().into_iter().flatten() {
                let child = entities[child.as_u64().unwrap() as usize];
                world.entity_mut(child).insert(ChildOf(entity));
            }
        }
        for &entity in &entities {
            if !world.entity(entity).contains::<ChildOf>() {
                world.entity_mut(entity).insert(ChildOf(root));
            }
        }

        let mut rig = Self {
            app,
            root,
            chains: Vec::new(),
            joints: Vec::new(),
        };
        for spring in &springs.springs {
            let mut chain = SpringRoot::default();
            for (i, joint) in spring.joints.iter().enumerate() {
                let entity = entities[joint.node];
                rig.app
                    .world_mut()
                    .entity_mut(entity)
                    .insert(SpringJointProps {
                        drag_force: joint.drag_force,
                        gravity_dir: joint.gravity_dir.into(),
                        gravity_power: joint.gravity_power,
                        hit_radius: joint.hit_radius,
                        stiffness: joint.stiffness,
                    });
                chain.joints.0.push(entity);
                if let Some(next) = spring.joints.get(i + 1) {
                    rig.give_state(entity, entities[next.node]);
                }
            }
            for &group in &spring.collider_groups {
                for &i in &springs.collider_groups[group].colliders {
                    let collider = &springs.colliders[i];
                    chain
                        .colliders
                        .0
                        .push((entities[collider.node], collider.shape));
                }
            }
            assert!(spring.center.is_none());
            let head = chain.joints.0[0];
            rig.chains.push(head);
            rig.joints.extend(&chain.joints.0);
            rig.app.world_mut().entity_mut(head).insert(chain);
        }
        rig
    }

    // The plugin keeps this component private, but registers it for reflection.
    fn give_state(&mut self, head: Entity, tail: Entity) {
        let world = self.app.world_mut();
        let rest = *world.get::<Transform>(head).unwrap();
        assert_eq!(world.get::<ChildOf>(tail).unwrap().parent(), head);
        let bone = world.get::<Transform>(tail).unwrap().translation;
        let registry = world.resource::<AppTypeRegistry>().clone();
        let registry = registry.read();
        let kind = registry
            .get_with_type_path("bevy_vrm1::vrm::spring_bone::SpringJointState")
            .unwrap();
        let mut state = kind.data::<ReflectDefault>().unwrap().default();
        let fields = state.reflect_mut().as_struct().unwrap();
        let mut set = |name: &str, value: &dyn PartialReflect| {
            fields.field_mut(name).unwrap().apply(value);
        };
        set("bone_axis", &bone.normalize());
        set("bone_length", &bone.length());
        set("initial_local_matrix", &rest.to_matrix());
        set("initial_local_rotation", &rest.rotation);
        kind.data::<ReflectComponent>().unwrap().insert(
            &mut world.entity_mut(head),
            state.as_partial_reflect(),
            &registry,
        );
    }

    /// One 60 Hz frame.
    pub fn tick(&mut self) {
        self.app
            .world_mut()
            .resource_mut::<Time>()
            .advance_by(Duration::from_secs_f32(super::STEP_S));
        self.app.update();
    }

    /// Mean microseconds and allocations per frame over `frames`.
    pub fn cost(&mut self, frames: u32, mut pose: impl FnMut(&mut Self, u32)) -> (f64, f64) {
        let mut meter = self.app.world_mut().resource_mut::<Meter>();
        (meter.spent, meter.heap) = (Duration::ZERO, 0);
        for frame in 0..frames {
            pose(self, frame);
            self.tick();
        }
        let meter = self.app.world().resource::<Meter>();
        (
            meter.spent.as_secs_f64() * 1e6 / f64::from(frames),
            meter.heap as f64 / f64::from(frames),
        )
    }

    /// A 4.5 m/s run in a circle with a vertical bob.
    pub fn run(&mut self, frame: u32) {
        let t = frame as f32 * super::STEP_S;
        let mut body = self
            .app
            .world_mut()
            .get_mut::<Transform>(self.root)
            .unwrap();
        *body = Transform::from_xyz(
            3. * (1.5 * t).cos(),
            0.04 * (15. * t).sin(),
            3. * (1.5 * t).sin(),
        )
        .with_rotation(Quat::from_rotation_y(-1.5 * t));
    }
}

fn start(mut meter: ResMut<Meter>) {
    meter.allocs = ALLOCS.get();
    meter.began = Instant::now();
}

fn stop(mut meter: ResMut<Meter>) {
    let spent = meter.began.elapsed();
    meter.spent += spent;
    meter.heap += ALLOCS.get() - meter.allocs;
}

#[test]
#[ignore = "benchmark, run in release"]
fn spring_cost() {
    let mut rig = Rig::yura();
    println!("{} chains, {} joints", rig.chains.len(), rig.joints.len());
    let still = |_: &mut Rig, _| {};
    rig.cost(1200, still);
    let rest = rig.cost(6000, still);
    rig.cost(120, Rig::run);
    let motion = rig.cost(6000, |rig, i| rig.run(i + 120));
    rig.app
        .world_mut()
        .spawn((Camera3d::default(), Transform::from_xyz(0., 0., 60.)));
    rig.cost(120, Rig::run);
    let far = rig.cost(6000, |rig, i| rig.run(i + 120));
    println!("us and allocations per frame: rest {rest:.2?}, motion {motion:.2?}, far {far:.2?}");
}
