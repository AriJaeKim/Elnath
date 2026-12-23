//! Residents following navigation-grid routes through generated towns, with
//! the full physics step and the public save path.
use elnath_sim::*;
use elnath_worldgen::generate;

const SECOND: u64 = TICKS_PER_SECOND as u64;
const DAY_TICKS: u64 = DAY_SECONDS * SECOND;
/// Prime, so saves land on every phase of the decision second and of a walk.
const SPLIT_TICKS: u64 = 433;
/// A capsule touches a wall with its centre 310 mm away. Contact may sink 20 mm.
const WALL_CONTACT_MM: i32 = 290;

fn world(seed: u64) -> WorldBundle {
    generate(RegionId { seed, x: 0, z: 0 }).unwrap()
}

/// A day of the world with nobody playing.
struct Day {
    /// State digest at every second.
    digests: Vec<String>,
    /// Seconds each resident spent at each `Whereabouts`.
    visits: Vec<[u32; 4]>,
    /// Resident seconds spent nearest to a flooded ground sample.
    wet: u32,
}

/// Run one day. With `split`, every `SPLIT_TICKS` the run is saved and carried
/// on by the restored copy, which has baked its own grid and holds no route.
fn day(bundle: &WorldBundle, split: bool) -> Day {
    let region = &bundle.region;
    let mut sim = Simulation::new(bundle, 0).unwrap();
    let mut day = Day {
        digests: Vec::new(),
        visits: vec![[0; 4]; sim.residents().len()],
        wet: 0,
    };
    while sim.tick() < DAY_TICKS {
        sim.step(&[]).unwrap();
        let tick = sim.tick();
        if split && tick.is_multiple_of(SPLIT_TICKS) {
            let saved = sim.save().unwrap();
            sim = Simulation::restore(bundle, &saved).unwrap();
            assert_eq!(sim.save().unwrap(), saved, "tick {tick}");
        }
        for (slot, resident) in sim.residents().iter().enumerate() {
            let [x, _, z] = resident.position().0;
            for building in &region.settlement.buildings {
                let [hx, _, hz] = building.size_mm.map(|size| size as i32 / 2);
                let [bx, _, bz] = building.base.0;
                let inside =
                    (x - bx).abs() < hx + WALL_CONTACT_MM && (z - bz).abs() < hz + WALL_CONTACT_MM;
                assert!(!inside, "tick {tick}: slot {slot} in {:?}", building.id);
            }
        }
        if !tick.is_multiple_of(SECOND) {
            continue;
        }
        day.digests.push(sim.digest().unwrap());
        for (slot, resident) in sim.residents().iter().enumerate() {
            day.visits[slot][sim.whereabouts(slot).unwrap() as usize] += 1;
            let [x, _, z] = resident.position().0.map(|v| {
                let spacing = region.spacing_mm as i32;
                ((v + spacing / 2) / spacing) as usize
            });
            let sample = z * usize::from(region.side) + x;
            day.wet += u32::from(region.water_mm[sample].is_some());
        }
    }
    day
}

/// The uninterrupted day, checked second by second against a second run that
/// is saved and restored on the way.
fn replayed_day(bundle: &WorldBundle) -> Day {
    let (whole, split) = std::thread::scope(|scope| {
        let split = scope.spawn(|| day(bundle, true));
        (day(bundle, false), split.join().unwrap())
    });
    assert_eq!(whole.digests.len() as u64, DAY_SECONDS);
    for (second, (a, b)) in whole.digests.iter().zip(&split.digests).enumerate() {
        assert_eq!(a, b, "the restored run left the path in second {second}");
    }
    whole
}

/// Everybody gets home and, but for `idle`, to their bench. Somebody reaches the
/// plaza unless `stormy`. Both exceptions are the day's errands, not the walk:
/// they are the same with the grid switched off.
fn commutes(seed: u64, idle: &[usize], stormy: bool) {
    let day = replayed_day(&world(seed));
    let without = |place: Whereabouts| -> Vec<usize> {
        let slots = 0..day.visits.len();
        slots
            .filter(|&slot| day.visits[slot][place as usize] == 0)
            .collect()
    };
    assert!(without(Whereabouts::Home).is_empty(), "seed {seed}");
    assert_eq!(without(Whereabouts::Workplace), idle, "seed {seed}");
    let nobody_met = without(Whereabouts::Plaza).len() == day.visits.len();
    assert_eq!(nobody_met, stormy, "seed {seed}");
    assert_eq!(day.wet, 0, "seed {seed}: somebody waded");
}

// One test per seed, so they run side by side.
#[test]
fn residents_of_seed_0_walk_their_routes_and_replay() {
    commutes(0, &[], false);
}

#[test]
fn residents_of_seed_8_walk_their_routes_and_replay() {
    commutes(8, &[], false);
}

/// Slot 13 changes their mind on the way to every shift.
#[test]
fn residents_of_seed_42_walk_their_routes_and_replay() {
    commutes(42, &[13], false);
}

/// It storms or rains until the last minute, so nobody finishes a visit.
#[test]
fn residents_of_seed_99_walk_their_routes_and_replay() {
    commutes(99, &[], true);
}

/// A moat around the first house cuts it off from the plaza, so no grid route
/// crosses. Those walks fall back to the corner detours and wade.
#[test]
fn a_house_behind_a_moat_is_still_lived_in_and_replays() {
    let mut region = world(8).region;
    let [cx, _, cz] = region.settlement.buildings[0].base.0;
    let (side, spacing) = (usize::from(region.side), region.spacing_mm as i32);
    let [cx, cz] = [cx, cz].map(|v| ((v + spacing / 2) / spacing) as usize);
    for (i, surface) in region.water_mm.iter_mut().enumerate() {
        if (i % side).abs_diff(cx).max((i / side).abs_diff(cz)) == 4 {
            *surface = Some(region.heights_mm[i] + 500);
        }
    }
    let bundle = WorldBundle::new(region).unwrap();
    let day = replayed_day(&bundle);
    for (slot, visits) in day.visits.iter().enumerate() {
        assert!(visits[0] > 0 && visits[1] > 0, "slot {slot}: {visits:?}");
    }
    assert!(day.wet > 0, "nobody had to cross the moat");
}
