use RegionIntent as R;
use XrAction as X;
use elnath_sim::*;

fn pose(tick: u64, alternate: bool) -> XrPoseFrame {
    let t = tick as f32;
    let head = if alternate {
        XrPose {
            position: [1_000.0, -t, t],
            orientation: [0., 1., 0., 0.],
        }
    } else {
        XrPose {
            position: [t, 1.6, 0.],
            orientation: [0., 0., 0., 1.],
        }
    };
    XrPoseFrame {
        schema_version: XR_BRIDGE_SCHEMA_VERSION,
        timestamp_ms: if alternate {
            u64::MAX - tick
        } else {
            tick * 11
        },
        hmd: head,
        left_hand: XrPose {
            position: [-t, 0., t],
            ..head
        },
        right_hand: XrPose {
            position: [t, 0., -t],
            ..head
        },
        left_grip: Some(if alternate { 1. } else { 0. }),
        right_grip: None,
        left_trigger: None,
        right_trigger: alternate.then_some(0.75),
    }
}

fn packet(actor_id: u32, sequence: u64, action: X) -> XrPacket {
    XrPacket {
        pose: None,
        intent: Some(XrSemanticIntent {
            schema_version: XR_BRIDGE_SCHEMA_VERSION,
            actor_id,
            sequence,
            action,
        }),
    }
}

fn unexpected(_: usize, _: R) -> Result<(), &'static str> {
    panic!("unexpected submission")
}

#[test]
fn sequences_are_actor_scoped_and_rejections_are_atomic() {
    let mut bridge = XrIntentBridge::new(2).unwrap();
    let mut world = Atlas::new(42, 2, elnath_worldgen::generate).unwrap();
    let mut first = packet(1, 7, X::Turn(XrTurn::Left));
    first.pose = Some(pose(1, false));
    bridge
        .accept(first, |actor, input| {
            assert_eq!((actor, input), (1, R::Move([0; 3])));
            world.step(&[R::Move([0; 3]), input])
        })
        .unwrap();
    assert_eq!(bridge.turn(), Some((1, XrTurn::Left)));
    let before = world.save().unwrap();
    for mut rejected in [
        packet(1, 7, X::Gather),
        packet(1, 5, X::Jump),
        packet(1, 6, X::Jump),
        packet(2, 8, X::Gather),
        packet(1, 8, X::Move([75, 1, 0])),
    ] {
        rejected.pose = Some(pose(2, true));
        assert!(bridge.accept(rejected, unexpected).is_err());
        assert_eq!(bridge.latest_pose(), first.pose.as_ref());
        assert_eq!(bridge.turn(), Some((1, XrTurn::Left)));
    }
    let mut invalid = packet(1, 8, X::Gather);
    invalid.pose = Some(pose(3, true));
    invalid.pose.as_mut().unwrap().left_grip = Some(f32::NAN);
    assert!(bridge.accept(invalid, unexpected).is_err());
    let mut missing = packet(1, 8, X::UseItem(0));
    missing.pose = Some(pose(4, true));
    assert!(
        bridge
            .accept(missing, |_, input| world.step(&[R::Move([0; 3]), input]))
            .is_err()
    );
    assert_eq!(before, world.save().unwrap());
    assert_eq!(bridge.latest_pose(), first.pose.as_ref());
    assert_eq!(bridge.turn(), Some((1, XrTurn::Left)));
    for (actor, seq) in [(0, 0), (1, 8), (0, u64::MAX)] {
        let result = bridge.accept(packet(actor, seq, X::Gather), |i, input| Ok((i, input)));
        assert_eq!(result, Ok(Some((actor as usize, R::Gather))));
    }
    assert!(bridge.accept(packet(0, 0, X::Jump), unexpected).is_err());
    assert_eq!(bridge.turn(), None);
}

#[test]
fn pose_streams_cannot_change_replay_or_save_bytes() {
    let mut worlds = std::array::from_fn::<_, 3, _>(|_| {
        (
            Atlas::new(42, 1, elnath_worldgen::generate).unwrap(),
            XrIntentBridge::new(1).unwrap(),
        )
    });
    for tick in 0..90 {
        let action = if tick == 3 {
            X::Jump
        } else {
            X::Move([30, 0, -40])
        };
        for (stream, (world, bridge)) in worlds.iter_mut().enumerate() {
            let mut p = packet(0, tick, action);
            if stream == 0 {
                p.pose = Some(pose(tick, false));
            } else if stream == 1 {
                let tracking = XrPacket {
                    pose: Some(pose(tick, true)),
                    intent: None,
                };
                assert_eq!(bridge.accept(tracking, unexpected), Ok(None));
                assert_eq!(bridge.latest_pose(), tracking.pose.as_ref());
                if tick % 2 == 0 {
                    p.pose = tracking.pose;
                }
            }
            let decoded = XrPacket::from_json(&p.to_json().unwrap()).unwrap();
            bridge
                .accept(decoded, |_, input| world.step(&[input]))
                .unwrap();
            assert_eq!(world.tick(), tick + 1);
        }
    }
    let reference = &worlds[0].0;
    assert_ne!(worlds[0].1.latest_pose(), worlds[1].1.latest_pose());
    assert!(worlds[2].1.latest_pose().is_none());
    for (other, _) in &worlds[1..] {
        assert_same_world(reference, other);
    }
    let restored = Atlas::restore(elnath_worldgen::generate, &reference.save().unwrap()).unwrap();
    assert_same_world(reference, &restored);
}

fn assert_same_world(a: &Atlas, b: &Atlas) {
    assert_eq!(a.digest().unwrap(), b.digest().unwrap());
    assert_eq!(a.save().unwrap(), b.save().unwrap());
    let (a, b) = (a.region([0, 0]).unwrap(), b.region([0, 0]).unwrap());
    assert_eq!(a.digest().unwrap(), b.digest().unwrap());
    assert_eq!(a.save().unwrap(), b.save().unwrap());
}

// Keep the generated resident and put the spawn on reeds at their cottage door.
fn workshop(id: RegionId) -> Result<WorldBundle, serde_json::Error> {
    let mut region = elnath_worldgen::generate(id).unwrap().region;
    region.heights_mm.fill(0);
    region.water_mm.fill(None);
    region.biome_weights.fill([255, 0, 0, 0]);
    let settlement = &mut region.settlement;
    settlement.buildings.truncate(1);
    let house = &mut settlement.buildings[0];
    house.kind = BuildingKind::Cottage;
    house.base = PositionMm([8_000, 0, 8_000]);
    house.size_mm = [4_000, 3_000, 4_000];
    house.resident.home = house.id;
    house.resident.workplace = house.id;
    settlement.centre = PositionMm([8_000, 0, 10_600]);
    WorldBundle::new(region)
}

#[test]
fn xr_matches_direct_greeting_gathering_crafting_use_and_jump() {
    let mut direct = Atlas::new(42, 1, workshop).unwrap();
    let mut xr = Atlas::new(42, 1, workshop).unwrap();
    let mut bridge = XrIntentBridge::new(1).unwrap();
    let id = direct.region([0, 0]).unwrap().residents()[0].profile.id;
    let NpcId::Resident(LotId {
        region: RegionId { seed, x, z },
        slot,
    }) = id
    else {
        panic!()
    };
    let target = XrTarget::Resident { seed, x, z, slot };
    let ration = ItemKind::WayfarerRation;
    for (action, expected, ticks) in [
        (X::Greet(target), R::Greet(id), 1),
        (X::Help(target), R::Help(id), 1),
        (X::Move([40, 0, 0]), R::Move([40, 0, 0]), 3),
        (X::Gather, R::Gather, 2 * TICKS_PER_SECOND),
        (X::Craft(ration), R::Craft(ration), 2 * TICKS_PER_SECOND),
        (X::UseItem(0), R::UseItem(0), 1),
        (X::Jump, R::Move([0, MM_PER_TICK as i16, 0]), 1),
    ] {
        for _ in 0..ticks {
            let mut p = packet(0, direct.tick(), action);
            p.pose = Some(pose(direct.tick(), false));
            let decoded = XrPacket::from_json(&p.to_json().unwrap()).unwrap();
            bridge
                .accept(decoded, |actor, input| {
                    assert_eq!(actor, 0);
                    xr.step(&[input])
                })
                .unwrap();
            direct.step(&[expected]).unwrap();
        }
        assert_same_world(&direct, &xr);
    }
    assert_eq!(xr.region([0, 0]).unwrap().boosts(0).unwrap().crafts, 3);
    assert!(xr.world_position(0).unwrap()[1] > 0);
    let gift = packet(0, xr.tick(), X::Gift(target, 2));
    assert_eq!(
        bridge.accept(gift, |_, input| Ok(input)),
        Ok(Some(R::Gift(id, 2)))
    );
}
