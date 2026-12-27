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
