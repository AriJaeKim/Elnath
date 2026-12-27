//! Digest and checkpoint bytes, allocations and timings on generated regions
//! with residents, stock, inventories and flooded-road turns.
#[path = "support/heap.rs"]
mod heap;
#[path = "support/profile.rs"]
mod profile;

use RegionIntent::*;
use elnath_sim::*;
use elnath_worldgen::generate;
use heap::{Allocated, allocated};
use profile::Samples;
use serde_json::value::RawValue;
use std::{collections::BTreeMap, sync::Mutex};

const SECOND: u64 = TICKS_PER_SECOND as u64;
const STRIDE: i16 = MM_PER_TICK as i16;
const HOME: RegionCoord = [0, 0];
/// One walks east from region to region. The other stays home, so the first
/// region keeps gathering residents' history while the rest fall dormant.
const TRAVELLER: usize = 0;
const KEEPER: usize = 1;
const ROAD_TURNS: u64 = 32;
const SOCIAL_PERIOD_TICKS: u64 = 10 * SECOND;
const WALK_LIMIT_TICKS: u64 = 120 * SECOND;
const STUCK_TICKS: u32 = 20;
const DETOUR_TICKS: u32 = 90;

/// Hold a gathering task, and now and then buy, craft or greet when allowed.
fn busy(atlas: &Atlas, actor: usize) -> RegionIntent {
    let sim = atlas.region(atlas.whereabouts(actor).unwrap().0).unwrap();
    let allowed = |intent: &RegionIntent| atlas.check(actor, *intent).is_ok();
    let listing = sim.market().first().copied().and_then(ListingId::of);
    let buy = listing.map(|listing| Buy {
        payment: [0, 1, 2],
        listing,
    });
    if atlas.tick().is_multiple_of(SOCIAL_PERIOD_TICKS)
        && let Some(intent) = buy
            .into_iter()
            .chain(ItemKind::RECIPES.map(Craft))
            .chain(sim.residents().iter().map(|r| Greet(r.profile.npc.id)))
            .find(allowed)
    {
        return intent;
    }
    [Gather, Move([0; 3])].into_iter().find(allowed).unwrap()
}

fn dwell(atlas: &mut Atlas, seconds: u64) {
    for _ in 0..seconds * SECOND {
        let inputs = [TRAVELLER, KEEPER].map(|actor| busy(atlas, actor));
        assert!(atlas.step(&inputs).unwrap().is_empty());
    }
}

/// Walk the traveller over the eastern border, stepping aside around buildings.
fn walk_east(atlas: &mut Atlas) {
    let (mut stuck, mut detour, mut side) = (0, 0, STRIDE);
    for _ in 0..WALK_LIMIT_TICKS {
        let before = atlas.world_position(TRAVELLER).unwrap();
        let delta = if detour > 0 {
            detour -= 1;
            [0, 0, side]
        } else {
            [STRIDE, 0, 0]
        };
        let keeper = busy(atlas, KEEPER);
        if let Some(crossing) = atlas.step(&[Move(delta), keeper]).unwrap().pop() {
            assert_eq!((crossing.actor, crossing.outcome), (TRAVELLER, Ok(())));
            return;
        }
        let after = atlas.world_position(TRAVELLER).unwrap();
        stuck = if after[0] == before[0] && detour == 0 {
            stuck + 1
        } else {
            0
        };
        if stuck == STUCK_TICKS {
            (stuck, detour, side) = (0, DETOUR_TICKS, -side);
        }
    }
    panic!("no border reached from {:?}", atlas.whereabouts(TRAVELLER));
}

/// Generate each region once, so that restore timings exclude terrain.
fn remembered(id: RegionId) -> Result<WorldBundle, &'static str> {
    static BUNDLES: Mutex<BTreeMap<(u64, RegionCoord), WorldBundle>> = Mutex::new(BTreeMap::new());
    let key = (id.seed, [id.x, id.z]);
    if let Some(bundle) = BUNDLES.lock().unwrap().get(&key) {
        return Ok(bundle.clone());
    }
    let bundle = generate(id).map_err(|_| "no terrain")?;
    BUNDLES.lock().unwrap().insert(key, bundle.clone());
    Ok(bundle)
}

/// `count` visited regions with `seconds` of life in each one.
fn world(seed: u64, count: usize, seconds: u64) -> Atlas {
    let mut atlas = Atlas::new(seed, 2, remembered).unwrap();
    for id in 0..ROAD_TURNS {
        // Later turns are refused, and refusals are durable too.
        let action = Intent::Join;
        atlas.step(&[Expedition { id, action }; 2]).unwrap();
    }
    dwell(&mut atlas, seconds);
    for _ in 1..count {
        walk_east(&mut atlas);
        dwell(&mut atlas, seconds);
    }
    assert_eq!(atlas.visited().count(), count);
    let home = atlas.region(HOME).unwrap();
    assert!(!home.inventory(KEEPER).unwrap().items().is_empty());
    assert!(
        home.residents()
            .iter()
            .any(|r| !r.routine.episodes.is_empty())
    );
    atlas
}

fn restore(bytes: &[u8]) -> Atlas {
    Atlas::restore(remembered, bytes).unwrap()
}

/// The save's length, its digest, then hashes of the save, of the save one tick
/// later and of the first region's own checkpoint at that tick. Practice without
/// supplies and stall turns moved them last. Encoding the whole save first and
/// hashing it in one go, as before digests were streamed, gave the same values.
/// Seeds 42 and 99 also depend on arrivals under water moving to the shore: their
/// third crossing lands in a lake. Seeds 0 and 8 cross on dry ground only.
type Pins = (usize, [&'static str; 4]);

/// Four visited regions, two of them occupied.
fn check_world(seed: u64, (len, pins): Pins) {
    let mut atlas = world(seed, 4, 20);
    let first = atlas.digest().unwrap();
    let bytes = atlas.save().unwrap();
    let mut loaded = check_restore(&bytes, &first);
    let (deltas, on_deltas) = allocated(|| atlas.region_deltas_json().unwrap());
    // Restore re-encodes every typed RegionDelta for the canonical hash.
    assert_eq!(deltas, loaded.region_deltas_json().unwrap());
    assert_eq!(first, atlas.digest_uncached().unwrap());

    atlas.step(&[]).unwrap();
    loaded.step(&[]).unwrap();
    // A save without a digest first, as the solo journal makes it.
    let (next, on_save) = allocated(|| atlas.save().unwrap());
    let home = atlas.region(HOME).unwrap().save().unwrap();
    let hashes = [&bytes, &next, &home].map(|bytes| digest(bytes).unwrap());
    let [save, next_save, checkpoint] = &hashes;
    assert_eq!(
        (bytes.len(), [&*first, save, next_save, checkpoint]),
        (len, pins)
    );

    let uncached = atlas.digest_uncached().unwrap();
    let (hit, on_hit) = allocated(|| atlas.digest().unwrap());
    assert_eq!(hit, uncached);
    // The restore already encoded the dormant regions to check the hash. That
    // JSON is reused, but must not outlive the state it describes.
    let (woken, stats) = loaded.digest_with_stats().unwrap();
    assert_eq!(woken, uncached);
    assert_eq!((stats.encoded_regions, stats.reused_regions), (2, 2));
    assert_eq!(next, loaded.save().unwrap());
    let next_deltas = atlas.region_deltas_json().unwrap();
    assert_eq!(next_deltas, loaded.region_deltas_json().unwrap());
    assert!(next.starts_with(format!("[\"{hit}\",").as_bytes()));
    atlas.step(&[]).unwrap();
    let (live, on_tick) = allocated(|| atlas.digest().unwrap());
    assert_eq!(live, atlas.digest_uncached().unwrap());
    println!("seed={seed} save={on_save:?} tick={on_tick:?} hit={on_hit:?} deltas={on_deltas:?}");

    // The only copy of a cached hash is the returned one. A tick streams, so
    // it needs the hash block and small lists, however large the world is.
    // With two occupied regions, staging residents took 8–10 requests for a
    // save and 13–15 for a digest miss. A save now needs only the region and
    // actor lists, the output buffer and the hash. No per-region scratch.
    let hash = live.len();
    assert_eq!(
        on_hit,
        Allocated {
            calls: 1,
            bytes: hash
        }
    );
    assert!(
        on_tick.calls <= 9 && on_tick.bytes <= 40 * 1024,
        "{on_tick:?}"
    );
    assert!(
        on_save.calls <= 4 && on_save.bytes <= 4 * len,
        "{on_save:?}"
    );
    assert!(on_deltas.calls <= 10, "{on_deltas:?}");
}

fn check_restore(bytes: &[u8], hash: &str) -> Atlas {
    let loaded = restore(bytes);
    let (live, stats) = loaded.digest_with_stats().unwrap();
    assert_eq!((live.as_str(), stats.atlas_hit), (hash, true));
    assert_eq!(loaded.digest_uncached().unwrap(), hash);
    assert_eq!(loaded.save().unwrap(), bytes);

    // Whitespace may differ, but the content is still hashed canonically.
    let spaced = String::from_utf8(bytes.to_vec()).unwrap();
    let spaced = spaced.replace("\"tick\":", "\"tick\": ");
    assert!(spaced.len() > bytes.len());
    assert_eq!(restore(spaced.as_bytes()).save().unwrap(), bytes);
    // A hash over the input text cannot vouch for a noncanonical encoding.
    let payload = spaced[hash.len() + 4..].strip_suffix(']').unwrap();
    let forged = digest(&RawValue::from_string(payload.into()).unwrap()).unwrap();
    let forged = format!("[\"{forged}\",{payload}]");
    assert_eq!(
        Atlas::restore(remembered, forged.as_bytes()).err(),
        Some("Atlas digest mismatch")
    );
    loaded
}

#[test]
fn seed_0_keeps_its_recorded_bytes_within_bounded_work() {
    check_world(
        0,
        (
            40128,
            [
                "0147cf74a710eee35c92c1c77e3fca70f74e74994014374bdc63657725665a30",
                "423f614b7d5a332c550d8b3758fa645b4dfd2cabb60b644fd05ddb82ca35457c",
                "fde71cb382862b150acce8fe81ac38075b7de916f727bd4033563cb1d2b53e75",
                "beb443c1ea00b7894d4066c7787a64cc94b40da8ab6c914a5ce18107f6360b5f",
            ],
        ),
    );
}

#[test]
fn seed_8_keeps_its_recorded_bytes_within_bounded_work() {
    check_world(
        8,
        (
            34819,
            [
                "a46e73fbbc6ae503491615795582fb930a3b9ae68af1445b3b204f848b18f4bd",
                "59aba85ca5ed6cf7aa7af8b09b80f498e3c690d51a5fe1dce81595470c02d532",
                "720c4ee8c595f2470bb679632a2ca167472fbbde00cfca0196c36ed386035919",
                "79b63345199a96cbaa20f4439e373a7448cbb01ec386cc11c509cf614826a36c",
            ],
        ),
    );
}

#[test]
fn seed_42_keeps_its_recorded_bytes_within_bounded_work() {
    check_world(
        42,
        (
            35340,
            [
                "d989655f0361c3583bfe4e81774de9a0c2c76977bce5cca1251da284bcd7c2aa",
                "1e8f41fbe85a702b96edcc8bfc6491abbb27504df351f1a9272bde79fbcc228f",
                "048acdaa8d99b86ee4501dca9d09f88a4d4ab964a74bdedd16227ef373e6aee8",
                "08b321387c45de57b24897f6e08696935340ef0864d35c93be050441769916fd",
            ],
        ),
    );
}

#[test]
fn seed_99_keeps_its_recorded_bytes_within_bounded_work() {
    check_world(
        99,
        (
            23610,
            [
                "0d935917de77359e3b897cbe7446745e1b60c4280cdb07e7b3d5a71581b63be5",
                "43c240d94eac00e8c18b9e3081d372eac119925c4da856223f667ccb0273421c",
                "76df26e0f87c3c9b199dfeec2f54d9875279d4e7d07191882dc49a97facfe199",
                "fb84756bda6769d2d5b9e8ee274d9acb2f689142cc4641853f4383daa7d430d8",
            ],
        ),
    );
}

#[test]
#[ignore = "opt-in wall-clock profile of 1, 4 and 16 generated regions, use --release"]
fn profile_generated_atlas() {
    const SAMPLES: usize = 200;
    println!("regions operation bytes p50_us p95_us max_us");
    for count in [1, 4, 16] {
        let fixture = world(8, count, 60);
        let bytes = fixture.save().unwrap();
        let stock: usize = (fixture.visited())
            .filter_map(|at| Some(fixture.region(at)?.market().len()))
            .sum();
        let packs = [TRAVELLER, KEEPER].map(|actor| {
            let sim = fixture.region(fixture.whereabouts(actor).unwrap().0);
            sim.unwrap().inventory(actor).unwrap().items().len()
        });
        println!("{count} regions, {stock} pieces in loaded stalls, {packs:?} items carried");

        let mut timed: [(&str, Samples); 9] = [
            "uncached", "hit", "tick", "region", "warmSave", "tickSave", "restore", "load+gen",
            "wakeTick",
        ]
        .map(|name| (name, Samples::default()));
        let [
            uncached,
            hit,
            tick,
            region,
            warm_save,
            tick_save,
            codec,
            generated,
            wake,
        ] = &mut timed;
        let mut atlas = restore(&bytes);
        for _ in 0..SAMPLES {
            atlas.step(&[]).unwrap();
            let live = tick.1.measure(|| atlas.digest().unwrap());
            assert_eq!(
                live,
                uncached.1.measure(|| atlas.digest_uncached().unwrap())
            );
            assert_eq!(live, hit.1.measure(|| atlas.digest().unwrap()));
            let saved = warm_save.1.measure(|| atlas.save().unwrap());
            let home = atlas.region(HOME).unwrap();
            region.1.measure(|| home.digest().unwrap());
            // A solo journal checkpoints without asking for a digest first.
            atlas.step(&[]).unwrap();
            tick_save.1.measure(|| atlas.save().unwrap());
            let mut loaded = codec.1.measure(|| restore(&saved));
            loaded.step(&[]).unwrap();
            wake.1.measure(|| loaded.digest().unwrap());
            generated
                .1
                .measure(|| Atlas::restore(generate, &saved).unwrap());
        }
        for (name, samples) in &mut timed {
            samples.report(count, name, bytes.len());
        }

        atlas.step(&[]).unwrap();
        let (_, on_tick) = allocated(|| atlas.digest().unwrap());
        let (saved, on_save) = allocated(|| atlas.save().unwrap());
        atlas.step(&[]).unwrap();
        let (_, on_tick_save) = allocated(|| atlas.save().unwrap());
        let (_, on_restore) = allocated(|| restore(&saved));
        for (name, work) in [
            ("tick", on_tick),
            ("warmSave", on_save),
            ("tickSave", on_tick_save),
            ("restore", on_restore),
        ] {
            println!(
                "{count:2} {name:8} {} heap requests, {} B",
                work.calls, work.bytes
            );
        }
    }
}
