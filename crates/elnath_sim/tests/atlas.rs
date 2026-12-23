//! Several generated regions of one seed as a single world: walking over a
//! border, an empty region catching up on return, and a save without terrain.
#[path = "support/village.rs"]
#[allow(dead_code)]
mod village;
use RegionIntent::*;
use elnath_sim::*;
use elnath_worldgen::generate;

const SECOND: u64 = TICKS_PER_SECOND as u64;
const STRIDE: i16 = MM_PER_TICK as i16;
/// Nine lots with a plaza in region `[0, 0]`.
const SEED: u64 = 8;
const HOME: RegionCoord = [0, 0];
const EAST: RegionCoord = [1, 0];
/// Longer than one 240 s day, so the empty region misses a whole day and night.
const AWAY_SECONDS: u64 = 300;
/// A straight walk from the centre to an edge takes about fifteen seconds.
const WALK_LIMIT_TICKS: u64 = 120 * SECOND;
/// Ticks without progress before stepping aside, and ticks spent stepping aside.
const STUCK_TICKS: u32 = 20;
const DETOUR_TICKS: u32 = 90;

fn world() -> Atlas {
    Atlas::new(SEED, 1, generate).unwrap()
}

fn idle(atlas: &mut Atlas, ticks: u64) {
    for _ in 0..ticks {
        assert_eq!(atlas.step(&[Move([0; 3])]), Ok(Vec::new()));
    }
}

/// Walk actor 0 along X until a border crossing is attempted, stepping aside
/// along Z around whatever is in the way. Also returns the world position one
/// tick before the crossing.
fn walk_out_from(atlas: &mut Atlas, direction: i16) -> (Crossing, [i64; 3]) {
    let (mut stuck, mut detour, mut side) = (0, 0, STRIDE);
    for _ in 0..WALK_LIMIT_TICKS {
        let before = atlas.world_position(0).unwrap();
        let delta = if detour > 0 {
            detour -= 1;
            [0, 0, side]
        } else {
            [direction * STRIDE, 0, 0]
        };
        if let Some(crossing) = atlas.step(&[Move(delta)]).unwrap().pop() {
            return (crossing, before);
        }
        let after = atlas.world_position(0).unwrap();
        stuck = if after[0] == before[0] && detour == 0 {
            stuck + 1
        } else {
            0
        };
        if stuck == STUCK_TICKS {
            (stuck, detour, side) = (0, DETOUR_TICKS, -side);
        }
    }
    panic!("no border reached from {:?}", atlas.whereabouts(0));
}

fn walk_out(atlas: &mut Atlas, direction: i16) -> Crossing {
    walk_out_from(atlas, direction).0
}

/// Gather at the spawn, walk east into the next region and stay there.
fn journey(unload: bool) -> Atlas {
    let mut atlas = world();
    let hold = atlas.region(HOME).unwrap().task_ticks(0, Task::Gather);
    for _ in 0..hold.unwrap() {
        atlas.step(&[Gather]).unwrap();
    }
    assert_eq!(walk_out(&mut atlas, 1).outcome, Ok(()));
    if unload {
        atlas.unload_dormant();
        assert!(atlas.region(HOME).is_none());
    }
    idle(&mut atlas, AWAY_SECONDS * SECOND);
    atlas
}

fn completed(region: &Simulation) -> u32 {
    let residents = region.residents().iter();
    residents.flat_map(|r| r.routine.completed).sum()
}

#[test]
fn resident_goods_keep_the_home_lot_across_an_atlas_border_and_restore() {
    let mut atlas = world();
    for _ in 0..SECOND {
        atlas.step(&[Gather]).unwrap();
    }
    let home = |atlas: &Atlas| atlas.region(HOME).unwrap().market().first().copied();
    while home(&atlas).is_none() && atlas.tick() < DAY_SECONDS * SECOND {
        atlas.step(&[]).unwrap();
    }
    let piece = home(&atlas).expect("a completed workshop job");
    let listing = ListingId::of(piece).unwrap();
    assert_eq!(
        listing.maker.region,
        RegionId {
            seed: SEED,
            x: 0,
            z: 0
        }
    );
    let buy = Buy {
        payment: 0,
        listing,
    };
    let saved = atlas.save().unwrap();
    let mut replay = Atlas::restore(generate, &saved).unwrap();
    for run in [&mut atlas, &mut replay] {
        run.step(&[buy]).unwrap();
        let before = run.digest().unwrap();
        assert!(run.step(&[buy]).is_err());
        assert_eq!(run.digest().unwrap(), before);
        assert_eq!(walk_out(run, 1).outcome, Ok(()));
        run.unload_dormant();
    }
    let bytes = atlas.save().unwrap();
    assert_eq!(bytes, replay.save().unwrap());
    let restored = Atlas::restore(generate, &bytes).unwrap();
    assert_eq!(restored.digest().unwrap(), atlas.digest().unwrap());
    assert_eq!(restored.save().unwrap(), bytes);
    assert_eq!(
        restored.region(EAST).unwrap().inventory(0).unwrap().items(),
        [piece]
    );
}

#[test]
fn an_actor_walks_over_the_border_onto_the_shared_seam() {
    // Both regions sample the same heights along the border they share.
    let (west, east) = (
        generate(RegionId {
            seed: SEED,
            x: 0,
            z: 0,
        })
        .unwrap()
        .region,
        generate(RegionId {
            seed: SEED,
            x: 1,
            z: 0,
        })
        .unwrap()
        .region,
    );
    let side = usize::from(west.side);
    for row in 0..side {
        let (last, first) = (row * side + side - 1, row * side);
        assert_eq!(west.heights_mm[last], east.heights_mm[first], "row {row}");
    }
    let width = (side as i32 - 1) * west.spacing_mm as i32;

    let mut atlas = world();
    assert_eq!(atlas.visited().collect::<Vec<_>>(), [HOME]);
    let hold = atlas.region(HOME).unwrap().task_ticks(0, Task::Gather);
    for _ in 0..hold.unwrap() {
        atlas.step(&[Gather]).unwrap();
    }
    let carried = atlas.region(HOME).unwrap().inventory(0).unwrap().clone();
    assert_eq!(carried.items().len(), 1);

    let (crossing, left) = walk_out_from(&mut atlas, 1);
    assert_eq!(
        crossing,
        Crossing {
            actor: 0,
            from: HOME,
            to: EAST,
            outcome: Ok(())
        }
    );

    // The actor arrives just inside the neighbour, level with where they left
    // and at most one stride plus the two border margins further east.
    let (region, arrived) = atlas.whereabouts(0).unwrap();
    assert_eq!(region, EAST);
    assert_eq!(arrived.0[0], BORDER_REACH_MM);
    let now = atlas.world_position(0).unwrap();
    assert_eq!(now[0], i64::from(width + BORDER_REACH_MM));
    let hop = i64::from(2 * BORDER_REACH_MM) + i64::from(STRIDE);
    assert!(
        now[0] > left[0] && now[0] - left[0] <= hop,
        "{left:?} to {now:?}"
    );
    assert!((now[2] - left[2]).abs() <= i64::from(STRIDE));

    // What they carry and know came with them, and the region they left kept nothing.
    let east = atlas.region(EAST).unwrap();
    assert_eq!(east.inventory(0), Some(&carried));
    let skills = *east.skills(0).unwrap();
    // Gathered once at the spawn, then walked some 64 m to the border.
    assert_eq!(skills.xp(Skill::Foraging), 1);
    assert!(skills.xp(Skill::Athletics) > 0);
    assert_eq!(east.tick(), atlas.tick());
    assert_eq!(east.clock(), atlas.clock());
    let home = atlas.region(HOME).unwrap();
    assert!(home.inventory(0).unwrap().items().is_empty());
    let left_at = atlas.tick();
    assert_eq!(atlas.status(EAST), Some(RegionStatus::Active));
    assert_eq!(
        atlas.status(HOME),
        Some(RegionStatus::Dormant { since: left_at })
    );
    assert_eq!(atlas.visited().collect::<Vec<_>>(), [HOME, EAST]);

    // They stand on the neighbour's ground, and only the occupied region runs.
    idle(&mut atlas, SECOND);
    assert_eq!(atlas.whereabouts(0), Some((EAST, arrived)));
    assert_eq!(atlas.region(HOME).unwrap().tick(), left_at);
    assert_eq!(atlas.region(EAST).unwrap().tick(), left_at + SECOND);

    // Turning back at the border crosses it again.
    let back = atlas.step(&[Move([-STRIDE, 0, 0])]).unwrap();
    assert_eq!(back.len(), 1);
    assert_eq!(
        (back[0].from, back[0].to, back[0].outcome),
        (EAST, HOME, Ok(()))
    );
    let (region, returned) = atlas.whereabouts(0).unwrap();
    assert_eq!((region, returned.0[0]), (HOME, width - BORDER_REACH_MM));
    assert_eq!(atlas.region(HOME).unwrap().inventory(0), Some(&carried));
    let home = atlas.region(HOME).unwrap();
    assert_eq!(home.skills(0).unwrap().xp(Skill::Foraging), 1);
    assert!(home.skills(0).unwrap().xp(Skill::Athletics) >= skills.xp(Skill::Athletics));
}

#[test]
fn an_empty_region_sleeps_and_catches_up_when_someone_returns() {
    let mut atlas = journey(false);
    let RegionStatus::Dormant { since } = atlas.status(HOME).unwrap() else {
        panic!("the region left behind is still running");
    };
    let asleep = atlas.region(HOME).unwrap();
    // Nothing in the empty region moved while the actor was away.
    assert_eq!(asleep.tick(), since);
    assert!(atlas.tick() - since >= AWAY_SECONDS * SECOND);
    let (done_before, day_before) = (completed(asleep), asleep.clock().day);

    let back = walk_out(&mut atlas, -1);
    assert_eq!((back.from, back.to, back.outcome), (EAST, HOME, Ok(())));
    let awake = atlas.region(HOME).unwrap();
    assert_eq!(atlas.status(HOME), Some(RegionStatus::Active));
    assert_eq!(awake.tick(), atlas.tick());
    assert_eq!(awake.clock(), atlas.clock());
    assert_eq!(awake.clock(), WorldClock::at(SEED, atlas.tick()));
    assert!(awake.clock().day > day_before);
    // Residents kept their routines through the missed day.
    assert!(completed(awake) > done_before);
    assert_eq!(awake.market().len(), MARKET_CAPACITY);
    for &item in awake.market() {
        let id = ListingId::of(item).unwrap();
        assert!(id.tick > since && id.tick <= atlas.tick());
        assert!(awake.slot(NpcId::Resident(id.maker)).is_some());
    }
    for (slot, resident) in awake.residents().iter().enumerate() {
        let done: u32 = resident.routine.completed.iter().sum();
        assert!(done > 0, "slot {slot} did nothing while away");
    }
    assert_eq!(
        atlas.status(EAST),
        Some(RegionStatus::Dormant {
            since: atlas.tick()
        })
    );

    // The woken region runs on at 60 Hz, and a rerun lands on the same state.
    idle(&mut atlas, 5 * SECOND);
    let mut again = journey(false);
    walk_out(&mut again, -1);
    idle(&mut again, 5 * SECOND);
    assert_eq!(atlas.digest().unwrap(), again.digest().unwrap());

    // Dropping the empty region's terrain and rebuilding it from the seed and
    // its delta gives the same world as keeping it in memory.
    let mut rebuilt = journey(true);
    assert_eq!(rebuilt.dormant_loaded(), 0);
    walk_out(&mut rebuilt, -1);
    idle(&mut rebuilt, 5 * SECOND);
    assert_eq!(atlas.digest().unwrap(), rebuilt.digest().unwrap());
    assert_eq!(atlas.save().unwrap(), rebuilt.save().unwrap());
}

#[test]
fn a_save_holds_deltas_without_terrain_and_restores_the_same_world() {
    let mut atlas = journey(false);
    let saved = atlas.save().unwrap();
    let text = std::str::from_utf8(&saved).unwrap();
    // A schema-1 world with no flooded-road turns keeps its original bytes.
    assert!(!text.contains("\"expedition\""));
    assert_eq!(atlas.bridge().repair, Repair::Seeking);
    assert_eq!(
        atlas.check(
            0,
            Expedition {
                id: 1,
                action: Intent::Join
            }
        ),
        Err("Return to the flooded road region")
    );
    for terrain in [
        "heights_mm",
        "water_mm",
        "biome_weights",
        "scatter",
        "settlement",
    ] {
        assert!(!text.contains(terrain), "{terrain} in the save");
    }
    // Both visited regions are in the save, and it is a fraction of their terrain.
    let raw: usize = [HOME, EAST]
        .iter()
        .map(|&[x, z]| {
            let bundle = generate(RegionId { seed: SEED, x, z }).unwrap();
            serde_json::to_vec(&bundle).unwrap().len()
        })
        .sum();
    println!(
        "delta save: {} bytes, two raw regions: {raw} bytes",
        saved.len()
    );
    assert!(saved.len() * 4 < raw, "{} of {raw} bytes", saved.len());

    let mut restored = Atlas::restore(generate, &saved).unwrap();
    assert_eq!(restored.digest().unwrap(), atlas.digest().unwrap());
    assert_eq!(restored.save().unwrap(), saved);
    assert_eq!(restored.tick(), atlas.tick());
    assert_eq!(restored.whereabouts(0), atlas.whereabouts(0));
    assert_eq!(restored.status(HOME), atlas.status(HOME));
    let (kept, back) = (atlas.region(EAST).unwrap(), restored.region(EAST).unwrap());
    assert_eq!(back.inventory(0), kept.inventory(0));
    assert_eq!(back.skills(0), kept.skills(0));
    assert_eq!(back.digest().unwrap(), kept.digest().unwrap());
    // The dormant region is rebuilt from the seed only when somebody returns.
    assert!(restored.region(HOME).is_none());

    // Both worlds continue alike, through the dormant region waking up.
    for world in [&mut atlas, &mut restored] {
        idle(world, 2 * SECOND);
        assert_eq!(walk_out(world, -1).outcome, Ok(()));
        idle(world, 2 * SECOND);
    }
    assert_eq!(restored.digest().unwrap(), atlas.digest().unwrap());
    assert_eq!(
        restored.region(HOME).unwrap().digest().unwrap(),
        atlas.region(HOME).unwrap().digest().unwrap()
    );

    // Terrain from a changed generator is refused, never silently swapped in.
    let altered = |id: RegionId| -> Result<WorldBundle, Box<dyn std::error::Error>> {
        let mut region = generate(id)?.region;
        region.heights_mm[0] += 1;
        Ok(WorldBundle::new(region)?)
    };
    assert_eq!(
        Atlas::restore(altered, &saved).err(),
        Some("Region differs from the one saved")
    );
    // A damaged save or another seed's terrain is refused.
    let tampered = text.replacen("\"tick\":", "\"tick\":1", 1);
    assert_eq!(
        Atlas::restore(generate, tampered.as_bytes()).err(),
        Some("Atlas digest mismatch")
    );
    let elsewhere = |id: RegionId| {
        generate(RegionId {
            seed: id.seed + 1,
            ..id
        })
    };
    assert_eq!(
        Atlas::restore(elsewhere, &saved).err(),
        Some("Region source returned another region")
    );
}

#[test]
fn a_region_that_cannot_be_generated_turns_the_actor_back() {
    let mut atlas = Atlas::new(SEED, 1, |id: RegionId| {
        if id.x == 0 {
            generate(id)
        } else {
            Err("the map ends here".into())
        }
    })
    .unwrap();
    let refused = walk_out(&mut atlas, 1);
    assert_eq!(
        (refused.from, refused.to, refused.outcome),
        (HOME, EAST, Err("Region generation failed"))
    );
    assert_eq!(atlas.whereabouts(0).unwrap().0, HOME);
    assert_eq!(atlas.status(HOME), Some(RegionStatus::Active));
    assert_eq!(atlas.status(EAST), None);
    // The world keeps running, and the bad intent of one frame changes nothing.
    let digest = atlas.digest().unwrap();
    assert_eq!(
        atlas.step(&[Move([STRIDE, STRIDE, 0])]),
        Err("Movement exceeds one tick")
    );
    assert_eq!(atlas.digest().unwrap(), digest);
    idle(&mut atlas, SECOND);
}

#[test]
fn two_actors_keep_two_regions_running_and_restore_alike() {
    let mut atlas = Atlas::new(SEED, 2, generate).unwrap();
    let east = [Move([STRIDE, 0, 0]), Move([0; 3])];
    let crossing = (0..WALK_LIMIT_TICKS)
        .find_map(|_| atlas.step(&east).unwrap().pop())
        .unwrap();
    assert_eq!((crossing.actor, crossing.to), (0, EAST));
    // Each region runs for the actor standing in it, on the one world tick.
    for _ in 0..3 * SECOND {
        assert_eq!(atlas.step(&[Move([0; 3]), Gather]).map(|c| c.len()), Ok(0));
    }
    assert_eq!(atlas.status(HOME), Some(RegionStatus::Active));
    assert_eq!(atlas.status(EAST), Some(RegionStatus::Active));
    assert_eq!(atlas.region(HOME).unwrap().tick(), atlas.tick());
    assert_eq!(atlas.region(EAST).unwrap().tick(), atlas.tick());
    assert_eq!(atlas.whereabouts(1).unwrap().0, HOME);
    // An intent is checked in the region its actor stands in, and what it
    // earns stays with that actor.
    let home = atlas.region(HOME).unwrap();
    assert_eq!(home.inventory(1).unwrap().items().len(), 3);
    assert!(home.inventory(0).unwrap().items().is_empty());
    assert!(
        atlas
            .region(EAST)
            .unwrap()
            .inventory(1)
            .unwrap()
            .items()
            .is_empty()
    );

    // The slot each region keeps for the absent actor restores to the same state.
    let mut restored = Atlas::restore(generate, &atlas.save().unwrap()).unwrap();
    for world in [&mut atlas, &mut restored] {
        for _ in 0..2 * SECOND {
            world
                .step(&[Move([0, 0, STRIDE]), Move([-STRIDE, 0, 0])])
                .unwrap();
        }
    }
    assert_eq!(restored.digest().unwrap(), atlas.digest().unwrap());
    for region in [HOME, EAST] {
        assert_eq!(
            restored.region(region).unwrap().digest().unwrap(),
            atlas.region(region).unwrap().digest().unwrap(),
            "{region:?}"
        );
    }
}

#[test]
fn extreme_actor_count_is_rejected_before_allocation() {
    assert!(Atlas::new(SEED, usize::MAX, generate).is_err());
}

#[test]
fn rapid_border_reversals_survive_eviction_and_second_boundaries() {
    let mut live = world();
    assert_eq!(walk_out(&mut live, 1).outcome, Ok(()));
    let mut restored = Atlas::restore(generate, &live.save().unwrap()).unwrap();
    for step in 0..2 * SECOND {
        let (dx, to) = if step % 2 == 0 {
            (-STRIDE, HOME)
        } else {
            (STRIDE, EAST)
        };
        if step % 29 == 0 {
            restored.unload_dormant();
        }
        for atlas in [&mut live, &mut restored] {
            let crossings = atlas.step(&[Move([dx, 0, 0])]).unwrap();
            assert_eq!(crossings.len(), 1);
            assert_eq!((crossings[0].to, crossings[0].outcome), (to, Ok(())));
            let region = atlas.region(to).unwrap();
            assert_eq!(region.tick(), atlas.tick());
            assert_eq!(region.clock(), atlas.clock());
            assert_eq!(atlas.digest().unwrap(), atlas.digest_uncached().unwrap());
        }
        assert_eq!(live.digest().unwrap(), restored.digest().unwrap());
    }
}

#[test]
fn generated_worlds_replay_across_mid_jump_and_mid_task_saves() {
    for seed in [0, 42, 9999] {
        let mut first = Atlas::new(seed, 2, generate).unwrap();
        let mut second = Atlas::new(seed, 2, generate).unwrap();
        for tick in 0..180 {
            let dx = ((tick * 37 + seed % 81) % 81) as i16 - 40;
            let inputs = [Move([dx, 60, -dx / 2]), Gather];
            assert_eq!(first.step(&inputs).unwrap(), second.step(&inputs).unwrap());
            if [1, 58, 59, 60, 119].contains(&tick) {
                second = Atlas::restore(generate, &second.save().unwrap()).unwrap();
            }
            assert_eq!(first.digest().unwrap(), first.digest_uncached().unwrap());
            assert_eq!(second.digest().unwrap(), second.digest_uncached().unwrap());
            assert_eq!(
                first.digest().unwrap(),
                second.digest().unwrap(),
                "seed {seed} tick {tick}"
            );
        }
        assert_eq!(first.save().unwrap(), second.save().unwrap());
    }
}

#[test]
fn malformed_saves_are_rejected_at_both_boundaries() {
    let mut atlas = world();
    idle(&mut atlas, 1);
    let bundle = generate(RegionId {
        seed: SEED,
        x: 0,
        z: 0,
    })
    .unwrap();
    let region = atlas.region(HOME).unwrap();
    for (save, is_atlas) in [
        (atlas.save().unwrap(), true),
        (region.save().unwrap(), false),
    ] {
        let reject = |bytes: &[u8]| {
            if is_atlas {
                assert!(Atlas::restore(generate, bytes).is_err());
            } else {
                assert!(Simulation::restore(&bundle, bytes).is_err());
            }
        };
        for cut in [0, 1, 64, save.len() / 2, save.len() - 1] {
            reject(&save[..cut]);
        }
        let mut bad = save.clone();
        bad.push(b'!');
        reject(&bad);
        let mut value: serde_json::Value = serde_json::from_slice(&save).unwrap();
        value[1]["schema"] = serde_json::json!(u32::MAX);
        let bad = serde_json::to_vec(&value).unwrap();
        let reason = if is_atlas {
            Atlas::restore(generate, &bad).err()
        } else {
            Simulation::restore(&bundle, &bad).err()
        };
        assert_eq!(
            reason,
            Some(if is_atlas {
                "Unsupported atlas schema"
            } else {
                "Unsupported checkpoint schema"
            })
        );
    }
}

#[test]
fn a_dodge_crosses_a_border_and_survives_a_save_on_the_way() {
    let mut live = world();
    assert_eq!(walk_out(&mut live, 1).outcome, Ok(()));
    // The burst itself stops at the seam. Only a walk toward it crosses.
    assert_eq!(live.step(&[Dodge([-1, 0])]), Ok(Vec::new()));
    let mut other = Atlas::restore(generate, &live.save().unwrap()).unwrap();
    for atlas in [&mut live, &mut other] {
        let crossed = atlas.step(&[Move([-STRIDE, 0, 0])]).unwrap();
        assert_eq!((crossed[0].to, crossed[0].outcome), (HOME, Ok(())));
        let (home, left) = (atlas.region(HOME).unwrap(), atlas.region(EAST).unwrap());
        let dodge = home.dodge(0).unwrap();
        assert_eq!((dodge.direction(), dodge.motion_ticks()), ([-1, 0], 8));
        assert_eq!(home.stamina(0).unwrap().current(), MAX_STAMINA - DODGE_COST);
        // Nothing stays behind with the parked slot.
        assert_eq!(left.dodge(0), None);
        assert!(left.stamina(0).unwrap().is_idle());
    }
    let entered = live.world_position(0).unwrap();
    for tick in 0..120 {
        for atlas in [&mut live, &mut other] {
            assert_eq!(atlas.step(&[Move([0; 3])]), Ok(Vec::new()));
        }
        assert_eq!(live.digest().unwrap(), other.digest().unwrap(), "{tick}");
        // Mid-burst, first recovery tick, last one, ready, waiting and full.
        if [2, 8, 18, 19, 40, 118].contains(&tick) {
            other = Atlas::restore(generate, &other.save().unwrap()).unwrap();
        }
    }
    // The eight ticks left on arrival carry on into the new region.
    let run = entered[0] - live.world_position(0).unwrap()[0];
    assert!((1_100..=1_205).contains(&run), "{run}");
    let home = live.region(HOME).unwrap();
    assert!(home.stamina(0).unwrap().is_idle() && home.dodge(0).is_none());
}

#[test]
fn expedition_turns_wait_for_a_dodge_to_recover() {
    let mut atlas = Atlas::new(SEED, 2, generate).unwrap();
    let join = Expedition {
        id: 1,
        action: Intent::Join,
    };
    assert_eq!(atlas.check(0, join), Ok(()));
    atlas.step(&[Dodge([1, 0])]).unwrap();
    let (mut burst, mut recovery) = (0, 0);
    while let Some(dodge) = atlas.region(HOME).unwrap().dodge(0) {
        if dodge.motion_ticks() > 0 {
            burst += 1;
        } else {
            recovery += 1;
        }
        let before = atlas.digest().unwrap();
        assert_eq!(atlas.check(0, join), Err("Still dodging"));
        assert_eq!(atlas.step(&[join]), Err("Still dodging"));
        assert_eq!(atlas.digest().unwrap(), before);
        // The other seat is not dodging.
        assert_eq!(atlas.check(1, join), Ok(()));
        idle(&mut atlas, 1);
    }
    assert_eq!((burst, recovery), (9, 12));
    let revision = atlas.expedition_revision();
    let mut accepted = false;
    atlas
        .step_with_replies(&[join], |slot, outcome| {
            accepted = slot == 0 && outcome.is_ok();
        })
        .unwrap();
    assert!(accepted);
    assert_eq!(atlas.expedition_revision(), revision + 1);
}

/// Both fixtures were written at 248fc13. The digests after a day boundary
/// were recorded at b226356, the commit before trust decay was added.
#[test]
fn unconfigured_save_is_byte_identical() {
    let region = include_bytes!("fixtures/248fc13-region.json");
    let world = include_bytes!("fixtures/248fc13-atlas.json");
    let hamlet = village::village(RegionId {
        seed: 3,
        x: 0,
        z: 0,
    })
    .unwrap();
    let mut sim = Simulation::restore(&hamlet, region).unwrap();
    let mut atlas = Atlas::restore(village::village, world).unwrap();
    assert_eq!(sim.save().unwrap(), region);
    assert_eq!(atlas.save().unwrap(), world);
    while atlas.tick() <= DAY_SECONDS * SECOND {
        sim.step(&[]).unwrap();
        atlas.step(&[]).unwrap();
    }
    let trusted = |r: &Resident| r.routine.neighbours.values().any(|bond| bond.trust > 2);
    assert!(sim.residents().iter().any(trusted));
    assert_eq!(
        sim.digest().unwrap(),
        "051da9e621b80091901bef7da1904bd36208794a159115a5239b863e7a3d1f3a"
    );
    assert_eq!(
        atlas.digest().unwrap(),
        "3aab0e2bdf1c8d3244d89a65a6284d23d0bff6cb1d07578ef9b80e141dcdcb3a"
    );
    for bytes in [sim.save().unwrap(), atlas.save().unwrap()] {
        assert!(!String::from_utf8(bytes).unwrap().contains("trust_decay"));
    }
}
