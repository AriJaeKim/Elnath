//! Digest and checkpoint bytes, allocations and timings on generated regions
//! with residents, stock, inventories and flooded-road turns.
#[path = "support/profile.rs"]
mod profile;

use RegionIntent::*;
use elnath_sim::*;
use elnath_worldgen::generate;
use profile::Samples;
use serde_json::value::RawValue;
use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
    collections::BTreeMap,
    sync::Mutex,
};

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

thread_local! {
    static COUNTED: Cell<Option<Allocated>> = const { Cell::new(None) };
}

/// Heap requests made by the measured thread. A reallocation counts in full.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Allocated {
    calls: usize,
    bytes: usize,
}

struct Counting;

fn count(bytes: usize) {
    COUNTED.with(|counted| {
        if let Some(Allocated { calls, bytes: sum }) = counted.get() {
            counted.set(Some(Allocated {
                calls: calls + 1,
                bytes: sum + bytes,
            }));
        }
    });
}

// SAFETY: every call is forwarded unchanged to the system allocator. The
// counter is a constant-initialized cell without a destructor, so it neither
// allocates nor becomes unavailable while a thread exits.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count(layout.size());
        unsafe { System.alloc(layout) }
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        count(layout.size());
        unsafe { System.alloc_zeroed(layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        count(new_size);
        unsafe { System.realloc(ptr, layout, new_size) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

fn allocated<T>(work: impl FnOnce() -> T) -> (T, Allocated) {
    COUNTED.set(Some(Allocated::default()));
    let result = work();
    (result, COUNTED.take().unwrap())
}

/// Hold a gathering task, and now and then buy, craft or greet when allowed.
fn busy(atlas: &Atlas, actor: usize) -> RegionIntent {
    let sim = atlas.region(atlas.whereabouts(actor).unwrap().0).unwrap();
    let allowed = |intent: &RegionIntent| atlas.check(actor, *intent).is_ok();
    let listing = sim.market().first().copied().and_then(ListingId::of);
    let buy = listing.map(|listing| Buy {
        payment: 0,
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

/// Bytes recorded from commit 3e53781, before digests were streamed: the save's
/// length, its digest, then hashes of the save, of the save one tick later and
/// of the first region's own checkpoint at that tick. The first four values of
/// seeds 42 and 99 were recorded again when arrivals under water began to move
/// to the shore: their third crossing lands in a lake. Seeds 0 and 8 cross on
/// dry ground only and keep every value.
type Pins = (usize, [&'static str; 4]);

/// Four visited regions, two of them occupied.
fn check_world(seed: u64, (len, pins): Pins) {
    let mut atlas = world(seed, 4, 20);
    let first = atlas.digest().unwrap();
    let bytes = atlas.save().unwrap();
    let mut loaded = check_restore(&bytes, &first);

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
    assert!(next.starts_with(format!("[\"{hit}\",").as_bytes()));
    atlas.step(&[]).unwrap();
    let (live, on_tick) = allocated(|| atlas.digest().unwrap());
    assert_eq!(live, atlas.digest_uncached().unwrap());

    // The only copy of a cached hash is the returned one. A tick streams, so
    // it needs the hash block and small lists, however large the world is.
    // One encoding makes a save, so its buffer grows at most once.
    let hash = live.len();
    assert_eq!(
        on_hit,
        Allocated {
            calls: 1,
            bytes: hash
        }
    );
    assert!(
        on_tick.calls <= 16 && on_tick.bytes <= 40 * 1024,
        "{on_tick:?}"
    );
    assert!(
        on_save.calls <= 16 && on_save.bytes <= 4 * len,
        "{on_save:?}"
    );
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
            38379,
            [
                "3e76bb161d0d14a520ca31a0b3d9ab7878f9cc5daa520b871d3656732cc7feb2",
                "cdb0cfaf8ac3c35fcf76164601139b89925bd50efabbba4b458385f60f568e9c",
                "c10ea358f9ee5e4dbd40d82d398e0ac65550ece9b6f87f9f451bbd86d6cecd9f",
                "5ce0ee6cf66059770c0f93b6221f0453392b29acad856bfa748dbb68fae26fd6",
            ],
        ),
    );
}

#[test]
fn seed_8_keeps_its_recorded_bytes_within_bounded_work() {
    check_world(
        8,
        (
            34822,
            [
                "218d8a641f8de6c4491cc49ec436c38b6df3e8508bfc30634e267d61a5bac20b",
                "adc522f1a18045ff279d4d8d5280802e185cfa95bc76a45b11f2ab741fa40132",
                "e4af93f2b348a0246c36af177b518073d6d5c03fb1e131502506c7e654d19d3d",
                "0e49a1d28589428f17aa417a67c0c4dbab860acbcf937f2344521b596acf4013",
            ],
        ),
    );
}

#[test]
fn seed_42_keeps_its_recorded_bytes_within_bounded_work() {
    check_world(
        42,
        (
            34988,
            [
                "8dc5d4ce78cc2467ee3b394dc3189a8a60ed1de4947ed71772aaebba3371b719",
                "18c8f521d5201cce35d6e3da0a2144611ca2bcf9718ad02e5d2aaf0ff701eb2c",
                "41c9b0c6c13500828cdef198dba7998921af8175d22a9536f14739922dd7ace6",
                "d4754a016a8f1d34df2121402c2717cacc15b1771f3f311513fe6d0551b5d69c",
            ],
        ),
    );
}

#[test]
fn seed_99_keeps_its_recorded_bytes_within_bounded_work() {
    check_world(
        99,
        (
            24178,
            [
                "c293813101581a9da1e92538716bbe339372e1e4dc5a83ec8edf2e23a02189ad",
                "0f1f93501c568604117609964c929efb675d94873200f9c8fb3885e7eaf29275",
                "322ad6a873e29d70b90b8722eb239b0af47eb6dd68e278d4535be6ee2b126577",
                "dc09b92a5c627fa6e15a8bd4cb487f9465a71356a69583d6a80e58ed760e4cf0",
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
