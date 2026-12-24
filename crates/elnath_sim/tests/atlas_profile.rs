//! CPU only. Setup, simulation and validation are outside the timed intervals.
#[path = "support/profile.rs"]
mod profile;
#[path = "support/village.rs"]
mod village;

use RegionIntent::*;
use elnath_sim::*;
use profile::Samples;
use village::{toward, village};

const SAMPLE_COUNT: usize = 40;
const STRIDE: i16 = MM_PER_TICK as i16;
const SOUTH: RegionIntent = Move([0, 0, STRIDE]);
const NORTH: RegionIntent = Move([0, 0, -STRIDE]);

fn fixture(seed: u64, count: usize) -> Atlas {
    let mut a = Atlas::new(seed, 1, village).unwrap();
    let home = [0, 0];
    for input in [Gather, Craft(ItemKind::WayfarerRation)] {
        for _ in 0..120 {
            a.step(&[input]).unwrap();
        }
    }
    let ren = a.region(home).unwrap().residents()[0].profile.npc.id;
    for _ in 0..600 {
        let sim = a.region(home).unwrap();
        if sim.check(0, Greet(ren)).is_ok() {
            a.step(&[Greet(ren)]).unwrap();
            break;
        }
        let [x, _, z] = sim.residents()[0].position().0;
        a.step(&[toward(sim, [x, z]).unwrap()]).unwrap();
    }
    let sim = a.region(home).unwrap();
    assert!(!sim.residents()[0].routine.episodes.is_empty());
    assert!(sim.inventory(0).unwrap().items()[0].provenance.is_some());
    for _ in 0..600 {
        let Some(input) = toward(a.region(home).unwrap(), [14950, 15450]) else {
            break;
        };
        a.step(&[input]).unwrap();
    }
    // Stop one stride short of leaving the first region, or just inside the last.
    for _ in 0..500 * count {
        let ([_, row], pos) = a.whereabouts(0).unwrap();
        if (count == 1 && pos.0[2] >= 32000 - BORDER_REACH_MM - i32::from(STRIDE))
            || (count > 1 && row as usize == count - 1)
        {
            assert_eq!(a.visited().count(), count);
            return a;
        }
        for c in a.step(&[SOUTH]).unwrap() {
            c.outcome.unwrap();
        }
    }
    panic!("stuck at {:?}", a.whereabouts(0));
}

#[test]
#[ignore = "opt-in wall-clock profile of up to 64 regions"]
fn profile_atlas() {
    println!("regions operation bytes p50_us p95_us max_us");
    for count in [1, 9, 25, 64] {
        let fixture = fixture(42, count);
        let bytes = fixture.save().unwrap();
        let mut repeated = Samples::default();
        let mut full = Samples::default();
        let mut full_tick = Samples::default();
        let mut full_cross = Samples::default();
        let mut warm_save = Samples::default();
        let mut changed = Samples::default();
        let mut crossed = Samples::default();
        let mut save = Samples::default();
        let mut load = Samples::default();
        let mut delta = Samples::default();
        let mut sizes = [0; 4];
        for _ in 0..SAMPLE_COUNT {
            let mut a = load.measure(|| Atlas::restore(village, &bytes).unwrap());
            // Restore seeds the validated hash. Exercise the plain caller too.
            let expected = a.digest().unwrap();
            let hash = full.measure(|| a.digest_uncached().unwrap());
            let (cached, stats) = repeated.measure(|| a.digest_with_stats().unwrap());
            assert_eq!(cached, hash);
            assert_eq!(cached, expected);
            assert_eq!(stats, HIT);
            assert_eq!(save.measure(|| a.save().unwrap()), bytes);
            assert_eq!(warm_save.measure(|| a.save().unwrap()), bytes);
            sizes[0] = delta.measure(|| a.region_deltas_json().unwrap()).len();
            // Compact JSON tuple ["<64 hex>",payload] adds 69 bytes.
            sizes[1] = bytes.len() - 69;
            assert!(a.step(&[]).unwrap().is_empty());
            let (after, stats) = changed.measure(|| a.digest_with_stats().unwrap());
            assert_eq!(stats, work(count, 1));
            assert_eq!(after, full_tick.measure(|| a.digest_uncached().unwrap()));
            assert_ne!(hash, after);
            sizes[2] = a.save().unwrap().len() - 69;
            let input = if count == 1 { SOUTH } else { NORTH };
            let crossings = a.step(&[input]).unwrap();
            assert_eq!(crossings.len(), 1);
            crossings[0].outcome.unwrap();
            let (arrival, stats) = crossed.measure(|| a.digest_with_stats().unwrap());
            assert_eq!(stats, work(count.max(2), 2));
            assert_ne!(after, arrival);
            assert_eq!(arrival, full_cross.measure(|| a.digest_uncached().unwrap()));
            sizes[3] = a.save().unwrap().len() - 69;
        }
        let full_us = full.report(count, "full", sizes[1]);
        let full_tick_us = full_tick.report(count, "fullTick", sizes[2]);
        let full_cross_us = full_cross.report(count, "fullCross", sizes[3]);
        let repeated_us = repeated.report(count, "repeat", sizes[1]);
        let changed_us = changed.report(count, "tick", sizes[2]);
        let crossed_us = crossed.report(count, "cross", sizes[3]);
        delta.report(count, "deltas", sizes[0]);
        save.report(count, "save", bytes.len());
        warm_save.report(count, "warmSave", bytes.len());
        load.report(count, "restore", bytes.len());
        for (op, reference, cached) in [
            ("repeat", full_us, repeated_us),
            ("tick", full_tick_us, changed_us),
            ("cross", full_cross_us, crossed_us),
        ] {
            if cached > 0.0 {
                println!(
                    "{count:2} {op} median speedup vs full recomputation {:.2}x",
                    reference / cached
                );
            }
        }
    }
}

const HIT: DigestStats = DigestStats {
    atlas_hit: true,
    reused_regions: 0,
    encoded_regions: 0,
};

fn work(total: usize, encoded: usize) -> DigestStats {
    DigestStats {
        atlas_hit: false,
        reused_regions: total - encoded,
        encoded_regions: encoded,
    }
}

fn check(a: &Atlas, expected: DigestStats) {
    let reference = a.digest_uncached().unwrap();
    let (actual, stats) = a.digest_with_stats().unwrap();
    assert_eq!(actual, reference);
    assert_eq!(stats, expected);
    assert_eq!(a.digest_with_stats().unwrap(), (reference, HIT));
}

#[test]
fn reversals_reencode_only_the_two_crossed_regions() {
    for seed in [0, 42, 9999] {
        let mut live = fixture(seed, 3);
        check(&live, work(3, 3));
        let saved = live.save().unwrap();
        let mut replay = Atlas::restore(village, &saved).unwrap();
        check(&replay, HIT);
        assert_eq!(replay.save().unwrap(), saved);
        for n in 0..120 {
            if n % 29 == 0 {
                replay.unload_dormant();
                assert_eq!(replay.dormant_loaded(), 0);
                check(&replay, HIT);
                // Force a missed whole second before waking the stored neighbour.
                for _ in 0..TICKS_PER_SECOND {
                    for a in [&mut live, &mut replay] {
                        a.step(&[]).unwrap();
                        check(a, work(3, 1));
                    }
                    assert_eq!(live.digest().unwrap(), replay.digest().unwrap());
                }
            }
            let input = if n % 2 == 0 { NORTH } else { SOUTH };
            for a in [&mut live, &mut replay] {
                let crossings = a.step(&[input]).unwrap();
                assert_eq!(crossings.len(), 1);
                crossings[0].outcome.unwrap();
                check(a, work(3, 2));
            }
            assert_eq!(live.save().unwrap(), replay.save().unwrap());
            if n % 31 == 0 {
                replay = Atlas::restore(village, &replay.save().unwrap()).unwrap();
                check(&replay, HIT);
                assert_eq!(live.save().unwrap(), replay.save().unwrap());
            }
        }
    }
}

#[test]
fn refused_return_reuses_cached_region_json() {
    let home = [0, 0];
    let east = [1, 0];
    let mut atlas = Atlas::new(42, 1, |id| {
        let mut region = village(id)?.region;
        // Leave through clear ground, then return beside the forge. Its east
        // wall is 285 mm from the landing, outside roof support (280 mm)
        // but too close for a grounded capsule (290 mm).
        region.settlement.centre = PositionMm([31_550, 0, 6_000]);
        region.settlement.buildings[1].base = PositionMm([28_315, 0, 12_000]);
        // No dry ground anywhere, so the landing is not moved to an open spot.
        region.water_mm.fill(Some(1));
        WorldBundle::new(region)
    })
    .unwrap();
    let outward = atlas.step(&[Move([STRIDE, 0, 0])]).unwrap();
    assert_eq!(outward[0].outcome, Ok(()));
    let since = atlas.tick();
    for _ in 0..80 {
        assert!(atlas.step(&[SOUTH]).unwrap().is_empty());
    }
    atlas.unload_dormant();
    assert!(atlas.region(home).is_none());
    check(&atlas, work(2, 2));

    let crossings = atlas.step(&[Move([-STRIDE, 0, 0])]).unwrap();
    assert_eq!(
        crossings,
        [Crossing {
            actor: 0,
            from: east,
            to: home,
            outcome: Err("No room to arrive there"),
        }]
    );
    assert_eq!(atlas.whereabouts(0).unwrap().0, east);
    assert_eq!(atlas.region(home).unwrap().tick(), since);
    assert_eq!(atlas.status(home), Some(RegionStatus::Dormant { since }));
    check(&atlas, work(2, 1));
    assert_eq!(atlas.digest().unwrap(), atlas.digest_uncached().unwrap());
}

#[test]
fn tick_zero_rejections_and_split_occupancy() {
    let mut a = Atlas::new(42, 2, village).unwrap();
    check(&a, work(0, 0));
    assert!(a.step(&[Move([STRIDE, 0, STRIDE])]).is_err());
    check(&a, HIT);
    for _ in 0..500 {
        let crossings = a.step(&[SOUTH, Gather]).unwrap();
        if let Some(c) = crossings.first() {
            c.outcome.unwrap();
            check(&a, work(2, 2));
            a.step(&[]).unwrap();
            check(&a, work(2, 2));
            return;
        }
        check(&a, work(1, 1));
    }
    panic!("did not cross");
}
