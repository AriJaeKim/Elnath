//! Pinned digests and an opt-in profile of the 60 Hz tick, resident routing,
//! border crossings and saves. Speed work must leave every pin alone. A
//! deliberate rule change records new pins in the same commit.
//!
//! `cargo test --release -p elnath_sim --test sim_perf -- --ignored --nocapture --test-threads=1`
#[path = "support/heap.rs"]
mod heap;

use RegionIntent::*;
use elnath_sim::*;
use elnath_worldgen::{NavBake, generate};
use heap::{Allocated, allocated};
use std::{
    collections::BTreeMap,
    hint::black_box,
    time::{Duration, Instant},
};

const SECOND: u64 = TICKS_PER_SECOND as u64;
const DAY: u64 = DAY_SECONDS * SECOND;
const MONTH_DAYS: u64 = 30;
/// Prime, so digests fall on every phase of a second.
const DIGEST_TICKS: u64 = 97;
const SPREAD: u64 = 0x9E37_79B9_7F4A_7C15;
/// Residents of [`crowd`].
const CROWD: usize = 64;
const STRIDE: i16 = MM_PER_TICK as i16;
const IDLE: RegionIntent = Move([0; 3]);

/// SplitMix64 finalizer.
fn roll(seed: u64, stream: u64) -> u64 {
    let mut z = seed ^ stream.wrapping_add(1).wrapping_mul(0xD1B5_4A32_D192_ED03);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

fn home(seed: u64) -> WorldBundle {
    generate(RegionId { seed, x: 0, z: 0 }).unwrap()
}

#[test]
#[ignore = "profiles 10,000 ticks with and without recording"]
fn alternating_session_storage_allocations() {
    const FRAMES: usize = 10_000;
    let bundle = home(8);
    let mut sim = Simulation::new(&bundle, 1).unwrap();
    let mut journal = SessionJournal::new_region(&bundle, 1).unwrap();
    // Measure the same authority without recording to isolate journal storage.
    let measure = |step: &mut dyn FnMut(&[RegionIntent])| {
        let mut calls = vec![0; FRAMES];
        let start = Instant::now();
        for (tick, sample) in calls.iter_mut().enumerate() {
            let frame = [Move([if tick % 2 == 0 { 1 } else { -1 }, 0, 0])];
            *sample = allocated(|| step(&frame)).1.calls;
        }
        (calls, start.elapsed())
    };
    let (plain, sim_time) = measure(&mut |frame| sim.step(frame).unwrap());
    let (recorded, journal_time) = measure(&mut |frame| {
        journal.step(frame).unwrap();
    });
    let storage = recorded.iter().sum::<usize>() - plain.iter().sum::<usize>();
    println!(
        "{FRAMES} frames: storage={storage}, simulation={sim_time:?}, journal={journal_time:?}"
    );
    // The former layout allocated at least once per changed nonempty frame.
    assert!(storage <= FRAMES / 20, "{storage} storage allocations");
    // Both vectors grew past 8,192 slots. Every remaining append must be free.
    assert_eq!(&recorded[8193..], &plain[8193..]);
    assert_eq!(
        journal.region([0, 0]).unwrap().digest().unwrap(),
        sim.digest().unwrap()
    );
}

/// The home region of seed 42 with its lots replaced by a dense grid of small
/// workshops, so that every trade has many members and streets are narrow.
fn crowd() -> WorldBundle {
    let mut region = home(42).region;
    let id = region.id;
    let template = region.settlement.buildings[0].clone();
    region.water_mm.fill(None);
    region.heights_mm.fill(8_000);
    region.scatter.clear();
    region.settlement.plaza = None;
    region.settlement.roads.clear();
    region.settlement.centre = PositionMm([64_000, 8_000, 40_000]);
    region.settlement.buildings = (0..CROWD)
        .map(|i| {
            let lot = LotId {
                region: id,
                slot: i as u8,
            };
            let mut building = template.clone();
            building.id = lot;
            building.kind = [BuildingKind::Cottage, BuildingKind::Forge][i % 2];
            building.size_mm = [4_000, 3_000, 4_000];
            building.base = PositionMm([
                22_000 + (i % 8) as i32 * 12_000,
                8_000,
                50_000 + (i / 8) as i32 * 9_000,
            ]);
            building.layers.clear();
            let resident = &mut building.resident;
            (resident.home, resident.workplace) = (lot, lot);
            resident.name = format!("Resident {i}");
            resident.npc.id = NpcId::Resident(lot);
            resident.npc.memories = vec![Memory::Settled(lot)];
            resident.npc.personality = [
                Personality::Patient,
                Personality::Sociable,
                Personality::Curious,
                Personality::Cautious,
            ][i % 4];
            resident.npc.background = [
                Background::HillFarmer,
                Background::RiverPotter,
                Background::TravellingSmith,
            ][i % 3];
            building
        })
        .collect();
    WorldBundle::new(region).unwrap()
}

/// A wanderer who keeps a heading for a while, so it slides along walls,
/// climbs, gathers, dodges and talks. Only allowed intents are sent.
fn wander(sim: &Simulation, actor: usize) -> RegionIntent {
    let tick = sim.tick();
    let leg = roll(sim.tick() / 90, actor as u64);
    let diagonal = STRIDE * 7 / 10;
    let [dx, dz] = [
        [STRIDE, 0],
        [diagonal, diagonal],
        [0, STRIDE],
        [-diagonal, diagonal],
        [-STRIDE, 0],
        [-diagonal, -diagonal],
        [0, -STRIDE],
        [diagonal, -diagonal],
    ][(leg % 8) as usize];
    let greeting = sim
        .residents()
        .iter()
        .map(|r| Greet(r.profile.npc.id))
        .filter(|_| tick.is_multiple_of(SECOND));
    let gather = (leg >> 8).is_multiple_of(4).then_some(Gather);
    greeting
        .chain(gather)
        .chain([Move([dx, 0, dz])])
        .find(|&intent| sim.check(actor, intent).is_ok())
        .unwrap_or(IDLE)
}

/// Runs two wanderers among the residents and hashes the regular digests.
/// Every tenth one also restores, and the restored copy carries on.
fn chain(bundle: &WorldBundle, ticks: u64) -> String {
    let mut sim = Simulation::new(bundle, 2).unwrap();
    let mut seen = Vec::new();
    while sim.tick() < ticks {
        let inputs = [0, 1].map(|actor| wander(&sim, actor));
        sim.step(&inputs).unwrap();
        if sim.tick().is_multiple_of(DIGEST_TICKS) {
            seen.push(sim.digest().unwrap());
            if seen.len().is_multiple_of(10) {
                sim = Simulation::restore(bundle, &sim.save().unwrap()).unwrap();
            }
        }
    }
    seen.push(sim.digest().unwrap());
    digest(&seen).unwrap()
}

/// Compares every value before failing, so one run records all of them.
fn check_pins(found: &[(String, String)], pins: &[(&str, &str)]) {
    let found: Vec<_> = found.iter().map(|(k, v)| (&**k, &**v)).collect();
    assert_eq!(found, pins, "{found:#?}");
}

/// Seeds whose residents step off a ledge moved when coyote ticks joined the body.
const SHORT_PINS: [(&str, &str); 6] = [
    (
        "0",
        "0197cd3be85248b0fa28a0ea3756c78fdfee9c7880d0322b1d8c8115353a11dc",
    ),
    (
        "8",
        "8f292632dc098cb779ebf563948243b0cc2a7cb6eab455e687ac4250ed20beb7",
    ),
    (
        "42",
        "b80e1008f0c1255dd45dc05732b581558e2114ffc07e9e7511b9b26da7c7d6cc",
    ),
    (
        "99",
        "f38ab3128acf8e99b25430eb94b900e1e009844291994bece1944e537d4398ee",
    ),
    (
        "1337",
        "438e4e9afcf25bf64fb14fa72e31f484102c3ac642e3cbd85ac0b40899cbd07b",
    ),
    (
        "crowd",
        "5226949a4099767fed806023bb38eed87b9294d6efb77b257bbb0c0f3440e919",
    ),
];
const DAY_PINS: [(&str, &str); 6] = [
    (
        "0",
        "10c5172d68de3987dd2c9bd75d6a74bd08973a50d35b74c13fa0305ea09b021f",
    ),
    (
        "8",
        "7de8da257a91a43feb2984ef9cfba4e297c3bc4bbc0b121f2a07953fdf13e2ab",
    ),
    (
        "42",
        "1bfdb92119af9ff818973ce0c46c45c9d013c84ca598793ef1ab4a1bcd114f57",
    ),
    (
        "99",
        "c34a6b7351d7dbe9273bf689f3fff08adf6dcd831eeadca63f40206f89de253a",
    ),
    (
        "1337",
        "0ea3e489e352f7ee9665365e94af8f473d41740f635901d1ca2233fe3a4657ef",
    ),
    (
        "crowd",
        "eaf937e18b9fd5b2d390a82923e998845521f703e3289bda9d88186cae6a4150",
    ),
];
const SWEEP_PIN: &str = "4298cf038d740027ed558b4061799ddb886924ff07ddae50c108372557d97e8a";
const MONTH_PINS: [(&str, &str); 2] = [
    (
        "8",
        "f81c68b452ab73126e41bb5a0e801b4147f097517160e08112c4fd51a4c85b54",
    ),
    (
        "crowd",
        "272fb3847629403a6e83c1a628debda9e80dd10fea2da2ba7daccf19dffdc801",
    ),
];
const ATLAS_PIN: &str = "044ba388102343bb0f937bbcde20844bb7c9d33712c851c5a802791b9302fb38";

fn fixtures() -> Vec<(String, WorldBundle)> {
    let seeds = [0, 8, 42, 99, 1337].map(|seed| (seed.to_string(), home(seed)));
    seeds
        .into_iter()
        .chain([("crowd".into(), crowd())])
        .collect()
}

fn chains(ticks: u64) -> Vec<(String, String)> {
    let run = |(name, bundle)| (name, chain(&bundle, ticks));
    fixtures().into_iter().map(run).collect()
}

#[test]
fn half_a_minute_keeps_its_digests() {
    check_pins(&chains(30 * SECOND), &SHORT_PINS);
}

#[test]
#[ignore = "a simulated day on six regions; use --release"]
fn a_day_keeps_its_digests() {
    check_pins(&chains(DAY), &DAY_PINS);
}

#[test]
#[ignore = "two simulated days on each of 64 seeds; use --release"]
fn sixty_four_seeds_keep_their_digests_for_two_days() {
    let edges = [0, 1, 7, 8, 42, 99, u32::MAX as u64, u64::MAX - 1, u64::MAX];
    let spread = (1..).map(|i: u64| i.wrapping_mul(SPREAD));
    let run = |seed| (seed, chain(&home(seed), 2 * DAY));
    let found: Vec<_> = edges.into_iter().chain(spread).take(64).map(run).collect();
    assert_eq!(digest(&found).unwrap(), SWEEP_PIN, "{found:#?}");
}

/// Wall time and heap requests of repeated calls.
#[derive(Default)]
struct Meter {
    times: Vec<Duration>,
    heap: Allocated,
}

impl Meter {
    fn measure<T>(&mut self, work: impl FnOnce() -> T) -> T {
        let start = Instant::now();
        let (result, used) = allocated(|| black_box(work()));
        self.times.push(start.elapsed());
        self.heap.calls += used.calls;
        self.heap.bytes += used.bytes;
        result
    }

    /// Nearest-rank percentiles in microseconds.
    fn report(&mut self, name: &str) {
        let calls = self.times.len();
        if calls == 0 {
            return;
        }
        self.times.sort_unstable();
        let us = |pct: usize| self.times[(pct * calls).div_ceil(100) - 1].as_secs_f64() * 1e6;
        let total = self.times.iter().sum::<Duration>().as_secs_f64() * 1e3;
        println!(
            "{name:22} x{calls:7} total {total:9.1} ms, p50 {:9.2} p95 {:9.2} us, \
             heap {:9} requests ({:.3} each) {:11} B",
            us(50),
            us(95),
            self.heap.calls,
            self.heap.calls as f64 / calls as f64,
            self.heap.bytes
        );
    }
}

/// Residents alone for `days`. Every 60th tick, when they decide, is also
/// reported apart from the rest.
fn profile_days(name: &str, bundle: &WorldBundle, days: u64) -> String {
    let mut sim = Simulation::new(bundle, 1).unwrap();
    let (mut walking, mut deciding) = (Meter::default(), Meter::default());
    let start = Instant::now();
    for tick in 1..=days * DAY {
        let decides = tick.is_multiple_of(SECOND);
        let meter = if decides { &mut deciding } else { &mut walking };
        meter.measure(|| sim.step(&[]).unwrap());
    }
    let wall = start.elapsed().as_secs_f64() * 1e3;
    let residents = sim.residents().len();
    println!("{name}: {residents} residents, {days} days, wall {wall:.1} ms");
    let heap = Allocated {
        calls: walking.heap.calls + deciding.heap.calls,
        bytes: walking.heap.bytes + deciding.heap.bytes,
    };
    deciding.report("  deciding ticks");
    walking.report("  other ticks");
    walking.times.append(&mut deciding.times);
    walking.heap = heap;
    walking.report("  all ticks");
    sim.digest().unwrap()
}

#[test]
#[ignore = "opt-in wall-clock profile, use --release --nocapture"]
fn profile_resident_day() {
    for (name, bundle) in fixtures() {
        profile_days(&name, &bundle, 1);
    }
}

#[test]
#[ignore = "opt-in wall-clock profile, use --release --nocapture"]
fn profile_resident_month() {
    let run = |(name, bundle): (&str, WorldBundle)| {
        let hash = profile_days(name, &bundle, MONTH_DAYS);
        (name.to_string(), hash)
    };
    let found = [("8", home(8)), ("crowd", crowd())].map(run);
    check_pins(&found, &MONTH_PINS);
}

/// Routes the baked grid answers over a day: once a second, from where each
/// resident stands to the plaza and to the next resident's lot.
#[test]
#[ignore = "opt-in wall-clock profile, use --release --nocapture"]
fn profile_day_of_routes() {
    for (name, bundle) in fixtures() {
        let nav = NavBake::bake(&bundle).unwrap();
        let settlement = &bundle.region.settlement;
        let spacing = bundle.region.spacing_mm as i32;
        let cell = |PositionMm([x, _, z]): PositionMm| {
            [x, z].map(|mm| ((mm + spacing / 2) / spacing) as usize)
        };
        let mut sim = Simulation::new(&bundle, 0).unwrap();
        let mut meter = Meter::default();
        let mut found = 0;
        for tick in 1..=DAY {
            sim.step(&[]).unwrap();
            if !tick.is_multiple_of(SECOND) {
                continue;
            }
            for (slot, resident) in sim.residents().iter().enumerate() {
                let next = &settlement.buildings[(slot + 1) % settlement.buildings.len()];
                let from = cell(resident.position());
                for to in [settlement.centre, next.base].map(cell) {
                    let path = meter.measure(|| nav.find_path_mm(from, to, 1_024));
                    found += u64::from(path.is_some());
                }
            }
        }
        println!("{name}: {found} routes found");
        meter.report("  route queries");
    }
}

/// Region `[0, 0]` is the crowd. Every other one is the same ground, empty.
fn frontier(crowd: &WorldBundle) -> impl Fn(RegionId) -> Result<WorldBundle, String> + use<> {
    let empty = {
        let mut region = crowd.region.clone();
        region.settlement.buildings.clear();
        region
    };
    let cache: BTreeMap<_, _> = [-1, 1]
        .map(|x| {
            let mut region = empty.clone();
            region.id.x = x;
            (x, WorldBundle::new(region).unwrap())
        })
        .into_iter()
        .chain([(0, crowd.clone())])
        .collect();
    move |id| {
        let known = cache.get(&id.x).filter(|_| id.z == 0);
        known.cloned().ok_or("off the map".into())
    }
}

/// Two actors leave the crowd by its eastern border and return a day later,
/// so the crowd falls dormant and catches up. Restores include terrain, since
/// an occupied region is rebuilt at once.
#[test]
#[ignore = "opt-in wall-clock profile, use --release --nocapture"]
fn profile_atlas_crossings_and_saves() {
    const TRIPS: usize = 16;
    const ROUNDS: usize = 20;
    let bundle = crowd();
    let mut atlas = Atlas::new(42, 2, frontier(&bundle)).unwrap();
    let [mut tick, mut leave, mut wake] = [(); 3].map(|()| Meter::default());
    let [mut hash, mut save, mut restore] = [(); 3].map(|()| Meter::default());
    let mut seen = Vec::new();
    for trip in 0..TRIPS {
        let out = trip % 2 == 0;
        let heading = Move([if out { STRIDE } else { -STRIDE }, 0, 0]);
        let mut crossed = 0;
        while crossed < 2 {
            let start = Instant::now();
            let (crossings, used) = allocated(|| atlas.step(&[heading; 2]).unwrap());
            let took = start.elapsed();
            let meter = match (crossings.is_empty(), out) {
                (true, _) => &mut tick,
                (false, true) => &mut leave,
                (false, false) => &mut wake,
            };
            meter.times.push(took);
            meter.heap.calls += used.calls;
            meter.heap.bytes += used.bytes;
            for crossing in crossings {
                crossing.outcome.unwrap();
                crossed += 1;
            }
        }
        if out {
            // A day passes outside before the way back.
            for _ in 0..DAY {
                atlas.step(&[]).unwrap();
            }
        }
        for _ in 0..ROUNDS {
            tick.measure(|| atlas.step(&[]).unwrap());
            seen.push(hash.measure(|| atlas.digest().unwrap()));
            atlas.step(&[]).unwrap();
            let bytes = save.measure(|| atlas.save().unwrap());
            let source = frontier(&bundle);
            atlas = restore.measure(|| Atlas::restore(source, &bytes).unwrap());
        }
    }
    for (name, meter) in [
        ("tick", &mut tick),
        ("leave", &mut leave),
        ("return after a day", &mut wake),
        ("digest", &mut hash),
        ("save", &mut save),
        ("restore", &mut restore),
    ] {
        meter.report(name);
    }
    assert_eq!(digest(&seen).unwrap(), ATLAS_PIN);
}

/// Two actors walk among 64 residents who have a day of history. The full
/// digest encodes the same occupied region without the cache.
#[test]
#[ignore = "opt-in wall-clock profile, use --release --nocapture"]
fn profile_occupied_digest() {
    const TICKS: u64 = 40 * SECOND;
    let mut atlas = Atlas::new(42, 2, frontier(&crowd())).unwrap();
    for _ in 0..DAY {
        atlas.step(&[]).unwrap();
    }
    let [mut step, mut second, mut cached, mut full] = [(); 4].map(|()| Meter::default());
    for _ in 0..TICKS {
        let sim = atlas.region([0; 2]).unwrap();
        let inputs = [wander(sim, 0), wander(sim, 1)];
        step.measure(|| atlas.step(&inputs).unwrap());
        // Residents decide on these ticks, so every routine is encoded again.
        let deciding = atlas.tick().is_multiple_of(SECOND);
        let meter = if deciding { &mut second } else { &mut cached };
        let found = meter.measure(|| atlas.digest().unwrap());
        assert_eq!(found, full.measure(|| atlas.digest_uncached().unwrap()));
    }
    step.report("step");
    cached.report("digest");
    second.report("digest, deciding tick");
    full.report("full digest");
    println!("{} save bytes", atlas.save().unwrap().len());
}
