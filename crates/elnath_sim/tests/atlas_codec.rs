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
/// later and of the first region's own checkpoint at that tick. Resident grid
/// routes and three-slot purchases moved them, and the encoder from before
/// digests were streamed (the parent of 48a0287) gave the same values. Seeds 42
/// and 99 were recorded again when arrivals under water began to move to the
/// shore: their third crossing lands in a lake, so all but the first region's
/// checkpoint changed. Seeds 0 and 8 cross on dry ground only and keep every
/// value.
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
            39767,
            [
                "b4bece96101a97be690e345a9c1e4832ebd4632dec567493e6ab19d8d6dbbaf8",
                "fe683e214726f19ad1f0c1b3e3e1d00d1fc69da1b48513aad40e0ab035f9149d",
                "f91b440ef08832ba36c1ebde299193e378088c9a1074d6401886e029f55ffe15",
                "8158fa23f14afc9401a21fbf4d940fe19d9c940eacb65ea55ae550c203186eb7",
            ],
        ),
    );
}

#[test]
fn seed_8_keeps_its_recorded_bytes_within_bounded_work() {
    check_world(
        8,
        (
            36060,
            [
                "bf01ad600f5ee43ebcc6ec3a8710bfbfc64a7939c1aa2894a7bcec55a1fd6786",
                "1b4d723daeea726fb011143c6f402dcdbea26313325fe90a7b5aadc73ba0ebae",
                "da59bbdd829709ac6ac45e32fefa790a6316762e9c4e68381375bea16f27e353",
                "1615743baaa101b5a5d5477c8fc3a810637b2bb1232df5ad5920d71841f1595e",
            ],
        ),
    );
}

#[test]
fn seed_42_keeps_its_recorded_bytes_within_bounded_work() {
    check_world(
        42,
        (
            35860,
            [
                "fbbc79744ff0813e35f7ea8ab1dfb69863954e343eb64e86686bcdb2a820f61b",
                "13de5996e0ffff1e06b711005d868b1c502325f8483ed123a6848011b060f26f",
                "9238bf80920fae009785a8289fa86b5d5f0f60b653a582ec3a03c7a9ef68d015",
                "473a400c10e315dceb8feb403c5c96a7e4972273af10926353ae1785612bb848",
            ],
        ),
    );
}

#[test]
fn seed_99_keeps_its_recorded_bytes_within_bounded_work() {
    check_world(
        99,
        (
            23897,
            [
                "52d4e0d9425f5922bddc22f6f24403cfb051167ee46eb244f965e8d5196e5746",
                "7947b42c0231a116dde2c062ad73bd0ed3d971c15cbe94d18fad3c104995ed67",
                "ec34f3ef327f8b5327763894e6a29ca69d893d0e8e27de16717a9582a0b2a02f",
                "af31d2720e312f70474ab0ae5af91cda559f8c365357444d752c1a08b8148b4a",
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
