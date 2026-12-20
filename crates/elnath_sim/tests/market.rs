//! Real gathering and barter on both sides of ten shared seams.
use elnath_sim::{Atlas, ItemKind, RegionId, RegionIntent::*, Simulation, Task};
use elnath_worldgen::generate;

#[test]
fn all_recipe_inputs_are_obtainable_from_the_spawn_in_twenty_regions() {
    for seed in [0, 1, 2, 3, 5, 8, 13, 42, 1234, 9999] {
        for x in [0, 1] {
            let id = RegionId { seed, x, z: 0 };
            let bundle = generate(id).unwrap();
            let mut sim = Simulation::new(&bundle, 1).unwrap();
            assert_eq!(sim.actor(0), Some(sim.stall()));
            for kind in ItemKind::RECIPES {
                for wanted in kind.recipe().unwrap().inputs {
                    let payment = sim.inventory(0).unwrap().items().len();
                    for _ in 0..sim.task_ticks(0, Task::Gather).unwrap() {
                        sim.step(&[Gather]).unwrap();
                    }
                    if sim.inventory(0).unwrap().items()[payment].kind != wanted {
                        sim.step(&[Barter { payment, wanted }]).unwrap();
                    }
                    let pack = sim.inventory(0).unwrap().items();
                    assert_eq!(pack.len(), payment + 1);
                    assert_eq!(pack[payment].kind, wanted, "{id:?} {kind:?}");
                }
                assert!(sim.inventory(0).unwrap().can_craft(kind), "{id:?} {kind:?}");
            }
        }
    }
}

#[test]
fn empty_stall_keeps_legacy_region_and_atlas_bytes() {
    let seed = 42;
    let mut atlas = Atlas::new(seed, 1, generate).unwrap();
    atlas.step(&[Gather]).unwrap();
    let sim = atlas.region([0, 0]).unwrap();
    let region = sim.save().unwrap();
    let world = atlas.save().unwrap();
    for bytes in [&region, &world] {
        assert!(!std::str::from_utf8(bytes).unwrap().contains("market"));
    }
    let bundle = generate(RegionId { seed, x: 0, z: 0 }).unwrap();
    assert_eq!(
        Simulation::restore(&bundle, &region)
            .unwrap()
            .save()
            .unwrap(),
        region
    );
    assert_eq!(
        Atlas::restore(generate, &world).unwrap().save().unwrap(),
        world
    );
}
