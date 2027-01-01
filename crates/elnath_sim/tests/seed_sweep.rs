//! World generation, spawn and navigation across 64 seeds and their neighbours.
//! Home regions also run a short simulation and check its checkpoint.
use elnath_sim::*;
use elnath_worldgen::{NavBake, NavCell, RegionGenerator, generate, seam};
use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    sync::atomic::{AtomicUsize, Ordering},
    thread,
    time::Instant,
};

/// Zero, small seeds, fixtures used by other tests and the ends of both the
/// 32-bit halves that seed the noise and the full range.
const EDGE_SEEDS: [u64; 9] = [0, 1, 7, 8, 42, 99, u32::MAX as u64, u64::MAX - 1, u64::MAX];
const SWEEP: usize = 64;
/// Multiples of 2^64 over the golden ratio spread evenly over the whole range.
const SPREAD: u64 = 0x9E37_79B9_7F4A_7C15;
/// Two seeds of the spread whose home region is a lake with no settlement.
const FLOODED: [u64; 2] = [SPREAD.wrapping_mul(7), SPREAD.wrapping_mul(23)];

const SECOND: u64 = TICKS_PER_SECOND as u64;
/// Ticks to run and between checkpoints. The boundary seeds pass a whole second,
/// when residents decide again.
const EDGE_RUN: [u64; 2] = [SECOND + 5, 45];
const SPREAD_RUN: [u64; 2] = [20, 15];
const SOAK_TICKS: u64 = 2 * DAY_SECONDS * SECOND;
const SOAK_CHECKPOINT: u64 = 20 * SECOND + 7;

/// The generator's height range and water surface.
const MAX_HEIGHT_MM: i32 = 20_000;
const WATER_MM: i32 = 7_000;
/// Two samples 2 m apart never differ by more. A NaN height becomes 0 mm, so
/// it would stand out as a pit.
const MAX_STEP_MM: u32 = 3_000;
/// A capsule touches a wall with its centre 310 mm away. Contact may sink 20 mm.
const WALL_CONTACT_MM: i32 = 290;
/// Capsule centres stay at least its radius inside the region walls.
const EDGE_MM: i32 = 300;

fn seeds() -> Vec<u64> {
    let spread = (1..).map(|i: u64| i.wrapping_mul(SPREAD));
    let seeds: Vec<_> = EDGE_SEEDS.into_iter().chain(spread).take(SWEEP).collect();
    let mut distinct = seeds.clone();
    distinct.sort_unstable();
    distinct.dedup();
    assert_eq!(distinct.len(), SWEEP);
    assert!(FLOODED.iter().all(|seed| seeds.contains(seed)));
    seeds
}

/// Keep checking after a failure, including the other regions of that seed.
fn sweep(seeds: &[u64], radius: i32, check: impl Fn(RegionId) + Sync) -> usize {
    let start = Instant::now();
    let mut regions = Vec::new();
    for &seed in seeds {
        for x in -radius..=radius {
            for z in -radius..=radius {
                regions.push(RegionId { seed, x, z });
            }
        }
    }
    let next = AtomicUsize::new(0);
    let worker = || {
        let mut failed = Vec::new();
        while let Some(&id) = regions.get(next.fetch_add(1, Ordering::Relaxed)) {
            if let Err(error) = catch_unwind(AssertUnwindSafe(|| check(id))) {
                let reason = error
                    .downcast_ref::<String>()
                    .map(String::as_str)
                    .or_else(|| error.downcast_ref::<&str>().copied())
                    .unwrap_or("non-string panic");
                failed.push((id, reason.to_owned()));
            }
        }
        failed
    };
    let workers = thread::available_parallelism().map_or(1, |n| n.get().min(8));
    let mut failed: Vec<_> = thread::scope(|scope| {
        let running: Vec<_> = (0..workers).map(|_| scope.spawn(worker)).collect();
        let done = running.into_iter().map(|handle| handle.join().unwrap());
        done.flatten().collect()
    });
    eprintln!(
        "{} regions: {} passed, {} counterexamples in {:.3?}",
        regions.len(),
        regions.len() - failed.len(),
        failed.len(),
        start.elapsed()
    );
    failed.sort_unstable();
    for (RegionId { seed, x, z }, reason) in &failed {
        eprintln!("({seed}, {x}, {z}): {reason}");
    }
    assert!(failed.is_empty(), "{} region(s) failed", failed.len());
    regions.len()
}

/// Row-major index of the height sample nearest to `at`.
fn sample(region: &Region, PositionMm([x, _, z]): PositionMm) -> usize {
    let spacing = region.spacing_mm as i32;
    let [x, z] = [x, z].map(|mm| ((mm + spacing / 2) / spacing) as usize);
    z * usize::from(region.side) + x
}

fn check_terrain(region: &Region) {
    let seed = region.id.seed;
    let side = usize::from(region.side);
    assert_eq!((side, region.spacing_mm), (65, 2_000), "seed {seed}");
    let heights = &region.heights_mm;
    for (i, &height) in heights.iter().enumerate() {
        assert!(
            (0..=MAX_HEIGHT_MM).contains(&height),
            "seed {seed}: {height}"
        );
        let water = (height < WATER_MM).then_some(WATER_MM);
        assert_eq!(region.water_mm[i], water, "seed {seed} sample {i}");
        let weight: u32 = region.biome_weights[i].map(u32::from).iter().sum();
        assert!((253..=257).contains(&weight), "seed {seed}: {weight}");
        let east = (i % side + 1 < side).then(|| i + 1);
        for j in east
            .into_iter()
            .chain((i + side < side * side).then(|| i + side))
        {
            let step = height.abs_diff(heights[j]);
            assert!(step <= MAX_STEP_MM, "seed {seed} sample {i}: {step} mm");
        }
    }
}

/// `who` is within the region walls, on its ground and outside every building.
fn check_body(region: &Region, at: PositionMm, who: &str) {
    let seed = region.id.seed;
    let [x, y, z] = at.0;
    let width = (i32::from(region.side) - 1) * region.spacing_mm as i32;
    let inside = EDGE_MM..=width - EDGE_MM;
    assert!(
        inside.contains(&x) && inside.contains(&z) && (0..=MAX_HEIGHT_MM + 2_000).contains(&y),
        "seed {seed}: {who} out of bounds at {at:?}"
    );
    for building in &region.settlement.buildings {
        let [bx, _, bz] = building.base.0;
        let [w, _, d] = building.size_mm.map(|mm| mm as i32 / 2 + WALL_CONTACT_MM);
        assert!(
            (x - bx).abs() >= w || (z - bz).abs() >= d,
            "seed {seed}: {who} inside {:?} at {at:?}",
            building.id
        );
    }
}

fn check_bodies(region: &Region, sim: &Simulation) {
    check_body(region, sim.actor(0).unwrap(), "actor");
    for resident in sim.residents() {
        check_body(region, resident.position(), &resident.profile.name);
    }
}

/// A new player starts dry, on walkable ground.
fn check_spawn(region: &Region, nav: &NavBake, sim: &Simulation) {
    let seed = region.id.seed;
    let spawn = sim.actor(0).unwrap();
    assert_eq!(spawn, sim.stall(), "seed {seed}: spawn differs from stall");
    check_body(region, spawn, "spawn");
    let at = sample(region, spawn);
    assert_eq!(region.water_mm[at], None, "seed {seed}: underwater spawn");
    assert_eq!(nav.cells[at], NavCell::Walkable, "seed {seed}: {spawn:?}");
    if let Some(plaza) = &region.settlement.plaza {
        assert_eq!(
            nav.components[at],
            nav.components[sample(region, plaza.centre)],
            "seed {seed}: spawn disconnected from plaza"
        );
    }
}

/// Every door and workbench of a settlement can be walked to from its plaza.
fn check_navigation(region: &Region, nav: &NavBake) {
    let seed = region.id.seed;
    assert!(nav.walkable_count > 0, "seed {seed}: nowhere to walk");
    // The report also verifies the bake and matches it to this region.
    let report = nav.reachability_report(region).expect("navigation report");
    for lot in &report.buildings {
        assert!(
            lot.door_reachable && lot.bench_reachable,
            "seed {seed}: {lot:?}"
        );
    }
}

fn restored(bundle: &WorldBundle, sim: &Simulation) -> Simulation {
    let bytes = sim.save().unwrap();
    let restored = Simulation::restore(bundle, &bytes)
        .unwrap_or_else(|e| panic!("seed {} tick {}: {e}", bundle.region.id.seed, sim.tick()));
    assert_eq!(restored.digest().unwrap(), sim.digest().unwrap());
    assert_eq!(restored.save().unwrap(), bytes);
    restored
}

/// The actor walks a small square while residents live their day.
fn walk(tick: u64) -> RegionIntent {
    let step = MM_PER_TICK as i16;
    let [dx, dz] = [[step, 0], [0, step], [-step, 0], [0, -step]][(tick / 10 % 4) as usize];
    RegionIntent::Move([dx, 0, dz])
}

/// Steps to `ticks`, checking every body each tick. Each checkpoint must
/// restore bit for bit. The restored copy then carries on beside the original
/// and must still match it at the next checkpoint and at the end.
fn check_simulation(bundle: &WorldBundle, mut sim: Simulation, ticks: u64, every: u64) {
    let region = &bundle.region;
    let seed = region.id.seed;
    let mut copy: Option<Simulation> = None;
    assert_eq!(sim.residents().len(), region.settlement.buildings.len());
    for tick in 0..ticks {
        for run in [Some(&mut sim), copy.as_mut()].into_iter().flatten() {
            run.step(&[walk(tick)])
                .unwrap_or_else(|e| panic!("seed {seed} tick {tick}: {e}"));
        }
        check_bodies(region, &sim);
        let checkpoint = sim.tick().is_multiple_of(every);
        if (checkpoint || sim.tick() == ticks)
            && let Some(copy) = &copy
        {
            let (kept, resumed) = (sim.digest().unwrap(), copy.digest().unwrap());
            assert_eq!(kept, resumed, "seed {seed} tick {tick}");
        }
        if checkpoint {
            copy = Some(restored(bundle, &sim));
        }
    }
    assert!(sim.tick() == ticks && copy.is_some(), "seed {seed}");
}

fn checked_region(id: RegionId) -> (WorldBundle, NavBake, Simulation) {
    let bundle = generate(id).expect("region generation");
    assert!(bundle.verify(), "invalid bundle digest");
    assert_eq!(bundle.region.id, id, "wrong region");
    check_terrain(&bundle.region);
    let nav = NavBake::bake(&bundle).expect("navigation bake");
    check_navigation(&bundle.region, &nav);
    let sim = Simulation::new(&bundle, 1).expect("simulation construction");
    check_spawn(&bundle.region, &nav, &sim);
    (bundle, nav, sim)
}

fn check_neighbour(id: RegionId) {
    let (bundle, nav, sim) = checked_region(id);
    assert!(
        bundle == generate(id).expect("repeat generation"),
        "bundle or digest changed on repeat generation"
    );

    // A flooded wilderness centre can differ from the actor's actual spawn.
    // Only count interior gathering sites in its four-way walkable component.
    let region = &bundle.region;
    let spawn = sample(region, sim.actor(0).unwrap());
    let component = nav.components[spawn];
    let spacing = region.spacing_mm as i32;
    let mut missing = vec![ItemKind::Reed, ItemKind::Clay, ItemKind::Ore];
    for z in 1..nav.side - 1 {
        for x in 1..nav.side - 1 {
            if nav.components[z * nav.side + x] == component {
                let site = PositionMm([x as i32 * spacing, 0, z as i32 * spacing]);
                let material = sim.material(site);
                missing.retain(|&kind| kind != material);
                if missing.is_empty() {
                    return;
                }
            }
        }
    }
    panic!("no reachable interior sample from spawn for {missing:?}");
}

/// The spawn's island can walk into at least one neighbour.
/// Both regions agree on the ground and water of their shared edge, and its
/// portals cover exactly the samples that are walkable in both.
fn check_seams(id: RegionId) {
    let (bundle, nav, sim) = checked_region(id);
    let region = &bundle.region;
    let component = nav.components[sample(region, sim.actor(0).unwrap())];
    let side = nav.side;
    let last = side - 1;
    let generator = RegionGenerator::default();
    let mut exits = 0;
    for (edge, [dx, dz]) in [[0, -1], [0, 1], [1, 0], [-1, 0]].into_iter().enumerate() {
        let near = RegionId {
            x: id.x + dx,
            z: id.z + dz,
            ..id
        };
        let other = generator.generate(near).expect("neighbour generation");
        let other_nav = NavBake::bake(&other).expect("neighbour navigation bake");
        let portals = seam(&nav, &other_nav).expect("seam");
        for i in 0..side {
            let [[ax, az], [bx, bz]] = [
                [[i, 0], [i, last]],
                [[i, last], [i, 0]],
                [[last, i], [0, i]],
                [[0, i], [last, i]],
            ][edge];
            let (a, b) = (az * side + ax, bz * side + bx);
            let ground = |region: &Region, at: usize| (region.heights_mm[at], region.water_mm[at]);
            assert_eq!(
                ground(region, a),
                ground(&other.region, b),
                "edge {edge} sample {i}"
            );
            let found = portals.iter().find(|portal| portal.run.contains(&i));
            let open = nav.cells[a] == NavCell::Walkable && other_nav.cells[b] == NavCell::Walkable;
            assert_eq!(
                found.map(|portal| (portal.a, portal.b)),
                open.then(|| (nav.components[a], other_nav.components[b])),
                "edge {edge} sample {i}"
            );
        }
        exits += portals.iter().filter(|p| p.a == component).count();
    }
    assert!(exits > 0, "no portal from the spawn's island");
}

#[test]
fn sixty_four_home_spawns_can_walk_into_a_neighbour() {
    assert_eq!(sweep(&seeds(), 0, check_seams), SWEEP);
}

#[test]
#[ignore = "check the seams of 576 regions with four neighbours each; use --release"]
fn sixty_four_seeds_open_a_seam_from_nine_regions_each() {
    assert_eq!(sweep(&seeds(), 1, check_seams), 576);
}

#[test]
fn flooded_home_and_eight_neighbours_have_reachable_materials() {
    assert_eq!(sweep(&[FLOODED[0]], 1, check_neighbour), 9);
}

#[test]
#[ignore = "generate 576 regions twice and check spawn, navigation and materials; use --release"]
fn sixty_four_seeds_cover_nine_regions_each() {
    assert_eq!(sweep(&seeds(), 1, check_neighbour), 576);
}

#[test]
fn sixty_four_seeds_generate_navigate_simulate_and_restore() {
    sweep(&seeds(), 0, |id| {
        let (bundle, _, sim) = checked_region(id);
        let edge = EDGE_SEEDS.contains(&id.seed);
        let [ticks, every] = if edge { EDGE_RUN } else { SPREAD_RUN };
        check_simulation(&bundle, sim, ticks, every);
    });
}

/// The world that solo play and the server run starts a new player there too.
#[test]
fn flooded_homes_start_an_atlas_on_dry_ground() {
    for seed in FLOODED {
        let bundle = generate(RegionId { seed, x: 0, z: 0 }).unwrap();
        let region = &bundle.region;
        let centre = region.settlement.centre;
        assert!(region.settlement.buildings.is_empty());
        assert!(region.water_mm[sample(region, centre)].is_some());
        let atlas = Atlas::new(seed, 1, generate).unwrap();
        let (at, spawn) = atlas.whereabouts(0).unwrap();
        assert_eq!(at, [0, 0]);
        assert_eq!(region.water_mm[sample(region, spawn)], None, "seed {seed}");
    }
}

#[test]
#[ignore = "two simulated days on each of 64 seeds; use --release"]
fn sixty_four_seeds_survive_two_days() {
    sweep(&seeds(), 0, |id| {
        let (bundle, _, sim) = checked_region(id);
        check_simulation(&bundle, sim, SOAK_TICKS, SOAK_CHECKPOINT)
    });
}
