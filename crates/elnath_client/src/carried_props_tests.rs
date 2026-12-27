use super::*;
use crate::{
    Player, RegionJournal,
    live::tests::{client, connect, frame, hold, press, sim},
    locomotion::{
        self, Joint,
        hand_pose::{Action, Hands},
        test_rig,
    },
    online::{Snapshot, deliver},
};
use bevy::ecs::system::RunSystemOnce;
use bevy_vrm1::prelude::{LeftHandBoneEntity, RightHandBoneEntity};
use elnath_core::{Item, ItemKind, Maker, Skill};

// The traveler's dimensions, with a real hierarchy so propagation, roll,
// wrist flexion and clip restoration can all be observed independently.
fn traveler(world: &mut World) -> Entity {
    let player = world
        .query_filtered::<Entity, With<Player>>()
        .single(world)
        .unwrap();
    let [root, ..] = test_rig(world, player);
    let mut rig = world.entity_mut(root).take::<Skeleton>().unwrap();
    for (side, sign) in rig.sides.iter_mut().zip([1., -1.]) {
        let mut bind = |entity: Entity, parent: Entity, x: f32, parent_x: f32, y: f32| {
            let model = Transform::from_xyz(sign * x, 1.26, 0.);
            let rest = Transform::from_xyz(sign * (x - parent_x), y, 0.);
            world.entity_mut(entity).insert((ChildOf(parent), rest));
            Joint {
                entity,
                model,
                rest,
            }
        };
        side.arm = bind(side.arm.entity, root, 0.165, 0., 1.26);
        side.elbow = bind(side.elbow.entity, side.arm.entity, 0.426, 0.165, 0.);
        let wrist = world.spawn_empty().id();
        let rest = Transform::from_xyz(sign * 0.232, 0., 0.);
        world
            .entity_mut(wrist)
            .insert((ChildOf(side.elbow.entity), rest));
        side.wrist = Some(Joint {
            entity: wrist,
            model: Transform::from_xyz(sign * 0.658, 1.26, 0.),
            rest,
        });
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

fn scene() -> (App, Entity) {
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
    let root = traveler(app.world_mut());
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
    let (app, root) = scene();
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
fn only_the_tool_survives_loss_of_the_left_wrist() {
    let (mut app, root) = scene();
    app.world_mut().get_mut::<Skeleton>(root).unwrap().sides[0].wrist = None;
    for (held, expected) in [(Held::Bundle, None), (Held::Tool, Some(Held::Tool))] {
        pickup(app.world_mut(), root, held);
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
    app.update();
    assert_eq!(visible(app.world_mut()), None);
}

#[test]
fn bundle_rests_across_both_upturned_palms_and_restores_the_clip() {
    let (mut app, root) = scene();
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
    app.world_mut()
        .get_mut::<Response>(root)
        .unwrap()
        .gait
        .hands
        .advance(&default(), 0.4);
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
    let (mut app, root) = scene();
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
    for _ in 0..8 {
        step(world);
    }
    assert_eq!(visible(world), Some(Held::Bundle));
    assert_eq!(
        crate::heap::allocs(|| {
            for _ in 0..10_000 {
                step(world);
            }
        }),
        0
    );
    for i in 0..1_000 {
        let held = [Held::Tool, Held::Bundle][i % 2];
        pickup(world, root, held);
        step(world);
        assert_eq!(visible(world), Some(held));
        world
            .get_mut::<Response>(root)
            .unwrap()
            .gait
            .hands
            .advance(&Action::default(), 1.25);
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
    traveler(app.world_mut())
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
    // Deliver owner changes through online::receive while the server is paused.
    deliver(&mut app, |owner| {
        owner.rejected = Some(elnath_net::Rejection {
            seq: 1,
            tick: 1,
            reason: "missing materials".into(),
        });
    });
    frame(&mut app, 17);
    assert!(app.world().resource::<Snapshot>().owner.rejected.is_some());
    assert_eq!(visible(app.world_mut()), None);
    deliver(&mut app, |owner| {
        owner.rejected = None;
        owner.skills.practise(Skill::Smithing); // An order leaves no new item.
    });
    frame(&mut app, 17);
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
        frame(&mut app, 17);
        assert_eq!(visible(app.world_mut()), Some(held));
        app.world_mut()
            .get_mut::<Response>(root)
            .unwrap()
            .gait
            .hands
            .advance(&default(), 1.25);
        deliver(&mut app, |_| {});
        frame(&mut app, 17);
        assert_eq!(visible(app.world_mut()), None);
        // Different acknowledgement with an identical work ledger.
        deliver(&mut app, |owner| owner.seq += 1);
        frame(&mut app, 17);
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
        frame(&mut app, 0);
        assert_eq!(visible(app.world_mut()), Some(held));
        press(&mut app, KeyCode::KeyT);
        for ms in [0, 17, 50, 250, 0, 100] {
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
        assert_eq!(visible(app.world_mut()), Some(held));
        for &e in &ware {
            assert_eq!(
                *app.world().get::<Visibility>(e).unwrap(),
                Visibility::Hidden
            );
        }
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .reset_all();
    }
}
