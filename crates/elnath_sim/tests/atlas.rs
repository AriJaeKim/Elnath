//! Several generated regions of one seed as a single world: walking over a
//! border, an empty region catching up on return, and a save without terrain.
use RegionIntent::*;
use elnath_sim::*;
use elnath_worldgen::{CLIENT_PREFETCH_WORKERS, Prefetcher, RegionGenerator, generate};
use std::{
    collections::BTreeSet,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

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
/// How far ahead of a border the prefetch tests look.
const HORIZON_MM: i32 = 5_000;

fn world() -> Atlas {
    Atlas::new(SEED, 1, generate).unwrap()
}

fn idle(atlas: &mut Atlas, ticks: u64) {
    for _ in 0..ticks {
        assert_eq!(atlas.step(&[Move([0; 3])]), Ok(Vec::new()));
    }
}

/// Walks actor 0 along X, stepping aside along Z around whatever is in the way.
struct Walk {
    direction: i16,
    stuck: u32,
    detour: u32,
    side: i16,
}

impl Walk {
    fn along(direction: i16) -> Self {
        Self {
            direction,
            stuck: 0,
            detour: 0,
            side: STRIDE,
        }
    }

    fn step(&mut self, atlas: &mut Atlas) -> Option<Crossing> {
        let before = atlas.world_position(0).unwrap();
        let delta = if self.detour > 0 {
            self.detour -= 1;
            [0, 0, self.side]
        } else {
            [self.direction * STRIDE, 0, 0]
        };
        let crossing = atlas.step(&[Move(delta)]).unwrap().pop();
        if crossing.is_some() {
            return crossing;
        }
        let after = atlas.world_position(0).unwrap();
        self.stuck = if after[0] == before[0] && self.detour == 0 {
            self.stuck + 1
        } else {
            0
        };
        if self.stuck == STUCK_TICKS {
            (self.stuck, self.detour, self.side) = (0, DETOUR_TICKS, -self.side);
        }
        None
    }
}

/// Walk until a border crossing is attempted. Also returns the world position
/// one tick before the crossing.
fn walk_out_from(atlas: &mut Atlas, direction: i16) -> (Crossing, [i64; 3]) {
    let mut walk = Walk::along(direction);
    for _ in 0..WALK_LIMIT_TICKS {
        let before = atlas.world_position(0).unwrap();
        if let Some(crossing) = walk.step(atlas) {
            return (crossing, before);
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
    for _ in 0..BUY_COST as u64 * SECOND {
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
        payment: [0, 1, 2],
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
    // They stocked the stall meanwhile. Pieces from before may still be on it.
    assert!(awake.market().len() <= MARKET_CAPACITY);
    let made_away = |item: &Item| ListingId::of(*item).is_some_and(|id| id.tick > since);
    assert!(awake.market().iter().any(made_away));
    for &item in awake.market() {
        let id = ListingId::of(item).unwrap();
        assert!(id.tick <= atlas.tick());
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
        assert_eq!((dodge.direction(), dodge.motion_ticks()), ([-1, 0], 18));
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
        if [2, 18, 40, 41, 50, 118].contains(&tick) {
            other = Atlas::restore(generate, &other.save().unwrap()).unwrap();
        }
    }
    // The eighteen ticks left on arrival carry on into the new region.
    let run = entered[0] - live.world_position(0).unwrap()[0];
    assert!((1_300..=1_355).contains(&run), "{run}");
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
    assert_eq!((burst, recovery), (19, 24));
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

fn id([x, z]: RegionCoord) -> RegionId {
    RegionId { seed: SEED, x, z }
}

fn bundle(at: RegionCoord) -> WorldBundle {
    generate(id(at)).unwrap()
}

/// A world that counts how often it generates a region itself.
fn counted_world() -> (Atlas, impl Fn() -> usize) {
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&calls);
    let atlas = Atlas::new(SEED, 1, move |id| {
        counter.fetch_add(1, Ordering::Relaxed);
        generate(id)
    });
    (atlas.unwrap(), move || calls.load(Ordering::Relaxed))
}

fn assert_same_world(a: &Atlas, b: &Atlas) {
    assert_eq!(a.tick(), b.tick());
    assert_eq!(a.digest().unwrap(), b.digest().unwrap());
    assert_eq!(a.save().unwrap(), b.save().unwrap());
}

#[test]
fn prefetch_candidates_are_the_missing_neighbours_an_actor_approaches() {
    let mut atlas = world();
    let side = i32::from(bundle(HOME).region.side);
    let width = (side - 1) * bundle(HOME).region.spacing_mm as i32;
    let PositionMm([x, _, z]) = atlas.whereabouts(0).unwrap().1;
    // From the settlement every neighbour is listed exactly from its own
    // distance on, and nearer ones come first.
    let gap = |step: i32, at: i32| match step {
        -1 => at,
        0 => 0,
        _ => width - at,
    };
    let mut expected = Vec::new();
    for step_x in -1..=1 {
        for step_z in -1..=1 {
            if (step_x, step_z) != (0, 0) {
                expected.push((gap(step_x, x).max(gap(step_z, z)), [step_x, step_z]));
            }
        }
    }
    expected.sort_unstable();
    let all: Vec<_> = expected.iter().map(|&(_, at)| id(at)).collect();
    assert_eq!(atlas.prefetch_candidates(0, i32::MAX), all);
    for &(gap, at) in &expected {
        assert!(atlas.prefetch_candidates(0, gap).contains(&id(at)));
        assert!(!atlas.prefetch_candidates(0, gap - 1).contains(&id(at)));
    }
    for horizon in [HORIZON_MM, 0, -1, i32::MIN] {
        assert_eq!(atlas.prefetch_candidates(0, horizon), []);
    }
    assert_eq!(atlas.prefetch_candidates(1, i32::MAX), []);

    // Walking east brings only the eastern neighbour into the horizon.
    let mut walk = Walk::along(1);
    while atlas.prefetch_candidates(0, HORIZON_MM).is_empty() {
        assert_eq!(walk.step(&mut atlas), None);
    }
    assert_eq!(atlas.prefetch_candidates(0, HORIZON_MM), [id(EAST)]);
    let near = atlas.whereabouts(0).unwrap().1.0[0];
    assert!((width - HORIZON_MM..width - HORIZON_MM + i32::from(STRIDE)).contains(&near));

    // A staged region is no longer a candidate, nor is one in memory. One
    // reduced to its delta needs its terrain again.
    assert_eq!(atlas.stage_prefetched(bundle(EAST)), Ok(true));
    assert_eq!(atlas.prefetch_candidates(0, HORIZON_MM), []);
    assert_eq!(walk_out(&mut atlas, 1).outcome, Ok(()));
    assert!(!atlas.prefetch_candidates(0, i32::MAX).contains(&id(HOME)));
    atlas.unload_dormant();
    assert_eq!(atlas.prefetch_candidates(0, i32::MAX)[0], id(HOME));
}

#[test]
fn a_failed_region_is_neither_a_candidate_nor_staged() {
    let mut atlas = Atlas::new(SEED, 1, |id: RegionId| {
        if id.x == 0 {
            generate(id)
        } else {
            Err("the map ends here".into())
        }
    })
    .unwrap();
    assert!(atlas.prefetch_candidates(0, i32::MAX).contains(&id(EAST)));
    let refused = Err("Region generation failed");
    assert_eq!(walk_out(&mut atlas, 1).outcome, refused);
    assert!(!atlas.prefetch_candidates(0, i32::MAX).contains(&id(EAST)));
    assert_eq!(atlas.stage_prefetched(bundle(EAST)), Ok(false));
    assert_eq!(atlas.prefetched().count(), 0);
    assert_eq!(walk_out(&mut atlas, 1).outcome, refused);
}

#[test]
fn staging_refuses_foreign_and_damaged_regions_and_changes_no_state() {
    let mut atlas = world();
    idle(&mut atlas, SECOND);
    let (digest, saved) = (atlas.digest().unwrap(), atlas.save().unwrap());

    let foreign = generate(RegionId {
        seed: SEED + 1,
        ..id(EAST)
    });
    assert!(atlas.stage_prefetched(foreign.unwrap()).is_err());
    let mut tampered = bundle(EAST);
    tampered.region.heights_mm[0] += 1;
    assert!(atlas.stage_prefetched(tampered.clone()).is_err());
    assert_eq!(atlas.stage_prefetched(bundle(HOME)), Ok(false));
    assert_eq!(atlas.prefetched().count(), 0);

    assert_eq!(atlas.stage_prefetched(bundle(EAST)), Ok(true));
    assert_eq!(atlas.stage_prefetched(bundle(EAST)), Ok(false));
    assert!(atlas.stage_prefetched(tampered).is_err());
    assert_eq!(atlas.prefetched().collect::<Vec<_>>(), [EAST]);

    assert_eq!(atlas.tick(), SECOND);
    assert_eq!(atlas.visited().collect::<Vec<_>>(), [HOME]);
    assert_eq!(atlas.status(EAST), None);
    assert_eq!(atlas.digest().unwrap(), digest);
    assert_eq!(atlas.save().unwrap(), saved);
    // The cache is memory only. A restored world starts without it.
    let restored = Atlas::restore(generate, &saved).unwrap();
    assert_eq!(restored.prefetched().count(), 0);

    // An intact bundle on other ground than a dormant region was simulated on
    // is refused, so it cannot bar the way back.
    assert_eq!(walk_out(&mut atlas, 1).outcome, Ok(()));
    atlas.unload_dormant();
    let mut altered = bundle(HOME).region;
    altered.heights_mm[0] += 1;
    let altered = WorldBundle::new(altered).unwrap();
    assert!(altered.verify());
    assert_eq!(
        atlas.stage_prefetched(altered),
        Err("Region differs from the one saved".into())
    );
    assert_eq!(walk_out(&mut atlas, -1).outcome, Ok(()));
}

#[test]
fn crossing_into_a_staged_region_generates_nothing_and_changes_no_byte() {
    let (mut control, control_calls) = counted_world();
    let (mut ahead, ahead_calls) = counted_world();
    // East into a new region, then back into one reduced to its delta.
    for (direction, to) in [(1, EAST), (-1, HOME)] {
        let mut walks = [Walk::along(direction), Walk::along(direction)];
        let crossed = (0..WALK_LIMIT_TICKS).any(|tick| {
            for region in ahead.prefetch_candidates(0, HORIZON_MM) {
                let made = generate(region).unwrap();
                assert_eq!(ahead.stage_prefetched(made), Ok(true));
            }
            let before = (control_calls(), ahead_calls());
            let waiting = ahead.prefetched().any(|at| at == to);
            let [on_demand, staged] = &mut walks;
            let crossing = on_demand.step(&mut control);
            assert_eq!(staged.step(&mut ahead), crossing);
            let Some(crossing) = crossing else {
                assert_eq!((control_calls(), ahead_calls()), before);
                if tick % SECOND == 0 {
                    assert_same_world(&control, &ahead);
                }
                return false;
            };
            assert_eq!((crossing.to, crossing.outcome), (to, Ok(())));
            assert!(waiting);
            assert_eq!((control_calls(), ahead_calls()), (before.0 + 1, before.1));
            assert!(ahead.prefetched().all(|at| at != to));
            true
        });
        assert!(crossed);
        assert_same_world(&control, &ahead);
        for atlas in [&mut control, &mut ahead] {
            idle(atlas, 2 * SECOND);
            atlas.unload_dormant();
        }
        assert_same_world(&control, &ahead);
        let digest = |atlas: &Atlas| atlas.region(to).unwrap().digest().unwrap();
        assert_eq!(digest(&control), digest(&ahead));
    }
    // Only the first region of the world was generated by the world itself.
    assert_eq!((control_calls(), ahead_calls()), (3, 1));
}

#[test]
fn a_full_prefetch_cache_drops_the_region_staged_first() {
    let mut control = world();
    let (mut atlas, calls) = counted_world();
    let digest = atlas.digest().unwrap();
    assert_eq!(atlas.stage_prefetched(bundle(EAST)), Ok(true));
    // Far regions nobody reaches here. Relabelled ground is enough to fill a cache.
    let ground = bundle(HOME).region;
    let far: Vec<RegionCoord> = (0..PREFETCH_CACHE_MAX as i32)
        .map(|i| [50 - i, i])
        .collect();
    for (staged, &at) in far.iter().enumerate() {
        let mut region = ground.clone();
        region.id = id(at);
        let filler = WorldBundle::new(region).unwrap();
        assert_eq!(atlas.stage_prefetched(filler), Ok(true));
        let kept = atlas.prefetched().collect::<Vec<_>>();
        let expected = [EAST].into_iter().chain(far[..=staged].iter().copied());
        let expected = expected.collect::<Vec<_>>();
        let dropped = expected.len().saturating_sub(PREFETCH_CACHE_MAX);
        assert_eq!(kept, expected[dropped..]);
        assert_eq!(atlas.digest().unwrap(), digest);
    }
    assert_eq!(atlas.prefetched().collect::<Vec<_>>(), far);

    // The dropped region is a candidate again, and is generated on demand.
    assert!(atlas.prefetch_candidates(0, i32::MAX).contains(&id(EAST)));
    let before = calls();
    for world in [&mut control, &mut atlas] {
        assert_eq!(walk_out(world, 1).to, EAST);
    }
    assert_eq!(calls(), before + 1);
    assert_same_world(&control, &atlas);
}

fn verified(bundle: WorldBundle) -> VerifiedBundle {
    VerifiedBundle::new(bundle).unwrap()
}

#[test]
fn a_full_cache_first_drops_regions_nobody_is_near() {
    let (mut atlas, calls) = counted_world();
    let digest = atlas.digest().unwrap();
    let mut walk = Walk::along(1);
    while atlas.prefetch_plan(HORIZON_MM).wanted.is_empty() {
        assert_eq!(walk.step(&mut atlas), None);
    }
    assert_ne!(atlas.digest().unwrap(), digest);
    let plan = atlas.prefetch_plan(HORIZON_MM);
    assert_eq!(
        (plan.wanted, plan.free),
        (vec![id(EAST)], PREFETCH_CACHE_MAX)
    );

    // The one region an actor is near is staged first and outlives a full
    // cache of others, which leave in the order they came.
    let ground = bundle(HOME).region;
    let filler = |i: i32| {
        let mut region = ground.clone();
        region.id = id([50 + i, 0]);
        verified(WorldBundle::new(region).unwrap())
    };
    assert_eq!(
        atlas.stage_ready(vec![verified(bundle(EAST))], HORIZON_MM),
        1
    );
    for i in 0..2 * PREFETCH_CACHE_MAX as i32 {
        assert_eq!(atlas.stage_ready(vec![filler(i)], HORIZON_MM), 1);
        let oldest = (i + 2 - PREFETCH_CACHE_MAX as i32).max(0);
        let expected = [EAST].into_iter().chain((oldest..=i).map(|i| [50 + i, 0]));
        assert!(atlas.prefetched().eq(expected));
        // Slots of regions nobody is near count as free.
        let plan = atlas.prefetch_plan(HORIZON_MM);
        assert_eq!((plan.wanted, plan.free), (vec![], PREFETCH_CACHE_MAX - 1));
    }
    let before = calls();
    assert_eq!(walk_out(&mut atlas, 1).outcome, Ok(()));
    assert_eq!(calls(), before);
}

#[test]
fn a_plan_covers_every_actor_and_a_full_cache_keeps_the_nearest() {
    let mut atlas = Atlas::new(SEED, 2, generate).unwrap();
    assert_eq!(walk_out(&mut atlas, 1).outcome, Ok(()));
    // Two regions side by side have ten missing neighbours, more than fit.
    let missing: BTreeSet<_> = (0..2)
        .flat_map(|actor| atlas.prefetch_candidates(actor, i32::MAX))
        .collect();
    assert_eq!(missing.len(), 10);
    let plan = atlas.prefetch_plan(i32::MAX);
    assert_eq!(plan.free, PREFETCH_CACHE_MAX);
    assert_eq!(plan.wanted.len(), PREFETCH_CACHE_MAX);
    assert_eq!(plan.wanted[0], atlas.prefetch_candidates(0, i32::MAX)[0]);

    let made = missing.iter().rev();
    let made = made.map(|&id| verified(generate(id).unwrap())).collect();
    assert_eq!(atlas.stage_ready(made, i32::MAX), 10);
    let kept: BTreeSet<_> = atlas.prefetched().map(id).collect();
    assert_eq!(kept, plan.wanted.into_iter().collect());
    let plan = atlas.prefetch_plan(i32::MAX);
    assert_eq!((plan.wanted, plan.free), (vec![], 0));
}

#[test]
fn a_plan_for_some_actors_leaves_the_cache_to_their_neighbours() {
    let mut atlas = Atlas::new(SEED, 2, generate).unwrap();
    assert_eq!(walk_out(&mut atlas, 1).outcome, Ok(()));
    // Actor 1 still stands in the first region, the second is in memory.
    let mine = atlas.prefetch_candidates(1, i32::MAX);
    assert_eq!(mine.len(), 7);
    let plan = atlas.prefetch_plan_for([1], i32::MAX);
    assert_eq!((&plan.wanted, plan.free), (&mine, PREFETCH_CACHE_MAX));
    let nobody = atlas.prefetch_plan_for([], i32::MAX);
    assert_eq!((nobody.wanted, nobody.free), (vec![], PREFETCH_CACHE_MAX));
    assert_eq!(atlas.prefetch_plan_for([2], i32::MAX).wanted, []);
    let everyone = atlas.prefetch_plan(i32::MAX);
    assert_eq!(atlas.prefetch_plan_for(0..2, i32::MAX), everyone);

    // Of ten staged regions the seven of actor 1 stay. Actor 0 is nearer to
    // some of the others, which a plan for everyone would keep instead.
    let other = atlas.prefetch_candidates(0, i32::MAX);
    let all: BTreeSet<_> = mine.iter().chain(&other).copied().collect();
    let made = all.iter().map(|&id| verified(generate(id).unwrap()));
    assert_eq!(atlas.stage_ready_for(made.collect(), [1], i32::MAX), 10);
    let kept: BTreeSet<_> = atlas.prefetched().map(id).collect();
    assert_eq!(kept.len(), PREFETCH_CACHE_MAX);
    assert!(mine.iter().all(|id| kept.contains(id)));
    assert!(!everyone.wanted.iter().all(|id| kept.contains(id)));
    let plan = atlas.prefetch_plan_for([1], i32::MAX);
    assert_eq!((plan.wanted, plan.free), (vec![], 1));
}

#[test]
fn a_finished_region_that_does_not_fit_is_dropped_and_not_planned_again() {
    let (mut atlas, calls) = counted_world();
    let foreign = generate(RegionId {
        seed: SEED + 1,
        ..id(EAST)
    });
    let foreign = verified(foreign.unwrap());
    assert_eq!(atlas.stage_ready(vec![foreign], i32::MAX), 0);
    assert_eq!(walk_out(&mut atlas, 1).outcome, Ok(()));
    atlas.unload_dormant();
    assert_eq!(atlas.prefetch_plan(HORIZON_MM).wanted, [id(HOME)]);
    assert_eq!(atlas.prefetch_candidates(0, HORIZON_MM), [id(HOME)]);

    let mut altered = bundle(HOME).region;
    altered.heights_mm[0] += 1;
    let altered = verified(WorldBundle::new(altered).unwrap());
    assert_eq!(atlas.stage_ready(vec![altered], HORIZON_MM), 0);
    assert_eq!(atlas.prefetched().count(), 0);
    // Asking again would only repeat the work. The crossing asks `source`.
    assert_eq!(atlas.prefetch_plan(HORIZON_MM).wanted, []);
    assert_eq!(atlas.prefetch_candidates(0, HORIZON_MM), []);
    let before = calls();
    assert_eq!(walk_out(&mut atlas, -1).outcome, Ok(()));
    assert_eq!(calls(), before + 1);
}

/// When a finished region reaches the atlas. All but `Live` wait for the
/// worker threads, so that a run repeats exactly.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Pace {
    Off,
    /// Staged in the tick that asked for it.
    Immediate,
    /// Staged this many ticks after it was asked for.
    Delayed(u64),
    /// Every neighbour asked for at once, then staged one every few ticks, last first.
    Reordered,
    /// The worker panics on the region to the east.
    Panicking,
    /// Staged whenever the threads happen to finish.
    Live,
}

#[derive(Debug, PartialEq)]
struct Trace {
    crossings: Vec<(u64, Crossing)>,
    digests: Vec<String>,
    save: Vec<u8>,
}

struct Ahead {
    pace: Pace,
    prefetcher: Prefetcher,
    /// Finished regions kept back, with the tick that asked for them.
    held: Vec<(u64, VerifiedBundle)>,
}

impl Ahead {
    fn new(pace: Pace) -> Self {
        let workers = match pace {
            Pace::Off => 0,
            _ => CLIENT_PREFETCH_WORKERS,
        };
        let regions = RegionGenerator::default();
        let prefetcher = Prefetcher::new(workers, PREFETCH_CACHE_MAX, move |id| {
            assert!(
                pace != Pace::Panicking || [id.x, id.z] != EAST,
                "injected worker panic"
            );
            regions.generate(id)
        });
        Self {
            pace,
            prefetcher,
            held: Vec::new(),
        }
    }

    fn tick(&mut self, atlas: &mut Atlas) {
        let horizon = match self.pace {
            Pace::Reordered => i32::MAX,
            _ => HORIZON_MM,
        };
        let now = atlas.tick();
        let mut plan = atlas.prefetch_plan(horizon);
        let held = |id: &RegionId| self.held.iter().any(|(_, made)| made.region.id == *id);
        plan.wanted.retain(|id| !held(id));
        let free = plan.free.saturating_sub(self.held.len());
        self.prefetcher.request(&plan.wanted, free);
        assert!(self.prefetcher.in_flight() <= PREFETCH_CACHE_MAX);
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            let made = self.prefetcher.drain();
            self.held.extend(made.into_iter().map(|made| (now, made)));
            if self.pace == Pace::Live || self.prefetcher.in_flight() == 0 {
                break;
            }
            assert!(Instant::now() < deadline, "workers never finished");
            thread::sleep(Duration::from_millis(1));
        }
        let ready: Vec<_> = match self.pace {
            Pace::Delayed(ticks) => {
                let due = |(asked, _): &mut (u64, _)| *asked + ticks <= now;
                self.held.extract_if(.., due).collect()
            }
            Pace::Reordered if now.is_multiple_of(10) => self.held.pop().into_iter().collect(),
            Pace::Reordered => Vec::new(),
            _ => std::mem::take(&mut self.held),
        };
        let ready = ready.into_iter().map(|(_, made)| made).collect();
        atlas.stage_ready(ready, horizon);
        assert!(atlas.prefetched().count() <= PREFETCH_CACHE_MAX);
    }
}

/// East into a new region, on past the horizon, then back into the first one
/// after it was reduced to its delta. Also returns how many regions the world
/// had to generate itself.
fn round_trip(seed: u64, pace: Pace) -> (Trace, usize) {
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&calls);
    let source = move |id| {
        counter.fetch_add(1, Ordering::Relaxed);
        generate(id)
    };
    let mut atlas = Atlas::new(seed, 1, source).unwrap();
    let mut ahead = Ahead::new(pace);
    let (mut crossings, mut digests) = (Vec::new(), Vec::new());
    let mut walk = Walk::along(1);
    let mut turn = u64::MAX;
    while crossings.len() < 2 {
        assert!(atlas.tick() < 2 * WALK_LIMIT_TICKS, "seed {seed} is stuck");
        ahead.tick(&mut atlas);
        if let Some(crossing) = walk.step(&mut atlas) {
            crossings.push((atlas.tick(), crossing));
            turn = atlas.tick() + 3 * SECOND;
        }
        if atlas.tick() == turn {
            atlas.unload_dormant();
            walk = Walk::along(-1);
        }
        if atlas.tick().is_multiple_of(SECOND) {
            digests.push(atlas.digest().unwrap());
        }
    }
    digests.push(atlas.digest().unwrap());
    let save = atlas.save().unwrap();
    let trace = Trace {
        crossings,
        digests,
        save,
    };
    (trace, calls.load(Ordering::Relaxed))
}

fn worker_timing_changes_nothing(seed: u64) {
    let (expected, calls) = round_trip(seed, Pace::Off);
    assert_eq!(calls, 3);
    let route: Vec<_> = expected
        .crossings
        .iter()
        .map(|(_, crossing)| (crossing.to, crossing.outcome))
        .collect();
    assert_eq!(route, [(EAST, Ok(())), (HOME, Ok(()))]);
    for (pace, generated) in [
        (Pace::Immediate, Some(1)),
        (Pace::Delayed(20), Some(1)),
        // Too late for either crossing, so the world generates both.
        (Pace::Delayed(WALK_LIMIT_TICKS), Some(3)),
        (Pace::Reordered, Some(1)),
        (Pace::Panicking, Some(2)),
        (Pace::Live, None),
    ] {
        let (trace, calls) = round_trip(seed, pace);
        assert!(trace == expected, "seed {seed} differs with {pace:?}");
        if let Some(generated) = generated {
            assert_eq!(calls, generated, "seed {seed}, {pace:?}");
        }
    }
}

#[test]
fn worker_timing_changes_nothing_in_seed_7() {
    worker_timing_changes_nothing(7);
}

#[test]
fn worker_timing_changes_nothing_in_seed_42() {
    worker_timing_changes_nothing(42);
}

#[test]
fn worker_timing_changes_nothing_in_seed_99() {
    worker_timing_changes_nothing(99);
}

/// The only change is the water: the same walk over a drained seam lands in the
/// lake bed, so the water alone moves the arrival.
#[test]
fn a_walk_from_the_generated_spawn_over_a_lake_seam_ends_on_the_shore() {
    let cross = |drained: bool| {
        let mut atlas = Atlas::new(5, 1, move |id| {
            let mut region = generate(id).unwrap().region;
            if drained && id.x == 1 {
                region.water_mm.fill(None);
            }
            WorldBundle::new(region)
        })
        .unwrap();
        assert_eq!(walk_out(&mut atlas, 1).outcome, Ok(()));
        let (at, position) = atlas.whereabouts(0).unwrap();
        assert_eq!(at, EAST);
        position.0
    };
    let (bed, shore) = (cross(true), cross(false));
    let id = RegionId {
        seed: 5,
        x: 1,
        z: 0,
    };
    let level = generate(id).unwrap().region.water_mm;
    let level = level.into_iter().flatten().max().unwrap();
    // Positions are capsule centres, 860 mm above flat ground.
    assert!(bed[1] < level && bed[0] == BORDER_REACH_MM, "{bed:?}");
    assert!(shore[1] >= level + 859, "{shore:?}");
}
