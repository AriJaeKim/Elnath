use super::*;
use crate::{
    Player, RegionJournal,
    live::tests::{client, connect, frame, hold, press, sim},
    locomotion::{
        self, Joint, STEP_S, Take, WALK_MPS,
        hand_pose::{Action, Hands},
        test_rig,
    },
    online::{Snapshot, deliver},
};
use bevy::ecs::system::RunSystemOnce;
use bevy_vrm1::prelude::{LeftHandBoneEntity, RightHandBoneEntity};
use elnath_core::{Item, ItemKind, Maker, Skill};

// Model-space upper arm, elbow and wrist from the two public VRM bind poses.
const ASTER: [Vec3; 3] = [
    Vec3::new(0.165, 1.26, 0.),
    Vec3::new(0.426, 1.26, 0.),
    Vec3::new(0.658, 1.26, 0.),
];
const YURA: [Vec3; 3] = [
    Vec3::new(0.11539, 1.30085, -0.02919),
    Vec3::new(0.33525, 1.30085, -0.02919),
    Vec3::new(0.55416, 1.30185, -0.02929),
];

fn traveler(world: &mut World, [upper, elbow, wrist]: [Vec3; 3]) -> Entity {
    let player = world
        .query_filtered::<Entity, With<Player>>()
        .single(world)
        .unwrap();
    let [root, ..] = test_rig(world, player);
    let mut rig = world.entity_mut(root).take::<Skeleton>().unwrap();
    for (side, sign) in rig.sides.iter_mut().zip([1., -1.]) {
        let hand = world.spawn_empty().id();
        let mirror = Vec3::new(sign, 1., 1.);
        let mut bind = |entity: Entity, parent: Entity, at: Vec3, origin: Vec3| {
            let model = Transform::from_translation(mirror * at);
            let rest = Transform::from_translation(mirror * (at - origin));
            world.entity_mut(entity).insert((ChildOf(parent), rest));
            Joint {
                entity,
                model,
                rest,
            }
        };
        side.arm = bind(side.arm.entity, root, upper, Vec3::ZERO);
        side.elbow = bind(side.elbow.entity, side.arm.entity, elbow, upper);
        side.wrist = Some(bind(hand, side.elbow.entity, wrist, elbow));
    }
    let wrists = rig.sides.map(|s| s.wrist.unwrap());
    world.entity_mut(root).insert((
        PlayerRig,
        LeftHandBoneEntity(wrists[0].entity),
        RightHandBoneEntity(wrists[1].entity),
    ));
    rig.hands = Hands::bind(&world.entity(root), |e| {
        wrists.into_iter().find(|j| j.entity == e)
    });
    world.entity_mut(root).insert(rig);
    root
}

fn scene(arm: [Vec3; 3]) -> (App, Entity) {
    let mut app = App::new();
    app.add_plugins(TransformPlugin)
        .init_resource::<Assets<Mesh>>()
        .init_resource::<Assets<Paint>>()
        .init_resource::<Assets<StandardMaterial>>()
        .insert_resource(crate::Valley {
            id: crate::REGION,
            ground: crate::HeightMap::new(9, 9, 1.),
            houses: vec![],
        });
    locomotion::register(&mut app);
    app.world_mut()
        .spawn((Player, Transform::from_xyz(4., 0., 4.)));
    let root = traveler(app.world_mut(), arm);
    app.update();
    (app, root)
}

fn pickup(world: &mut World, root: Entity, held: Held) {
    world
        .get_mut::<Response>(root)
        .unwrap()
        .gait
        .hands
        .carry(held);
}

fn advance_hands(world: &mut World, root: Entity, dt: f32) {
    world
        .get_mut::<Response>(root)
        .unwrap()
        .gait
        .hands
        .advance(&default(), dt);
}

fn visible(world: &mut World) -> Option<Held> {
    let mut query = world.query::<(&CarriedProp, &Transform, &GlobalTransform, &Visibility)>();
    let mut shown = None;
    for (prop, local, global, visibility) in query.iter(world) {
        if *visibility != Visibility::Hidden {
            assert!(shown.replace(prop.0).is_none());
            assert_eq!(*global, GlobalTransform::from(*local));
            assert!(local.rotation.is_normalized() && local.translation.is_finite());
        }
    }
    shown
}

#[test]
fn sockets_match_an_independent_rotated_parent_and_flexed_wrist_within_point_one_mm() {
    let (app, root) = scene(ASTER);
    let mut rig = app.world().get::<Skeleton>(root).unwrap().without_hands();
    for (i, sign) in [1., -1.].into_iter().enumerate() {
        let mut wrist = rig.sides[i].wrist.unwrap();
        let roll = Quat::from_rotation_x(sign * 1.27);
        wrist.model.rotation = roll;
        rig.sides[i].wrist = Some(wrist);
        for scale in [0.75, 1., 1.5] {
            for yaw in [-1.5, 0., 2.1] {
                let parent = Quat::from_rotation_y(yaw) * Quat::from_rotation_z(-0.83);
                let origin = Vec3::new(4., -2., 7.) + parent * (wrist.model.translation * scale);
                for flex in [-0.4, 0., 0.29] {
                    let posed = parent * Quat::from_rotation_z(flex);
                    let world = Transform::from_translation(origin)
                        .with_rotation(posed * roll)
                        .with_scale(Vec3::splat(scale));
                    let offset = Vec2::new(0.085, 0.03);
                    let frame = rig.grip_frame(i, offset, |_| Some(world.into())).unwrap();
                    let expected =
                        origin + posed * (Vec3::new(sign * offset.x, -offset.y, 0.) * scale);
                    assert!(frame.position.distance(expected) <= 0.0001);
                    assert!((frame.rotation * Vec3::X).distance(posed * (sign * Vec3::X)) < 1e-5);
                    assert!((frame.rotation * Vec3::Y).distance(posed * Vec3::NEG_Y) < 1e-5);
                    assert!(Mat3::from_quat(frame.rotation).determinant() > 0.9999);
                }
            }
        }
    }
    for bad in [
        Transform::from_scale(Vec3::new(1., 1., 0.)),
        Transform::from_translation(Vec3::NAN),
    ] {
        assert!(
            rig.grip_frame(1, TOOL_GRIP_M, |_| Some(bad.into()))
                .is_none()
        );
    }
    assert!(rig.grip_frame(1, TOOL_GRIP_M, |_| None).is_none());
    assert!(frame_rotation(Vec3::ONE, Vec3::ONE).is_none());
    rig.sides[1].wrist.as_mut().unwrap().model.scale.y = 0.;
    assert!(
        rig.grip_frame(1, TOOL_GRIP_M, |_| Some(default()))
            .is_none()
    );
}

#[test]
fn startup_keeps_one_closed_vertex_painted_mesh_per_grip() {
    use bevy::mesh::VertexAttributeValues::{Float32x2, Float32x4};

    let (mut app, _) = scene(ASTER);
    let world = app.world_mut();
    let mut props = world.query::<(&CarriedProp, &Mesh3d, &MeshMaterial3d<Paint>)>();
    let meshes = world.resource::<Assets<Mesh>>();
    let mut batches = [0; 2];
    let mut material = None;
    for (prop, handle, paint) in props.iter(world) {
        assert_eq!(*material.get_or_insert(paint.0.id()), paint.0.id());
        let mesh = meshes.get(handle).unwrap();
        assert!(mesh.indices().is_none());
        assert_eq!(
            mesh.primitive_topology(),
            bevy::mesh::PrimitiveTopology::TriangleList
        );
        let triples = |attr| mesh.attribute(attr).unwrap().as_float3().unwrap();
        let points = triples(Mesh::ATTRIBUTE_POSITION);
        let normals = triples(Mesh::ATTRIBUTE_NORMAL);
        let Some(Float32x2(uv)) = mesh.attribute(Mesh::ATTRIBUTE_UV_0) else {
            panic!("missing UVs")
        };
        let Some(Float32x4(colors)) = mesh.attribute(Mesh::ATTRIBUTE_COLOR) else {
            panic!("missing paint")
        };
        for len in [normals.len(), uv.len(), colors.len()] {
            assert_eq!(len, points.len());
        }
        let (slot, triangles) = match prop.0 {
            Held::Tool => (0, 60),
            Held::Bundle => (1, 84 + 2 * 12),
        };
        batches[slot] += 1;
        assert_eq!(points.len(), triangles * 3);
        // Every fitting is a convex 12-triangle shell. A matching normal
        // alone would also accept a completely inside-out solid.
        for solid in points.as_chunks::<36>().0 {
            let centre = solid.iter().copied().map(Vec3::from).sum::<Vec3>() / 36.;
            for &[a, b, c] in solid.as_chunks::<3>().0 {
                let [a, b, c] = [a, b, c].map(Vec3::from);
                assert!((b - a).cross(c - a).dot(a - centre) > 0.);
            }
        }
        // Brush splits vertices at every face. Pair edges by position to
        // detect cracks, duplicate facets and inconsistent winding.
        let mut edges = std::collections::HashSet::new();
        for i in (0..points.len()).step_by(3) {
            let [a, b, c] = [i, i + 1, i + 2].map(|j| Vec3::from(points[j]));
            let face = (b - a).cross(c - a);
            assert!(face.is_finite() && face.length() > 1e-8);
            let [u, v, w] = [i, i + 1, i + 2].map(|j| Vec2::from(uv[j]));
            assert!((v - u).perp_dot(w - u).abs() > 1e-8);
            for j in 0..3 {
                let normal = Vec3::from(normals[i + j]);
                assert!(normal.is_normalized() && normal.dot(face.normalize()) > 0.99999);
                assert!(Vec2::from(uv[i + j]).is_finite());
                let key = |k: usize| points[i + k].map(f32::to_bits);
                assert!(edges.insert((key(j), key((j + 1) % 3))));
            }
        }
        assert!(edges.iter().all(|&(a, b)| edges.contains(&(b, a))));
        match prop.0 {
            Held::Tool => {
                // The first solid is the shaft through the wrist socket.
                for &[x, y, z] in &points[..36] {
                    assert!((x.abs() - 0.013).abs() < 1e-6 && (y.abs() - 0.013).abs() < 1e-6);
                    assert!((z + 0.090).abs() < 1e-6 || (z - 0.174).abs() < 1e-6);
                }
                for solid in points[36..].as_chunks::<36>().0 {
                    assert!(
                        solid.iter().all(|p| p[2] <= -0.08299)
                            || solid.iter().all(|p| p[2] >= 0.12199)
                    );
                }
                let polished = Color::srgb_u8(0xbf, 0xc9, 0xcf).to_linear().to_f32_array();
                assert_eq!(colors.iter().filter(|&&c| c == polished).count(), 6);
                for ((p, n), c) in points.iter().zip(normals).zip(colors) {
                    assert_eq!(*c == polished, p[0] == 0.070 && n[0] > 0.99);
                }
            }
            Held::Bundle => {
                assert!(points.iter().all(|p| p[1] >= 0.));
                // The middle reed spans both palm centres at every tested reach.
                for &[x, y, z] in &points[36..72] {
                    assert!((x.abs() - 0.2015).abs() < 1e-6 && (z.abs() - 0.0155).abs() < 1e-6);
                    assert!((y - 0.0005).abs() < 1e-6 || (y - 0.0315).abs() < 1e-6);
                }
                for (pair, sign) in points[180..].as_chunks::<72>().0.iter().zip([-1., 1.]) {
                    let (strap, pad) = pair.split_at(36);
                    let crown = strap.iter().map(|p| p[1]).fold(0_f32, f32::max);
                    let reed_top = points[..180].iter().map(|p| p[1]).fold(0_f32, f32::max);
                    for &[x, y, z] in pad {
                        assert!(y < crown && (z.abs() - 0.032).abs() < 1e-6);
                        let half_width = if (y - reed_top).abs() < 1e-6 {
                            0.019
                        } else {
                            assert!((y - 0.067).abs() < 1e-6);
                            0.014
                        };
                        assert!(((x * sign - 0.095).abs() - half_width).abs() < 1e-6);
                    }
                    for &[x, y, z] in strap {
                        assert!(((x * sign - 0.095).abs() - 0.009).abs() < 1e-6);
                        assert!(y == 0. || y == 0.068);
                        let width = if y < 1e-6 { 0.055 } else { 0.041 };
                        assert!((z.abs() - width).abs() < 1e-6);
                    }
                }
            }
        }
    }
    assert_eq!(batches, [1, 1]);
}

#[test]
fn the_hammer_handle_is_seated_in_its_fittings() {
    let mut kit = Kit::default();
    kit.shape("smith's hammer", Finish::Plaster, tool);
    let mesh = kit.0.pop().unwrap().mesh;
    let points = mesh
        .attribute(Mesh::ATTRIBUTE_POSITION)
        .and_then(|values| values.as_float3())
        .unwrap();
    // One box of twelve triangles per part, in the order `tool` draws them.
    assert_eq!(points.len(), 5 * 36);
    let [handle, cap, ferrule, head, collar] = std::array::from_fn(|i| {
        points[i * 36..][..36]
            .iter()
            .fold([Vec3::INFINITY, Vec3::NEG_INFINITY], |[low, high], &p| {
                [low.min(p.into()), high.max(p.into())]
            })
    });
    let holds =
        |[low, high]: [Vec3; 2], x: f32, y: f32| low.x < x && low.y < y && high.x > x && high.y > y;
    // The handle is thinner than every fitting it enters.
    for fitting in [cap, ferrule, head, collar] {
        for end in handle {
            assert!(holds(fitting, end.x, end.y), "{handle:?} {fitting:?}");
        }
    }
    // Both ends are buried, so no wood shows past the metal.
    assert!(cap[0].z < handle[0].z && handle[0].z < cap[1].z);
    for block in [head, collar] {
        assert!(block[0].z < handle[1].z && handle[1].z < block[1].z);
    }
    // The ferrule meets the collar with no gap and no overlap.
    assert!(
        (ferrule[1].z - collar[0].z).abs() < 1e-6,
        "{ferrule:?} {collar:?}"
    );
}

#[test]
fn only_the_tool_survives_loss_of_the_left_wrist() {
    let (mut app, root) = scene(ASTER);
    app.world_mut().get_mut::<Skeleton>(root).unwrap().sides[0].wrist = None;
    for (held, expected) in [(Held::Bundle, None), (Held::Tool, Some(Held::Tool))] {
        pickup(app.world_mut(), root, held);
        advance_hands(app.world_mut(), root, 0.4);
        app.update();
        assert_eq!(visible(app.world_mut()), expected);
    }
    let world = app.world_mut();
    let wrist = world.get::<Skeleton>(root).unwrap().sides[1].wrist.unwrap();
    let hand = world.get::<GlobalTransform>(wrist.entity).unwrap();
    let grip = hand.transform_point(Vec3::new(-TOOL_GRIP_M.x, -TOOL_GRIP_M.y, 0.));
    let across = hand.affine().transform_vector3(Vec3::Z).normalize();
    let hammer = world
        .query::<(&CarriedProp, &Transform)>()
        .iter(world)
        .find(|(p, _)| p.0 == Held::Tool)
        .unwrap()
        .1;
    assert!(hammer.translation.distance(grip) <= 0.0001);
    assert!((hammer.rotation * Vec3::Z).distance(across) < 1e-5);
    app.world_mut().get_mut::<Skeleton>(root).unwrap().sides[1].wrist = None;
    app.update();
    assert_eq!(visible(app.world_mut()), None);
    pickup(app.world_mut(), root, Held::Bundle);
    advance_hands(app.world_mut(), root, 0.4);
    app.update();
    assert_eq!(visible(app.world_mut()), None);
}

#[test]
fn bundle_requires_two_successful_solves_on_this_frame() {
    for index in 0..2 {
        let (mut app, root) = scene(YURA);
        pickup(app.world_mut(), root, Held::Bundle);
        advance_hands(app.world_mut(), root, 0.4);
        app.update();
        assert_eq!(visible(app.world_mut()), Some(Held::Bundle));
        // Leave both wrist sockets intact but collapse one upper arm.
        let world = app.world_mut();
        let mut rig = world.get_mut::<Skeleton>(root).unwrap();
        let side = &mut rig.sides[index];
        side.elbow.model.translation = side.arm.model.translation;
        app.update();
        assert_eq!(visible(app.world_mut()), None);
        let world = app.world();
        let other = world.get::<Skeleton>(root).unwrap().sides[1 - index];
        assert_eq!(
            world.get::<Transform>(other.elbow.entity).unwrap().rotation,
            Quat::IDENTITY
        );
    }
}

#[test]
fn bundle_pickup_interruption_resume_and_release_are_continuous() {
    for (name, arm) in [("Yura", YURA), ("Aster", ASTER)] {
        let (mut app, root) = scene(arm);
        let sides = app.world().get::<Skeleton>(root).unwrap().sides;
        // Start from hanging arms, like the bundled idle clip.
        app.world_mut()
            .run_system_once(locomotion::restore_clip)
            .unwrap();
        for (side, sign) in sides.iter().zip([1., -1.]) {
            app.world_mut()
                .get_mut::<Transform>(side.arm.entity)
                .unwrap()
                .rotation = Quat::from_rotation_z(-sign * 1.3);
        }
        app.update();
        let sample = |world: &World| {
            sides.map(|side| {
                let wrist = side.wrist.unwrap();
                let rotations = [side.arm, side.elbow, wrist]
                    .map(|j| world.get::<Transform>(j.entity).unwrap().rotation);
                let point = world
                    .get::<GlobalTransform>(wrist.entity)
                    .unwrap()
                    .translation();
                (rotations, point)
            })
        };
        let mut previous = sample(app.world());
        let rest = previous;
        let mut peak_deg = 0_f32;
        let mut peak_m = 0_f32;
        pickup(app.world_mut(), root, Held::Bundle);
        for tick in 0..125 {
            if tick > 0 {
                let action = Action {
                    walk: f32::from(tick < 75),
                    striking: (25..50).contains(&tick),
                    ..default()
                };
                app.world_mut()
                    .get_mut::<Response>(root)
                    .unwrap()
                    .gait
                    .hands
                    .advance(&action, STEP_S);
            }
            app.update();
            let current = sample(app.world());
            for ((before, from), (after, to)) in previous.into_iter().zip(current) {
                for (a, b) in before.into_iter().zip(after) {
                    peak_deg = peak_deg.max(a.angle_between(b).to_degrees());
                }
                peak_m = peak_m.max(from.distance(to));
            }
            previous = current;
            match tick {
                0 | 25 | 50 | 124 => assert_eq!(visible(app.world_mut()), None),
                24 | 74 => assert_eq!(visible(app.world_mut()), Some(Held::Bundle)),
                _ => {}
            }
            if matches!(tick, 49 | 124) {
                for ((turns, wrist), (initial, origin)) in current.into_iter().zip(rest) {
                    assert!(wrist.distance(origin) < 0.0001);
                    for i in 0..2 {
                        assert!(turns[i].angle_between(initial[i]) < 0.001);
                    }
                }
            }
        }
        eprintln!("{name} peak per tick: {peak_deg:.2} deg, {peak_m:.4} m");
        assert!(
            peak_deg < 12. && peak_m < 0.065,
            "{name}: {peak_deg} deg, {peak_m} m"
        );
    }
}

#[test]
fn walking_out_of_a_wave_hides_both_props_until_the_arm_is_free() {
    for held in [Held::Bundle, Held::Tool] {
        let (mut app, root) = scene(YURA);
        pickup(app.world_mut(), root, held);
        let mut fading = 0;
        for tick in 0..90 {
            let mut response = app.world_mut().get_mut::<Response>(root).unwrap();
            let gait = &mut response.gait;
            if tick == 0 {
                gait.gestures.ask(Take::Wave);
            }
            let walking = tick >= 30;
            let velocity = if walking {
                Vec3::Z * WALK_MPS
            } else {
                Vec3::ZERO
            };
            gait.advance(velocity, Vec3::ZERO, 0., 0., None);
            let overlay = gait.gestures.sample(default());
            if walking && overlay.is_some() {
                assert!(gait.gestures.playing().is_none());
                fading += 1;
            }
            app.update();
            if !walking || overlay.is_some() {
                assert_eq!(visible(app.world_mut()), None, "{held:?}, tick {tick}");
            }
        }
        assert!(fading > 10);
        assert_eq!(visible(app.world_mut()), Some(held));
    }
}

#[test]
fn bundle_rests_across_both_upturned_palms_and_restores_the_clip() {
    let (mut app, root) = scene(ASTER);
    let sides = app.world().get::<Skeleton>(root).unwrap().sides;
    let clip = Quat::from_rotation_x(0.13);
    // Restore first, then supply an unkeyed clip sample.
    app.world_mut()
        .run_system_once(locomotion::restore_clip)
        .unwrap();
    for side in sides {
        for j in [side.arm, side.elbow] {
            app.world_mut()
                .get_mut::<Transform>(j.entity)
                .unwrap()
                .rotation = clip;
        }
    }
    pickup(app.world_mut(), root, Held::Bundle);
    advance_hands(app.world_mut(), root, 0.4);
    app.update();
    assert_eq!(visible(app.world_mut()), Some(Held::Bundle));
    let world = app.world_mut();
    let pose = *world
        .query::<(&CarriedProp, &Transform)>()
        .iter(world)
        .find(|(p, _)| p.0 == Held::Bundle)
        .unwrap()
        .1;
    let rig = world.get::<Skeleton>(root).unwrap();
    for (i, out) in [1., -1.].into_iter().enumerate() {
        let frame = rig
            .grip_frame(i, BUNDLE_GRIP_M, |e| {
                world.get::<GlobalTransform>(e).copied()
            })
            .unwrap();
        assert!((frame.rotation * Vec3::Y).y > 0.85);
        // Flexion alone (12 degrees around Z) cannot supply this axial roll.
        let wrist = world
            .get::<Transform>(sides[i].wrist.unwrap().entity)
            .unwrap();
        assert!(wrist.rotation.x.abs() > 0.1);
        let point = pose.rotation.inverse() * (frame.position - pose.translation);
        assert!((0.04..0.19).contains(&(point.x * out)), "{point}");
        assert!(point.yz().length() < 0.0001);
        let elbow = world
            .get::<GlobalTransform>(sides[i].elbow.entity)
            .unwrap()
            .translation();
        assert!(elbow.y < frame.position.y && (elbow.x - 4.) * out > 0.16);
    }
    world.run_system_once(locomotion::restore_clip).unwrap();
    for side in sides {
        for j in [side.arm, side.elbow] {
            assert_eq!(world.get::<Transform>(j.entity).unwrap().rotation, clip);
        }
    }
}

#[test]
fn warmed_pose_ik_and_attachment_allocate_nothing_and_keep_two_roots() {
    let (mut app, root) = scene(ASTER);
    let world = app.world_mut();
    let mut restore = IntoSystem::into_system(locomotion::restore_clip);
    let mut pose = IntoSystem::into_system(locomotion::pose);
    let mut attach = IntoSystem::into_system(attach);
    restore.initialize(world);
    pose.initialize(world);
    attach.initialize(world);
    let mut step = |world: &mut World| {
        restore.run((), world).unwrap();
        pose.run((), world).unwrap();
        attach.run((), world).unwrap();
    };
    let mut pool = world.query_filtered::<(Entity, &Mesh3d, &MeshMaterial3d<Paint>, Option<&ChildOf>), With<CarriedProp>>();
    let mut roots = |world: &World| {
        pool.iter(world)
            .map(|(e, mesh, paint, parent)| {
                assert!(parent.is_none());
                (e, mesh.0.id(), paint.0.id())
            })
            .collect::<Vec<_>>()
    };
    let initial = roots(world);
    assert_eq!(initial.len(), 2);
    assert_ne!(initial[0].1, initial[1].1);
    assert_eq!(initial[0].2, initial[1].2);
    assert_eq!(visible(world), None);
    pickup(world, root, Held::Bundle);
    advance_hands(world, root, 0.4);
    for _ in 0..8 {
        step(world);
    }
    assert_eq!(visible(world), Some(Held::Bundle));
    let start = std::time::Instant::now();
    assert_eq!(
        crate::heap::allocs(|| {
            for _ in 0..10_000 {
                step(world);
            }
        }),
        0
    );
    eprintln!("10,000 warmed steps: {:?}", start.elapsed());
    for i in 0..1_000 {
        let held = [Held::Tool, Held::Bundle][i % 2];
        pickup(world, root, held);
        advance_hands(world, root, 0.4);
        step(world);
        assert_eq!(visible(world), Some(held));
        advance_hands(world, root, 1.25);
        step(world);
        assert_eq!(visible(world), None);
        assert_eq!(roots(world), initial);
    }
}

// Both live fixtures return after Startup. Run the same builder once here.
fn equip(app: &mut App) -> Entity {
    app.add_plugins(TransformPlugin);
    crate::secondary::register(app);
    app.world_mut().run_system_once(unpack).unwrap();
    traveler(app.world_mut(), ASTER)
}

#[test]
fn solo_gather_and_craft_change_only_presentation() {
    use KeyCode::*;
    let mut plain = client();
    let mut posed = client();
    equip(&mut posed);
    for app in [&mut plain, &mut posed] {
        let world = app.world_mut();
        world
            .query::<&mut crate::Chase>()
            .single_mut(world)
            .unwrap()
            .yaw = 0.;
    }
    // Seed 42, clay and reed to the cottage.
    for (key, quarters) in [
        (KeyF, 5),
        (KeyA, 14),
        (KeyS, 11),
        (KeyF, 5),
        (KeyW, 11),
        (KeyD, 9),
        (KeyW, 2),
        (KeyC, 8),
    ] {
        for app in [&mut plain, &mut posed] {
            hold(app, key, quarters);
            if key == KeyF {
                // Allow the two-handed reach to settle after confirmation.
                frame(app, 150);
            }
        }
        if key == KeyF || key == KeyC {
            assert_eq!(
                visible(posed.world_mut()),
                Some(if key == KeyF {
                    Held::Bundle
                } else {
                    Held::Tool
                })
            );
        }
    }
    assert_eq!(
        sim(&posed).inventory(0).unwrap().items()[0].kind,
        ItemKind::Pot
    );
    let saves = [&plain, &posed].map(|app| {
        let journal = app.world().resource::<RegionJournal>();
        (
            journal.sim().digest().unwrap(),
            journal.sim().save().unwrap(),
            journal.as_ref().save().unwrap(),
        )
    });
    assert_eq!(saves[0], saves[1]);
    crate::live::tests::assert_replay(&posed);
}

#[test]
fn connected_owner_confirmations_ignore_duplicates_rejections_and_orders() {
    let atlas = elnath_sim::Atlas::new(crate::REGION.seed, 1, elnath_worldgen::generate).unwrap();
    let (mut app, _server) = connect(atlas, "en-US");
    let root = equip(&mut app);
    frame(&mut app, 0);
    // The server is paused. Let each received result pass the full reach so
    // even an erroneous pickup from a duplicate would become visible.
    let receive = |app: &mut App| {
        frame(app, 17);
        advance_hands(app.world_mut(), root, 0.4);
        frame(app, 0);
    };
    deliver(&mut app, |owner| {
        owner.rejected = Some(elnath_net::Rejection {
            seq: 1,
            tick: 1,
            reason: "missing materials".into(),
        });
    });
    receive(&mut app);
    assert!(app.world().resource::<Snapshot>().owner.rejected.is_some());
    assert_eq!(visible(app.world_mut()), None);
    deliver(&mut app, |owner| {
        owner.rejected = None;
        owner.skills.practise(Skill::Smithing); // An order leaves no new item.
    });
    receive(&mut app);
    assert!(
        app.world()
            .resource::<Snapshot>()
            .owner
            .skills
            .xp(Skill::Smithing)
            > 0
    );
    assert_eq!(visible(app.world_mut()), None);
    for held in [Held::Bundle, Held::Tool] {
        deliver(&mut app, |owner| {
            let (skill, item) = match held {
                Held::Bundle => (Skill::Foraging, Item::raw(ItemKind::Reed)),
                Held::Tool => (
                    Skill::Smithing,
                    Item::crafted(ItemKind::Blade, Maker::Actor(0), 2, 0, 0),
                ),
            };
            owner.skills.practise(skill);
            owner.inventory.add(item).unwrap();
        });
        receive(&mut app);
        assert_eq!(visible(app.world_mut()), Some(held));
        advance_hands(app.world_mut(), root, 1.25);
        deliver(&mut app, |_| {});
        receive(&mut app);
        assert_eq!(visible(app.world_mut()), None);
        // Different acknowledgement with an identical work ledger.
        deliver(&mut app, |owner| owner.seq += 1);
        receive(&mut app);
        assert_eq!(visible(app.world_mut()), None);
    }
}

#[test]
fn tea_claims_the_hands_even_between_fixed_ticks() {
    let mut app = client();
    let root = equip(&mut app);
    frame(&mut app, 17);
    let world = app.world_mut();
    let ware = world.query_filtered::<(Entity, &Visibility), (With<MeshMaterial3d<Paint>>, Without<CarriedProp>)>()
        .iter(world).filter_map(|(e, v)| (*v == Visibility::Hidden).then_some(e)).collect::<Vec<_>>();
    assert_eq!(ware.len(), 2);
    for held in [Held::Bundle, Held::Tool] {
        pickup(app.world_mut(), root, held);
        advance_hands(app.world_mut(), root, 0.32);
        frame(&mut app, 0);
        assert_eq!(visible(app.world_mut()), Some(held));
        press(&mut app, KeyCode::KeyT);
        for ms in [0, 17, 50, 150, 0] {
            frame(&mut app, ms);
            assert_eq!(visible(app.world_mut()), None);
            let sipping = app.world().resource::<TeaBreak>().weight() > 0.;
            for &e in &ware {
                assert_eq!(
                    *app.world().get::<Visibility>(e).unwrap() != Visibility::Hidden,
                    sipping
                );
            }
        }
        assert!(app.world().resource::<TeaBreak>().weight() > 0.);
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .reset_all();
        press(&mut app, KeyCode::KeyT);
        frame(&mut app, 0);
        assert_eq!(visible(app.world_mut()), None);
        for &e in &ware {
            assert_eq!(
                *app.world().get::<Visibility>(e).unwrap(),
                Visibility::Hidden
            );
        }
        frame(&mut app, 250);
        assert_eq!(visible(app.world_mut()), Some(held));
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .reset_all();
    }
}
