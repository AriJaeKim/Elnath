use super::*;

fn scanned_count(atlas: &Atlas) -> usize {
    atlas
        .regions
        .values()
        .filter(|entry| matches!(entry.slot, Slot::Loaded { occupants: 0, .. }))
        .count()
}

#[test]
fn unchanged_history_skips_trim_scans() {
    use std::{hint::black_box, time::Instant};

    // Synthetic history for the scan only. No save or terrain generation
    // needed for these stored slots: the old predicate only reads the tag.
    let mut atlas = Atlas::new(42, 1, hamlet).unwrap();
    let delta = atlas.region([0, 0]).unwrap().delta().into_owned();
    for x in 1..10_000 {
        atlas
            .regions
            .insert([x, 0], RegionEntry::new(Slot::Stored(delta.clone())));
    }
    for _ in 0..60 {
        atlas.step(&[]).unwrap();
    }
    assert_eq!(atlas.trim_scans, 0);
    assert_eq!(atlas.visited().count() * 60, 600_000);

    // Isolate the old count pass from the separate occupied-region step.
    let start = Instant::now();
    for _ in 0..60 {
        assert_eq!(scanned_count(black_box(&atlas)), 0);
    }
    let before = start.elapsed();
    let start = Instant::now();
    for _ in 0..60 {
        assert!(black_box(&atlas).dormant_loaded() <= DORMANT_LOADED_MAX);
    }
    println!(
        "trim guard, 60 ticks, 10000 slots: {before:?} -> {:?}",
        start.elapsed()
    );
}

#[test]
fn refused_load_at_budget_evicts_the_oldest_then_lowest_coordinate() {
    let mut atlas = Atlas::new(42, 1, |id| {
        let mut region = hamlet(id)?.region;
        region.settlement.centre = PositionMm([15_550, 0, 8_000]);
        if id.x == 1 {
            region.spacing_mm = 5_000;
        }
        WorldBundle::new(region).map_err(|_| "invalid hamlet")
    })
    .unwrap();
    // Equal ticks, reverse insertion order. The first refusal should evict
    // the lowest coordinate, leaving the refused neighbour loaded.
    for x in (1..=DORMANT_LOADED_MAX as i32).rev() {
        atlas.load([-x, 0]).unwrap();
    }
    assert_eq!(atlas.dormant_loaded(), DORMANT_LOADED_MAX);
    let east = Move([crate::MM_PER_TICK as i16, 0, 0]);
    for _ in 0..2 {
        let crossings = atlas.step(&[east]).unwrap();
        assert_eq!(
            crossings[0].outcome,
            Err("Neighbouring regions differ in size")
        );
        assert!(atlas.region([1, 0]).is_some());
        assert!(atlas.region([-(DORMANT_LOADED_MAX as i32), 0]).is_none());
        assert_eq!(atlas.dormant_loaded(), DORMANT_LOADED_MAX);
        assert_eq!(scanned_count(&atlas), DORMANT_LOADED_MAX);
        assert_eq!(atlas.trim_scans, 1);
    }
    let bytes = atlas.save().unwrap();
    atlas.unload_dormant();
    atlas.unload_dormant();
    assert_eq!(atlas.trim_scans, 2);
    assert_eq!(atlas.dormant_loaded(), 0);
    assert_eq!(scanned_count(&atlas), 0);
    assert_eq!(bytes, atlas.save().unwrap());
}

#[test]
fn crossings_restore_and_forced_unloads_replay_identically() {
    let mut empty = Atlas::new(42, 0, hamlet).unwrap();
    assert_eq!(empty.dormant_loaded(), 1);
    empty.unload_dormant();
    assert_eq!(empty.dormant_loaded(), 0);

    let mut atlas = Atlas::new(42, 2, hamlet).unwrap();
    let mut replay = Atlas::new(42, 2, hamlet).unwrap();
    let east = Move([crate::MM_PER_TICK as i16, 0, 0]);
    let mut crossed = 0;
    // Leave together, then split and rejoin to exercise first/last occupant
    // transitions and restoration of both shared and distinct regions.
    for _ in 0..3000 {
        let inputs = [east, east];
        let crossings = atlas.step(&inputs).unwrap();
        assert_eq!(replay.step(&inputs).unwrap(), crossings);
        if crossings.is_empty() {
            continue;
        }
        assert_eq!(crossings.len(), 2);
        assert!(crossings.iter().all(|c| c.outcome.is_ok()));
        crossed += 1;
        assert_eq!(atlas.dormant_loaded(), crossed.min(DORMANT_LOADED_MAX));
        assert_eq!(atlas.dormant_loaded(), scanned_count(&atlas));
        assert_eq!(atlas.trim_scans, crossed.saturating_sub(DORMANT_LOADED_MAX));
        let oldest = crossed.saturating_sub(DORMANT_LOADED_MAX) as i32;
        for x in 0..crossed as i32 {
            assert_eq!(atlas.region([x, 0]).is_some(), x >= oldest);
        }
        replay.unload_dormant();
        assert_eq!(atlas.save().unwrap(), replay.save().unwrap());
        assert_eq!(atlas.digest().unwrap(), replay.digest_uncached().unwrap());
        if crossed == DORMANT_LOADED_MAX + 2 {
            break;
        }
    }
    assert_eq!(crossed, DORMANT_LOADED_MAX + 2);
    let west = Move([-(crate::MM_PER_TICK as i16), 0, 0]);
    for inputs in [[west, Move([0; 3])], [Move([0; 3]), west]] {
        replay = Atlas::restore(hamlet, &atlas.save().unwrap()).unwrap();
        assert_eq!(replay.dormant_loaded(), 0);
        let crossings = atlas.step(&inputs).unwrap();
        assert_eq!(crossings.len(), 1);
        assert_eq!(crossings, replay.step(&inputs).unwrap());
        assert_eq!(replay.dormant_loaded(), scanned_count(&replay));
        assert_eq!(atlas.dormant_loaded(), scanned_count(&atlas));
        assert_eq!(replay.trim_scans, 0);
        assert_eq!(atlas.save().unwrap(), replay.save().unwrap());
        assert_eq!(atlas.digest().unwrap(), replay.digest_uncached().unwrap());
    }
}

/// The selection this replaced: sort everything, take the excess.
fn sorted_victims(mut dormant: Vec<(u64, RegionCoord)>, keep: usize) -> Vec<(u64, RegionCoord)> {
    dormant.sort_unstable();
    let excess = dormant.len().saturating_sub(keep);
    dormant.truncate(excess);
    dormant
}

#[test]
fn eviction_victims_cover_empty_single_ties_and_multi() {
    assert!(eviction_victims(Vec::new(), 0).is_empty());
    assert!(eviction_victims(Vec::new(), DORMANT_LOADED_MAX).is_empty());
    let one = vec![(7, [3, -2])];
    assert_eq!(eviction_victims(one.clone(), 0), one);
    assert!(eviction_victims(one, 1).is_empty());
    // Equal ticks break by x, then z, including negative coordinates.
    let ties = vec![(5, [1, 0]), (5, [-1, 4]), (5, [-1, -4]), (5, [0, 0])];
    assert_eq!(eviction_victims(ties.clone(), 3), [(5, [-1, -4])]);
    assert_eq!(
        eviction_victims(ties, 1),
        [(5, [-1, -4]), (5, [-1, 4]), (5, [0, 0])]
    );
    // Tick beats coordinate.
    let mixed = vec![(9, [-9, -9]), (0, [9, 9]), (u64::MAX, [0, 0]), (0, [8, 9])];
    assert_eq!(eviction_victims(mixed, 2), [(0, [8, 9]), (0, [9, 9])]);
}

#[test]
fn eviction_victims_match_a_full_sort_for_every_count_and_order() {
    // Few distinct ticks force ties. 41 is a prime above every length, so the
    // stride permutes the unique coordinates.
    for len in 0..=40_i32 {
        let dormant: Vec<(u64, RegionCoord)> = (0..len)
            .map(|i| {
                let k = (i * 41) % len;
                ((k % 3) as u64, [k / 5 - 3, 2 - k % 5])
            })
            .collect();
        let mut reversed = dormant.clone();
        reversed.reverse();
        for keep in 0..=len as usize + 1 {
            let expected = sorted_victims(dormant.clone(), keep);
            assert_eq!(eviction_victims(dormant.clone(), keep), expected);
            assert_eq!(eviction_victims(reversed.clone(), keep), expected);
        }
    }
}
