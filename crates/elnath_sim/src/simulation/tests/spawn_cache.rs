use super::*;
use crate::{Atlas, RegionStatus};
use serde_json::value::RawValue;
use std::time::Instant;

fn flat_region(id: RegionId) -> serde_json::Result<WorldBundle> {
    let mut region = wilderness(["......."; 7]).region;
    region.id = id;
    WorldBundle::new(region)
}

// Spread the actors across identical terrain at tick zero, outside sanctuary.
// Atlas validates the resealed save and runs its normal occupied-region loop.
fn occupied(count: usize) -> Atlas {
    let mut atlas = Atlas::new(count as u64, count, flat_region).unwrap();
    atlas.enable_living();
    let bytes = atlas.save().unwrap();
    let (_, payload): (String, &RawValue) = serde_json::from_slice(&bytes).unwrap();
    let (_, spawn) = atlas.whereabouts(0).unwrap();
    let outside = PositionMm([2_000, spawn.0[1], 2_000]);
    let mut json = payload.get().replace(
        &serde_json::to_string(&spawn).unwrap(),
        &serde_json::to_string(&outside).unwrap(),
    );
    for x in 1..count {
        json = json.replacen(r#""region":[0,0]"#, &format!(r#""region":[{x},0]"#), 1);
    }
    let (_, bytes) = seal(&RawValue::from_string(json).unwrap(), 0).unwrap();
    Atlas::restore(flat_region, &bytes).unwrap()
}

#[test]
fn occupied_regions_reuse_spawns_and_replay_identically() {
    // Atlas and ordered creature digests captured with the original four-slot FIFO.
    for (count, expected_replay, expected_spawns) in [
        (
            4,
            "77b83874903f0433dc8fd93bbbdc3f22f81672eaacd924250b64ecd047032a41",
            "796611e1b995f573b3c9fbc877dbee7ac329e2fab4b9a1154c18ef10166c1612",
        ),
        (
            5,
            "82cbce81bee890b98251953511a3ac6a6b6f7d24e3253983e9e5db535dff2b1d",
            "d998bee9783d6e16dd71e1c7111925d3880dcbe40f8e407e07dd92629152c6c6",
        ),
        (
            20,
            "68131517322e34fad2c4edd98b74be22a217e4aa835905251200187404b90d00",
            "82e1bd52c2c8b90fed197d880784eca623ed57a4902ed8461303b39bc46090fd",
        ),
        (
            64,
            "6e4e26e83f8c9f7de315f5b3154e915d628f4431857b309a778649fd9f19b437",
            "d5448a555e4dd68949b7d6c3113c79d066a9de454ea08fd120d38e795be59d3f",
        ),
    ] {
        wilds::SPAWN_BUILDS.set(0);
        let mut atlas = occupied(count);
        for actor in 0..count {
            let (at, position) = atlas.whereabouts(actor).unwrap();
            assert_eq!(atlas.status(at), Some(RegionStatus::Active));
            assert!(
                !atlas.region(at).unwrap().in_sanctuary(xz(position)),
                "{at:?} {position:?}"
            );
        }
        assert_eq!(wilds::SPAWN_BUILDS.get(), 0);
        atlas.step(&[]).unwrap();
        let cold = wilds::SPAWN_BUILDS.get();
        assert_eq!(cold, count);
        for x in 0..count as i32 {
            assert!(atlas.region([x, 0]).unwrap().wild_spawns.get().is_some());
        }
        let start = Instant::now();
        for _ in 0..60 {
            atlas.step(&[]).unwrap();
        }
        let elapsed = start.elapsed();
        let warm = wilds::SPAWN_BUILDS.get() - cold;
        let mut spawns = Vec::new();
        for x in 0..count as i32 {
            let sim = atlas.region([x, 0]).unwrap();
            let creatures = sim.wilds_creatures();
            assert!(!creatures.is_empty());
            assert_eq!(sim.wilds_pack().len(), creatures.len());
            spawns.push(
                creatures
                    .iter()
                    .map(|c| (c.id, c.species, c.home_xz, c.refuge_xz, c.position))
                    .collect::<Vec<_>>(),
            );
        }
        let queries = wilds::SPAWN_BUILDS.get() - cold - warm;
        let replay = atlas.digest().unwrap();
        let spawn_digest = digest(&spawns).unwrap();
        eprintln!(
            "regions={count} cold={cold} warm={warm} queries={queries} elapsed={elapsed:?} replay={replay} spawns={spawn_digest}"
        );
        assert_eq!((warm, queries), (0, 0));
        assert_eq!(replay, expected_replay);
        assert_eq!(spawn_digest, expected_spawns);
    }
}

#[test]
fn queries_can_warm_the_table_without_changing_a_checkpoint() {
    let bundle = flat_region(RegionId {
        seed: 7,
        x: 1,
        z: 0,
    })
    .unwrap();
    let mut sim = Simulation::new(&bundle, 1).unwrap();
    sim.step(&[]).unwrap();
    assert!(sim.wilds_pack().is_empty());
    assert!(sim.wilds_creatures().is_empty());
    assert!(sim.wild_spawns.get().is_none());

    sim.enable_living();
    let checkpoint = sim.save().unwrap();
    wilds::SPAWN_BUILDS.set(0);
    let pack = sim.wilds_pack();
    assert!(!pack.is_empty());
    assert_eq!(sim.wilds_creatures().len(), pack.len());
    assert_eq!(sim.save().unwrap(), checkpoint);
    sim.step(&[]).unwrap();
    assert_eq!(wilds::SPAWN_BUILDS.get(), 1);
}
