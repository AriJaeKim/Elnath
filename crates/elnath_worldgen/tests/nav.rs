//! Clearance, budget and determinism checks for millimetre routes.
//! `nav_bake.rs` covers the artifact format, tie order, seams and the CLI.
use elnath_core::{Region, RegionId, WorldBundle};
use elnath_worldgen::{MAX_CLEARANCE_MM, NavBake, NavCell, SearchScratch, generate};
use std::time::Instant;

#[path = "../../elnath_sim/tests/support/heap.rs"]
mod heap;

const SEEDS: [u64; 4] = [0, 8, 42, 99];
const STANDING_MM: u32 = 450;
const CLEARANCES_MM: [u32; 4] = [1, STANDING_MM, 1_000, MAX_CLEARANCE_MM];

type Point = [usize; 2];

fn world(seed: u64) -> WorldBundle {
    generate(RegionId { seed, x: 0, z: 0 }).unwrap()
}

fn cell(nav: &NavBake, [x, z]: Point) -> NavCell {
    nav.cells[z * nav.side + x]
}

fn samples(nav: &NavBake) -> impl Iterator<Item = Point> {
    let side = nav.side;
    (0..side * side).map(move |i| [i % side, i / side])
}

fn origin(nav: &NavBake, region: &Region) -> Point {
    nav.reachability_report(region).unwrap().origin
}

/// Whether an axis-aligned segment stays `clearance` from every wall. Doubled
/// coordinates keep half extents exact, without the bake's own rounding.
fn clears_buildings(region: &Region, a: [i32; 2], b: [i32; 2], clearance: u32) -> bool {
    region.settlement.buildings.iter().all(|lot| {
        let [cx, _, cz] = lot.base.0;
        [(0, cx, lot.size_mm[0]), (1, cz, lot.size_mm[2])]
            .into_iter()
            .any(|(axis, centre, size)| {
                let reach = i64::from(size) + 2 * i64::from(clearance);
                let [low, high] = [a[axis].min(b[axis]), a[axis].max(b[axis])].map(i64::from);
                let centre = i64::from(centre);
                2 * (low - centre) >= reach || 2 * (centre - high) >= reach
            })
    })
}

/// Check a route against the region itself instead of the baked cells.
fn check_route(region: &Region, clearance: u32, from: Point, to: Point, route: &[[i32; 2]]) {
    let spacing = region.spacing_mm as i32;
    let mm = |at: Point| at.map(|steps| steps as i32 * spacing);
    assert_eq!(route.first(), Some(&mm(from)));
    assert_eq!(route.last(), Some(&mm(to)));
    let index = |[x, z]: [i32; 2]| {
        assert_eq!((x % spacing, z % spacing), (0, 0));
        (z / spacing) as usize * usize::from(region.side) + (x / spacing) as usize
    };
    for &at in route {
        assert_eq!(region.water_mm[index(at)], None);
        assert!(clears_buildings(region, at, at, clearance));
    }
    for pair in route.windows(2) {
        let [a, b] = [pair[0], pair[1]];
        assert_eq!(a[0].abs_diff(b[0]) + a[1].abs_diff(b[1]), spacing as u32);
        let rise = region.heights_mm[index(a)].abs_diff(region.heights_mm[index(b)]);
        assert!(rise * 2 <= region.spacing_mm, "{a:?} to {b:?}");
        assert!(
            clears_buildings(region, a, b, clearance),
            "{:?} {clearance} mm: {a:?} to {b:?}",
            region.id
        );
    }
}

#[test]
fn bakes_and_routes_repeat_for_every_seed_and_clearance() {
    for seed in SEEDS {
        let first = world(seed);
        let again = world(seed);
        for clearance in CLEARANCES_MM {
            let nav = NavBake::bake_with_clearance(&first, clearance).unwrap();
            let replay = NavBake::bake_with_clearance(&again, clearance).unwrap();
            nav.verify().unwrap();
            assert_eq!(nav.agent_clearance_mm, clearance);
            assert_eq!(nav.digest, replay.digest);
            assert_eq!(
                serde_json::to_vec(&nav).unwrap(),
                serde_json::to_vec(&replay).unwrap()
            );
            let from = origin(&nav, &first.region);
            let budget = nav.cells.len();
            let mut reached = 0;
            for to in samples(&nav).step_by(37) {
                let route = nav.find_path_mm(from, to, budget);
                assert_eq!(route, replay.find_path_mm(from, to, budget));
                reached += usize::from(route.is_some());
            }
            assert!(reached > 0, "seed {seed} at {clearance} mm");
        }
        assert_eq!(
            NavBake::bake(&first).unwrap(),
            NavBake::bake_with_clearance(&first, STANDING_MM).unwrap()
        );
    }
}

/// Recorded from the bake before clearance became configurable.
#[test]
fn the_standing_bake_keeps_its_published_digest() {
    assert_eq!(
        NavBake::bake(&world(42)).unwrap().digest,
        "bf59c29f3b280b05cf81fddd6366590166ab3f7ca1659503a8bae77339feecee"
    );
}

#[test]
fn wide_bakes_match_direct_neighbourhood_checks_across_generated_terrain() {
    for seed in SEEDS {
        let bundle = world(seed);
        let mut ground = bundle.region.clone();
        ground.settlement.buildings.clear();
        let terrain = NavBake::bake(&WorldBundle::new(ground).unwrap()).unwrap();
        for mm in [650, 900, MAX_CLEARANCE_MM] {
            let nav = NavBake::bake_with_terrain_clearance(&bundle, mm).unwrap();
            assert_eq!(nav.schema, NavBake::TERRAIN_CLEARANCE_SCHEMA);
            nav.verify().unwrap();
            let last = nav.side - 1;
            for [x, z] in samples(&nav) {
                // One ring at the generator's 2 m spacing. Check the raw
                // terrain and wall distances independently of the two sweeps.
                let nearby = |kind| {
                    (z.saturating_sub(1)..=(z + 1).min(last)).any(|row| {
                        (x.saturating_sub(1)..=(x + 1).min(last))
                            .any(|col| cell(&terrain, [col, row]) == kind)
                    })
                };
                let at = [x, z].map(|v| (v as u32 * nav.spacing_mm) as i32);
                let expected = if nearby(NavCell::Water) {
                    NavCell::Water
                } else if !clears_buildings(&bundle.region, at, at, mm) {
                    NavCell::Building
                } else if nearby(NavCell::Slope) {
                    NavCell::Slope
                } else {
                    NavCell::Walkable
                };
                assert_eq!(cell(&nav, [x, z]), expected, "{seed} {mm} {at:?}");
            }
        }
    }
}

/// Check every sample as a destination. Returns blocked building, water and
/// slope counts so the caller can prove the fixtures contain all three.
fn check_every_destination(seed: u64) -> [usize; 3] {
    let bundle = world(seed);
    let region = &bundle.region;
    let mut obstacles = [0; 3];
    for clearance in CLEARANCES_MM {
        let nav = NavBake::bake_with_clearance(&bundle, clearance).unwrap();
        let report = nav.reachability_report(region).unwrap();
        obstacles[0] += nav.blocked_building_count;
        obstacles[1] += nav.blocked_water_count;
        obstacles[2] += nav.blocked_slope_count;
        // Doors and benches are built for standing clearance.
        assert!(!report.buildings.is_empty(), "seed {seed} has no town");
        for lot in &report.buildings {
            assert!(
                clearance > STANDING_MM || (lot.door_reachable && lot.bench_reachable),
                "seed {seed} {lot:?}"
            );
        }
        let label = |[x, z]: Point| nav.components[z * nav.side + x];
        for to in samples(&nav) {
            let route = nav.find_path_mm(report.origin, to, nav.cells.len());
            assert_eq!(route.is_some(), label(to) == label(report.origin));
            if let Some(route) = route {
                check_route(region, clearance, report.origin, to, &route);
            }
        }
    }
    obstacles
}

#[test]
fn routes_keep_clear_of_walls_water_and_cliffs() {
    let counts = std::thread::scope(|scope| {
        SEEDS
            .map(|seed| scope.spawn(move || check_every_destination(seed)))
            .map(|seed| seed.join().unwrap())
    });
    for kind in 0..3 {
        assert!(counts.iter().any(|seed| seed[kind] > 0), "{counts:?}");
    }
}

#[test]
fn blocked_and_disconnected_endpoints_fail_at_any_budget() {
    let mut disconnected = 0;
    for seed in SEEDS {
        let bundle = world(seed);
        let nav = NavBake::bake(&bundle).unwrap();
        let from = origin(&nav, &bundle.region);
        let label = |[x, z]: Point| nav.components[z * nav.side + x];
        for to in samples(&nav).filter(|&at| label(at) != label(from)) {
            disconnected += usize::from(cell(&nav, to) == NavCell::Walkable);
            for budget in [0, 1, nav.cells.len(), usize::MAX] {
                assert_eq!(nav.find_path_mm(from, to, budget), None);
                assert_eq!(nav.find_path_mm(to, from, budget), None);
            }
            if cell(&nav, to) != NavCell::Walkable {
                assert_eq!(nav.find_path_mm(to, to, usize::MAX), None);
            }
        }
        for lot in &bundle.region.settlement.buildings {
            let [x, _, z] = lot.base.0.map(|mm| mm as usize / nav.spacing_mm as usize);
            assert_eq!(cell(&nav, [x, z]), NavCell::Building);
        }
        for outside in [[nav.side, 0], [0, nav.side], [usize::MAX; 2]] {
            assert_eq!(nav.find_path_mm(from, outside, usize::MAX), None);
        }
    }
    assert!(disconnected > 0, "no walkable island in the fixtures");
}

/// Flat ground with water walls on odd rows, open at alternating ends.
fn maze() -> WorldBundle {
    let mut region = world(42).region;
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
fn the_expansion_budget_is_exact_and_never_changes_a_route() {
    let bundle = world(42);
    let town = NavBake::bake(&bundle).unwrap();
    let from = origin(&town, &bundle.region);
    let door = town.reachability_report(&bundle.region).unwrap().buildings[0].door;
    let maze = NavBake::bake(&maze()).unwrap();
    let last = maze.side - 1;
    for (nav, from, to) in [(&town, from, door), (&maze, [0, 0], [last, last])] {
        let route = nav.find_path_mm(from, to, nav.cells.len()).unwrap();
        let steps = route.len() - 1;
        let needed = (0..=nav.cells.len())
            .find(|&budget| nav.find_path_mm(from, to, budget).is_some())
            .unwrap();
        assert!((steps..nav.cells.len()).contains(&needed), "{needed}");
        for budget in [needed, needed + 1, usize::MAX] {
            assert_eq!(nav.find_path_mm(from, to, budget).as_ref(), Some(&route));
        }
        let spacing = nav.spacing_mm as i32;
        let grid = nav.find_path(from, to).unwrap();
        let scaled: Vec<_> = grid
            .iter()
            .map(|at| at.map(|v| v as i32 * spacing))
            .collect();
        assert_eq!(route, scaled);
    }
    // Straight routes expand each sample before the goal exactly once.
    for steps in [1, 2, last] {
        assert_eq!(maze.find_path_mm([0, 0], [steps, 0], steps - 1), None);
        let route = maze.find_path_mm([0, 0], [steps, 0], steps).unwrap();
        assert_eq!(route.len(), steps + 1);
    }
    // 33 open rows of 64 steps joined by 32 two-step gaps.
    let route = maze.find_path_mm([0, 0], [last, last], maze.cells.len());
    assert_eq!(route.unwrap().len(), 33 * 64 + 32 * 2 + 1);
}

#[test]
fn a_route_to_the_same_sample_is_one_waypoint_without_any_budget() {
    for seed in SEEDS {
        let bundle = world(seed);
        let nav = NavBake::bake(&bundle).unwrap();
        let at = origin(&nav, &bundle.region);
        let here = at.map(|steps| steps as i32 * nav.spacing_mm as i32);
        assert_eq!(nav.find_path_mm(at, at, 0), Some(vec![here]));
    }
}

#[test]
fn clearance_is_bounded_and_only_removes_ground() {
    let bundle = world(42);
    for clearance in [0, MAX_CLEARANCE_MM + 1, u32::MAX] {
        assert_eq!(
            NavBake::bake_with_terrain_clearance(&bundle, clearance),
            Err("Unsupported actor clearance")
        );
        assert_eq!(
            NavBake::bake_with_clearance(&bundle, clearance),
            Err("Unsupported actor clearance")
        );
    }
    let bakes = CLEARANCES_MM.map(|mm| NavBake::bake_with_clearance(&bundle, mm).unwrap());
    for pair in bakes.windows(2) {
        assert_ne!(pair[0].digest, pair[1].digest);
        for at in samples(&pair[0]) {
            assert!(
                cell(&pair[1], at) != NavCell::Walkable || cell(&pair[0], at) == NavCell::Walkable
            );
        }
    }
    assert!(bakes[3].walkable_count < bakes[0].walkable_count);
    let mut forged = bakes[1].clone();
    forged.agent_clearance_mm = 1;
    assert_eq!(forged.verify(), Err("Invalid navigation digest"));
    forged.agent_clearance_mm = 0;
    assert_eq!(
        forged.verify(),
        Err("Invalid navigation header or dimensions")
    );
}

#[test]
fn reused_search_matches_fresh_paths_and_exact_budgets_across_64_seeds() {
    let mut scratch = SearchScratch::default();
    let mut path = Vec::new();
    for seed in 0..64 {
        let nav = NavBake::bake(&world(seed)).unwrap();
        let label = |[x, z]: Point| nav.components[z * nav.side + x];
        // The settlement centre can be flooded. Use a walkable sample near
        // it and the farthest sample in that island, in both directions.
        let distance = |[x, z]: Point, [a, b]: Point| x.abs_diff(a) + z.abs_diff(b);
        let near = samples(&nav)
            .filter(|&p| label(p) != 0)
            .min_by_key(|&p| distance(p, [nav.side / 2; 2]))
            .unwrap();
        let far = samples(&nav)
            .filter(|&p| label(p) == label(near))
            .max_by_key(|&p| distance(p, near))
            .unwrap();
        assert_ne!(near, far, "seed {seed}");
        for (from, to) in [(near, far), (far, near)] {
            let (mut low, mut high) = (0, nav.cells.len());
            while low + 1 < high {
                let mid = (low + high) / 2;
                if nav.search(from, to, mid).is_some() {
                    high = mid;
                } else {
                    low = mid;
                }
            }
            for budget in [high, low, 0, 1_024, high] {
                let fresh = nav.search(from, to, budget);
                assert_eq!(fresh.is_some(), budget >= high, "seed {seed}");
                assert_eq!(
                    nav.search_with(from, to, budget, &mut scratch),
                    fresh,
                    "seed {seed}, budget {budget}"
                );
                let expected = nav.find_path_mm(from, to, budget);
                let found = nav.find_path_mm_into(from, to, budget, &mut scratch, &mut path);
                assert_eq!(found, expected.is_some(), "seed {seed}, budget {budget}");
                assert_eq!(
                    path,
                    expected.unwrap_or_default(),
                    "seed {seed}, budget {budget}"
                );
            }
        }
    }
}

/// Uncached resident errands between doors and benches on a standing bake.
fn town_queries() -> (NavBake, Vec<[Point; 2]>) {
    let bundle = world(42);
    let nav = NavBake::bake(&bundle).unwrap();
    let lots = nav.reachability_report(&bundle.region).unwrap().buildings;
    let mut queries = Vec::new();
    for home in &lots {
        for work in &lots {
            if home.door != work.bench && home.door_reachable && work.bench_reachable {
                queries.push([home.door, work.bench]);
            }
        }
    }
    assert!(!queries.is_empty());
    (nav, queries)
}

#[test]
fn warm_errands_reuse_the_path_without_allocating() {
    let (nav, queries) = town_queries();
    assert_eq!(queries.len(), 256);
    let mut scratch = SearchScratch::default();
    let mut path = Vec::with_capacity(1_024 + 1);
    let [from, to] = queries[0];
    assert!(nav.find_path_mm_into(from, to, 1_024, &mut scratch, &mut path));
    for [from, to] in queries {
        let (found, used) =
            heap::allocated(|| nav.find_path_mm_into(from, to, 1_024, &mut scratch, &mut path));
        assert!(found);
        assert_eq!(used.calls, 0);
        assert_eq!(path, nav.find_path_mm(from, to, 1_024).unwrap());
        let short = path.len() - 2;
        let (found, used) =
            heap::allocated(|| nav.find_path_mm_into(from, to, short, &mut scratch, &mut path));
        assert!(!found);
        assert!(path.is_empty());
        assert_eq!(used.calls, 0);
    }
}

#[test]
#[ignore = "opt-in wall-clock profile, run with --nocapture"]
fn profile_uncached_errands() {
    const COUNT: usize = 10_000;
    let (nav, queries) = town_queries();
    let mut times = Vec::with_capacity(COUNT);
    let mut scratch = SearchScratch::default();
    let mut path = Vec::new();
    let mut search = |[start, goal]: [Point; 2]| {
        assert!(nav.find_path_mm_into(start, goal, 1_024, &mut scratch, &mut path));
        std::hint::black_box(&path);
    };
    for &query in &queries {
        search(query);
    }
    for &query in queries.iter().cycle().take(COUNT) {
        let start = Instant::now();
        search(query);
        times.push(start.elapsed().as_nanos());
    }
    times.sort_unstable();
    println!(
        "{} pairs, {COUNT} queries, p50={} ns p95={} ns",
        queries.len(),
        times[COUNT / 2 - 1],
        times[COUNT * 95 / 100 - 1]
    );
}

/// Median and slowest milliseconds over a fixed number of repeats.
fn time<T>(mut run: impl FnMut() -> T) -> (f64, f64) {
    const REPEATS: usize = 101;
    let mut ms: Vec<_> = (0..REPEATS)
        .map(|_| {
            let start = Instant::now();
            std::hint::black_box(run());
            start.elapsed().as_secs_f64() * 1e3
        })
        .collect();
    ms.sort_unstable_by(f64::total_cmp);
    (ms[REPEATS / 2], ms[REPEATS - 1])
}

#[test]
#[ignore = "opt-in wall-clock profile, run with --release --nocapture"]
fn profile_bake_and_routes() {
    println!("case steps bake_p50_ms bake_max_ms route_p50_ms route_max_ms");
    let show = |name: &str, steps: usize, bake: (f64, f64), route: (f64, f64)| {
        println!(
            "{name} {steps} {:.3} {:.3} {:.4} {:.4}",
            bake.0, bake.1, route.0, route.1
        );
    };
    for seed in SEEDS {
        let bundle = world(seed);
        let nav = NavBake::bake(&bundle).unwrap();
        let from = origin(&nav, &bundle.region);
        let steps = |to| nav.find_path(from, to).map_or(0, |path| path.len() - 1);
        let to = samples(&nav).max_by_key(|&to| steps(to)).unwrap();
        show(
            &format!("seed{seed}"),
            steps(to),
            time(|| NavBake::bake(&bundle).unwrap()),
            time(|| nav.find_path_mm(from, to, nav.cells.len()).unwrap()),
        );
    }
    let bundle = maze();
    let maze = NavBake::bake(&bundle).unwrap();
    let last = maze.side - 1;
    let route = || maze.find_path_mm([0, 0], [last, last], maze.cells.len());
    let steps = route().unwrap().len() - 1;
    let bake = time(|| NavBake::bake(&bundle).unwrap());
    show("maze", steps, bake, time(route));
}
