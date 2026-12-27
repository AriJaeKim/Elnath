//! Opt-in wall-clock profile of generation, the navigation bake and routes.
//! `zero_drift.rs` pins the output these timings are for.
use elnath_core::{RegionId, VerifiedBundle, WorldBundle};
use elnath_worldgen::{NavBake, RegionGenerator, generate, generate_reachable};
use std::{hint::black_box, time::Instant};

const SEEDS: [u64; 6] = [0, 5, 8, 42, 99, 1337];
const REPEATS: usize = 101;
/// A route takes microseconds, so one sample is the mean of this many calls.
const ROUTE_CALLS: usize = 16;

/// Milliseconds per call of each repeat, after a tenth as many warm-up calls.
fn time<T>(calls: usize, mut run: impl FnMut() -> T) -> Vec<f64> {
    let mut sample = || {
        let start = Instant::now();
        for _ in 0..calls {
            black_box(run());
        }
        start.elapsed().as_secs_f64() * 1e3 / calls as f64
    };
    for _ in 0..REPEATS / 10 {
        sample();
    }
    (0..REPEATS).map(|_| sample()).collect()
}

fn show(case: &str, seed: &str, note: &str, mut ms: Vec<f64>) {
    ms.sort_unstable_by(f64::total_cmp);
    let rank = |percent: usize| ms[(ms.len() * percent).div_ceil(100) - 1];
    println!(
        "{case:<15} {seed:>5} {:.4} {:.4} {note}",
        rank(50),
        rank(95)
    );
}

/// Flat ground with water walls on odd rows, open at alternating ends.
fn maze() -> WorldBundle {
    let mut region = generate(RegionId {
        seed: 42,
        x: 0,
        z: 0,
    })
    .unwrap()
    .region;
    region.settlement.buildings.clear();
    region.heights_mm.fill(0);
    region.water_mm.fill(None);
    let side = usize::from(region.side);
    for z in (1..side).step_by(2) {
        let gap = if z % 4 == 1 { side - 1 } else { 0 };
        for x in (0..side).filter(|&x| x != gap) {
            region.water_mm[z * side + x] = Some(1);
        }
    }
    WorldBundle::new(region).unwrap()
}

#[test]
#[ignore = "opt-in wall-clock profile, run with --release --nocapture"]
fn profile_generation_bake_and_routes() {
    println!("case             seed p50_ms p95_ms");
    const CASES: [&str; 6] = [
        "generate",
        "generate_cached",
        "bake",
        "bake_verified",
        "route_door",
        "route_longest",
    ];
    let mut pooled: [Vec<f64>; CASES.len()] = Default::default();
    for seed in SEEDS {
        let id = RegionId { seed, x: 0, z: 0 };
        let bundle = generate(id).unwrap();
        let verified = VerifiedBundle::new(bundle.clone()).unwrap();
        let nav = NavBake::bake(&bundle).unwrap();
        let report = nav.reachability_report(&bundle.region).unwrap();
        let from = report.origin;
        let steps = |to| nav.find_path(from, to).map_or(0, |path| path.len() - 1);
        let longest = (0..nav.cells.len())
            .map(|i| [i % nav.side, i / nav.side])
            .max_by_key(|&to| steps(to))
            .unwrap();
        let door = report.buildings[0].door;
        let route = |to| time(ROUTE_CALLS, || nav.find_path_mm(from, to, nav.cells.len()));
        // Every corner is a hit, which leaves the work outside hydraulic erosion.
        let cached = RegionGenerator::default();
        let runs = [
            time(1, || generate(id).unwrap()),
            time(1, || cached.generate(id).unwrap()),
            time(1, || NavBake::bake(&bundle).unwrap()),
            time(1, || NavBake::bake_verified(&verified).unwrap()),
            route(door),
            route(longest),
        ];
        let notes = [
            String::new(),
            String::new(),
            String::new(),
            String::new(),
            format!("{} steps", steps(door)),
            format!("{} steps", steps(longest)),
        ];
        for (((case, all), note), run) in CASES.iter().zip(&mut pooled).zip(notes).zip(runs) {
            all.extend(&run);
            show(case, &seed.to_string(), &note, run);
        }
    }
    for (case, all) in CASES.iter().zip(pooled) {
        show(case, "all", "", all);
    }
    let bundle = maze();
    let maze = NavBake::bake(&bundle).unwrap();
    let last = maze.side - 1;
    let route = || maze.find_path_mm([0, 0], [last, last], maze.cells.len());
    let note = format!("{} steps", route().unwrap().len() - 1);
    show("bake", "maze", "", time(1, || NavBake::bake(&bundle)));
    show("route_longest", "maze", &note, time(ROUTE_CALLS, route));
}

/// What the opt-in repair adds to `generate`, for a complete region that it
/// returns unchanged and for one that lacks ore. Alternating the two keeps host
/// noise out of the difference.
#[test]
#[ignore = "opt-in wall-clock profile, run with --release --nocapture"]
fn profile_reachable_generation() {
    println!("case             seed p50_ms p95_ms");
    for (name, seed) in [("complete", 42), ("repaired", 5625365687987180108)] {
        let id = RegionId { seed, x: 0, z: 0 };
        assert_eq!(
            generate(id).unwrap() == generate_reachable(id).unwrap(),
            name == "complete"
        );
        // Every corner is a hit after the first call.
        let cached = RegionGenerator::default();
        for (cache, runs) in [
            (
                "uncached",
                alternate(|| generate(id).unwrap(), || generate_reachable(id).unwrap()),
            ),
            (
                "cached",
                alternate(
                    || cached.generate(id).unwrap(),
                    || cached.generate_reachable(id).unwrap(),
                ),
            ),
        ] {
            for (case, run) in ["generate", "reachable"].into_iter().zip(runs) {
                show(case, name, cache, run);
            }
        }
    }
}

fn alternate<T>(mut a: impl FnMut() -> T, mut b: impl FnMut() -> T) -> [Vec<f64>; 2] {
    let ms = |run: &mut dyn FnMut() -> T| {
        let start = Instant::now();
        black_box(run());
        start.elapsed().as_secs_f64() * 1e3
    };
    let mut all: [Vec<f64>; 2] = Default::default();
    for sample in 0..REPEATS + REPEATS / 10 {
        let pair = [ms(&mut a), ms(&mut b)];
        // The first tenth only warms up.
        if sample >= REPEATS / 10 {
            for (all, one) in all.iter_mut().zip(pair) {
                all.push(one);
            }
        }
    }
    all
}
