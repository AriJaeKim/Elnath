//! Real gathering, barter and workshop visits on both sides of ten shared seams.
use elnath_sim::{
    Atlas, BARTER_TICKS, ItemKind, MM_PER_TICK, Maker, RegionCoord, RegionId, RegionIntent::*,
    Simulation, Task,
};
use elnath_worldgen::generate;

fn here(atlas: &Atlas) -> &Simulation {
    atlas.region(atlas.whereabouts(0).unwrap().0).unwrap()
}

/// Correct for sideways movement on slopes on the way to each waypoint.
fn walk(atlas: &mut Atlas, x: i32, z: i32) {
    for _ in 0..3000 {
        let [px, _, pz] = atlas.whereabouts(0).unwrap().1.0;
        let (dx, dz) = (i64::from(x - px), i64::from(z - pz));
        let distance = (dx * dx + dz * dz).isqrt() + 1;
        if distance <= 40 {
            return;
        }
        let stride = distance.min(i64::from(MM_PER_TICK));
        let step = [
            (dx * stride / distance) as i16,
            0,
            (dz * stride / distance) as i16,
        ];
        assert!(atlas.step(&[Move(step)]).unwrap().is_empty());
    }
    panic!(
        "seed {} stuck at {:?} approaching {x},{z}",
        atlas.seed(),
        atlas.whereabouts(0)
    );
}

fn east(atlas: &mut Atlas) {
    for _ in 0..3000 {
        if let Some(crossing) = atlas
            .step(&[Move([MM_PER_TICK as i16, 0, 0])])
            .unwrap()
            .pop()
        {
            assert_eq!(crossing.outcome, Ok(()));
            assert_eq!(crossing.to, [1, 0]);
            let [x, _, z] = here(atlas).stall().0;
            walk(atlas, 4000, atlas.whereabouts(0).unwrap().1.0[2]);
            walk(atlas, 4000, z);
            walk(atlas, x, z);
            return;
        }
    }
    panic!("seed {} could not cross east", atlas.seed());
}

fn acquire_inputs(atlas: &mut Atlas) {
    let [x, _, z] = here(atlas).stall().0;
    let [px, _, pz] = here(atlas).actor(0).unwrap().0;
    assert!((x - px).abs() <= 40 && (z - pz).abs() <= 40);
    for kind in ItemKind::RECIPES {
        for wanted in kind.recipe().unwrap().inputs {
            let payment = here(atlas).inventory(0).unwrap().items().len();
            let gather = |atlas: &mut Atlas| {
                for _ in 0..here(atlas).task_ticks(0, Task::Gather).unwrap() {
                    atlas.step(&[Gather]).unwrap();
                }
            };
            gather(atlas);
            if here(atlas).inventory(0).unwrap().items()[payment].kind != wanted {
                gather(atlas);
                let payment = [payment, payment + 1];
                for _ in 0..BARTER_TICKS {
                    atlas.step(&[Barter { payment, wanted }]).unwrap();
                }
            }
            let pack = here(atlas).inventory(0).unwrap().items();
            assert_eq!(pack.len(), payment + 1);
            assert_eq!(pack[payment].kind, wanted);
        }
        assert!(here(atlas).inventory(0).unwrap().can_craft(kind));
    }
}

fn finish_recipes(atlas: &mut Atlas, at: RegionCoord) {
    assert_eq!(atlas.whereabouts(0).unwrap().0, at);
    let id = RegionId {
        seed: atlas.seed(),
        x: at[0],
        z: at[1],
    };
    let village = generate(id).unwrap().region.settlement;
    let [cx, _, cz] = village.centre.0;
    for kind in ItemKind::RECIPES {
        let recipe = kind.recipe().unwrap();
        // The plaza touches both kinds of workshop. Approach a wall from the street.
        let [x, _, z] = village
            .buildings
            .iter()
            .find(|b| {
                let [x, _, z] = b.base.0;
                b.kind == recipe.station && (x - cx).abs() == 6000 && (z - cz).abs() == 6000
            })
            .unwrap_or_else(|| panic!("{id:?} lacks a nearby {:?}", recipe.station))
            .base
            .0;
        walk(atlas, x, cz);
        walk(atlas, x, z + (cz - z).signum() * 4000);
        let count = here(atlas).inventory(0).unwrap().items().len();
        for _ in 0..here(atlas).task_ticks(0, Task::Craft(kind)).unwrap() {
            atlas.step(&[Craft(kind)]).unwrap();
        }
        let pack = here(atlas).inventory(0).unwrap().items();
        assert_eq!(pack.len(), count - 1);
        let made = pack.last().unwrap();
        assert_eq!(made.kind, kind, "{id:?}");
        assert_eq!(made.provenance.unwrap().maker_id, Maker::Actor(0));
        walk(atlas, x, cz);
        walk(atlas, cx, cz);
    }
}

#[test]
fn all_recipes_finish_at_reachable_workshops_in_twenty_regions() {
    for seed in [0, 1, 2, 3, 5, 8, 13, 42, 1234, 9999] {
        let mut atlas = Atlas::new(seed, 1, generate).unwrap();
        acquire_inputs(&mut atlas);
        finish_recipes(&mut atlas, [0, 0]);
        east(&mut atlas);
        acquire_inputs(&mut atlas);
        finish_recipes(&mut atlas, [1, 0]);
    }
}

#[test]
fn wilderness_inputs_travel_to_the_next_villages_workshops() {
    let mut atlas = Atlas::new(73_014_445_890, 1, generate).unwrap();
    assert!(here(&atlas).residents().is_empty());
    acquire_inputs(&mut atlas);
    assert_eq!(
        here(&atlas).check(0, Craft(ItemKind::Pot)),
        Err("No workshop for that within reach")
    );
    east(&mut atlas);
    finish_recipes(&mut atlas, [1, 0]);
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
