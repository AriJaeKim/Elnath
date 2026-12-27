//! Resident routes over the region's navigation grid. The grid is baked from
//! the bundle and never saved. The next place to walk depends only on where
//! the walker stands, the goal and the region, so a restored simulation steers
//! exactly like one that kept running.
use crate::obstacle::Obstacles;
use elnath_worldgen::{NavBake, NavCell, SearchScratch};

/// Cells one route search may expand. A search that runs out counts as no route.
pub(crate) const MAX_ROUTE_EXPANSIONS: usize = 1_024;
/// A route joins the grid at a sample at most this many grid steps away.
const JOIN_STEPS: i32 = 2;
/// The generated regions' spacing. Coarser samples miss the gaps between houses
/// and send a walker the long way round a whole block.
const MAX_SPACING_MM: u32 = 2_000;

type Point = [i32; 2];
type Sample = [usize; 2];

/// The last route a walker asked for. Only spares repeated searches: dropping
/// it at any tick changes nothing.
#[derive(Debug, Default)]
pub(crate) struct RouteMemo {
    ends: Option<[Sample; 2]>,
    // Empty for a remembered failure. Successful paths include both endpoints.
    path: Vec<Point>,
    exit: Option<Exit>,
    scratch: SearchScratch,
}

/// Where a route to `goal` leaves the grid.
#[derive(Debug)]
struct Exit {
    goal: Point,
    sample: Option<Sample>,
}

pub(crate) struct Navigator(Option<NavBake>);

impl Navigator {
    /// Without a grid, or with one too coarse to thread a town, every walker
    /// keeps to [`Obstacles::waypoint`].
    pub fn new(bake: Option<NavBake>) -> Self {
        Self(bake.filter(|nav| nav.spacing_mm <= MAX_SPACING_MM))
    }

    /// The farthest place in sight along the route from `from` to `goal`, or
    /// `goal` itself when the straight walk is open. `None` when the grid has
    /// no route within the budget.
    pub fn next(
        &self,
        obstacles: &Obstacles,
        memo: &mut RouteMemo,
        from: Point,
        goal: Point,
    ) -> Option<Point> {
        let nav = self.0.as_ref()?;
        let open = |a, b| obstacles.clear(a, b) && dry(nav, a, b);
        if open(from, goal) {
            return Some(goal);
        }
        if memo.exit.as_ref().is_none_or(|exit| exit.goal != goal) {
            let sample = join(nav, obstacles, goal, false);
            memo.exit = Some(Exit { goal, sample });
        }
        let end = memo.exit.as_ref()?.sample?;
        let start = join(nav, obstacles, from, true)?;
        let ends = [start, end];
        if memo.ends != Some(ends) {
            // Even the longest budgeted route fits after the first grid search.
            if memo.ends.is_none() {
                memo.path.reserve_exact(MAX_ROUTE_EXPANSIONS + 1);
            }
            nav.find_path_mm_into(
                start,
                end,
                MAX_ROUTE_EXPANSIONS,
                &mut memo.scratch,
                &mut memo.path,
            );
            memo.ends = Some(ends);
        }
        let path = &memo.path;
        let farthest = path.iter().rev().find(|&&at| open(from, at));
        // A walker standing in water has no dry line. The join is the way out.
        farthest.or(path.first()).copied()
    }
}

/// The nearest walkable sample with no building between it and `at`, and no
/// water or steep ground either unless `wade` allows it as a last resort.
/// Equal distances prefer the lower Z, then X.
fn join(nav: &NavBake, obstacles: &Obstacles, at: Point, wade: bool) -> Option<Sample> {
    let spacing = nav.spacing_mm as i32;
    let [cx, cz] = at.map(|v| cell(v.into(), spacing.into()) as i32);
    const ACROSS: usize = 2 * JOIN_STEPS as usize + 1;
    let mut near = [(i64::MAX, 0, 0); ACROSS * ACROSS];
    let steps = -JOIN_STEPS..=JOIN_STEPS;
    let around = steps
        .clone()
        .flat_map(|z| steps.clone().map(move |x| [x, z]));
    for (slot, [x, z]) in near.iter_mut().zip(around) {
        let [x, z] = [cx + x, cz + z];
        let [dx, dz] = [
            i64::from(x * spacing - at[0]),
            i64::from(z * spacing - at[1]),
        ];
        *slot = (dx * dx + dz * dz, z, x);
    }
    // The first one that will do is the nearest, so the rest need no look.
    near.sort_unstable();
    let mut last_resort = None;
    for (_, z, x) in near {
        if cell_at(nav, x.into(), z.into()) != Some(NavCell::Walkable) {
            continue;
        }
        let sample = [x * spacing, z * spacing];
        let wet = !dry(nav, at, sample);
        if wet && (!wade || last_resort.is_some()) || !obstacles.clear(at, sample) {
            continue;
        }
        let found = [x as usize, z as usize];
        if !wet {
            return Some(found);
        }
        last_resort = Some(found);
    }
    last_resort
}

/// The grid line nearest to `mm`.
fn cell(mm: i64, spacing: i64) -> i64 {
    (mm + spacing / 2).div_euclid(spacing)
}

fn cell_at(nav: &NavBake, x: i64, z: i64) -> Option<NavCell> {
    let [x, z] = [x, z].map(|v| usize::try_from(v).ok().filter(|&v| v < nav.side));
    nav.cells.get(z? * nav.side + x?).copied()
}

/// Whether a straight walk keeps to samples that are neither water nor steep.
/// Buildings are left to [`Obstacles::clear`], which knows their exact walls.
fn dry(nav: &NavBake, a: Point, b: Point) -> bool {
    let spacing = i64::from(nav.spacing_mm);
    let (a, b) = if a[0] <= b[0] { (a, b) } else { (b, a) };
    let [ax, az, bx, bz] = [a[0], a[1], b[0], b[1]].map(i64::from);
    let (dx, dz) = (bx - ax, bz - az);
    (cell(ax, spacing)..=cell(bx, spacing)).all(|x| {
        // The part of the walk inside this column, rounded outward in Z.
        let left = ax.max(x * spacing - spacing / 2) - ax;
        let right = bx.min(x * spacing + spacing / 2) - ax;
        let (low, high) = if dx == 0 {
            (az.min(bz), az.max(bz))
        } else {
            let [l, r] = [left * dz, right * dz];
            (
                az + l.min(r).div_euclid(dx),
                az - (-l.max(r)).div_euclid(dx),
            )
        };
        (cell(low, spacing)..=cell(high, spacing)).all(|z| {
            matches!(
                cell_at(nav, x, z),
                Some(NavCell::Walkable | NavCell::Building)
            )
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{BuildingKind, RegionId, WorldBundle, obstacle::Footprint, terrain::Terrain};
    use elnath_worldgen::generate;
    use std::{
        collections::HashMap,
        sync::atomic::{AtomicUsize, Ordering::Relaxed},
    };

    const SEEDS: [u64; 4] = [0, 8, 42, 99];
    /// The resident's stride and arrival radius, and the closest pass any
    /// detour may make to a wall.
    const STRIDE_MM: i64 = 38;
    const ARRIVAL_MM: i64 = 500;
    const NEAREST_MM: i64 = 350;

    struct Ground {
        nav: Navigator,
        obstacles: Obstacles,
    }

    fn ground(bundle: &WorldBundle) -> Ground {
        Ground {
            nav: Navigator::new(Some(NavBake::bake(bundle).unwrap())),
            obstacles: Terrain::new(&bundle.region).unwrap().obstacles,
        }
    }

    fn world(seed: u64) -> WorldBundle {
        generate(RegionId { seed, x: 0, z: 0 }).unwrap()
    }

    fn length(a: Point, b: Point) -> i64 {
        let [dx, dz] = [0, 1].map(|k| i64::from(b[k] - a[k]));
        (dx * dx + dz * dz).isqrt()
    }

    impl Ground {
        fn bake(&self) -> &NavBake {
            self.nav.0.as_ref().unwrap()
        }

        /// Walk to `goal` like a resident and return the ground covered. With
        /// `forgetful` the memo is dropped before every step. `known` holds the
        /// way left from each waypoint of earlier walks to the same goal. The
        /// next step depends on the place and the goal alone, so a walk that
        /// lands on one of them ends the way that walk did.
        fn walk(
            &self,
            mut at: Point,
            goal: Point,
            forgetful: bool,
            known: &mut HashMap<Point, i64>,
        ) -> (Vec<Point>, i64) {
            let (from, mut memo, mut trail, mut walked) = (at, RouteMemo::default(), vec![at], 0);
            let mut waypoints = Vec::new();
            let limit = 4 * length(at, goal) + 60_000;
            while length(at, goal) > ARRIVAL_MM {
                assert!(walked < limit, "{from:?} to {goal:?} circles at {at:?}");
                if forgetful {
                    memo = RouteMemo::default();
                }
                let next = self
                    .obstacles
                    .step_clear(at)
                    .or_else(|| self.nav.next(&self.obstacles, &mut memo, at, goal))
                    .unwrap_or_else(|| panic!("no route {from:?} to {goal:?} at {at:?}"));
                let far = length(at, next).max(1);
                let step = [0, 1].map(|k| i64::from(next[k] - at[k]) * STRIDE_MM.min(far) / far);
                assert_ne!(step, [0, 0], "{from:?} to {goal:?} stuck at {at:?}");
                at = [at[0] + step[0] as i32, at[1] + step[1] as i32];
                walked += STRIDE_MM.min(far);
                let gap = self.obstacles.0.iter().map(|f| f.distance(at)).min();
                assert!(gap >= Some(NEAREST_MM), "{gap:?} mm from a wall at {at:?}");
                assert!(dry(self.bake(), at, at), "wet or steep at {at:?}");
                trail.push(at);
                if at == next {
                    if let Some(rest) = known.get(&at) {
                        walked += rest;
                        break;
                    }
                    waypoints.push((at, walked));
                }
            }
            known.extend(
                waypoints
                    .into_iter()
                    .map(|(at, before)| (at, walked - before)),
            );
            (trail, walked)
        }

        /// Whether nothing solid, wet or steep is at `at`.
        fn stands(&self, at: Point) -> bool {
            self.obstacles.clear_of(at) == at && dry(self.bake(), at, at)
        }

        /// The door, bench and plot of every lot.
        fn errands(&self) -> Vec<Point> {
            let spots = self.obstacles.0.iter().flat_map(|f| {
                let ([x, z], [hx, hz]) = (f.centre, f.half);
                [[x, z + hz + 450], [x + hx + 1_000, z], [x, z + hz + 2_500]]
            });
            spots.collect()
        }
    }

    /// Open spots across town and a little beyond, on a stride that is no
    /// multiple of the grid's spacing.
    fn open_spots(ground: &Ground, errands: &[Point]) -> Vec<Point> {
        let span = |k: usize| {
            let line = || errands.iter().map(|at| at[k]);
            let (low, high) = (line().min().unwrap(), line().max().unwrap());
            (low - 6_000..high + 4_000).step_by(1_730)
        };
        let spots = span(1).flat_map(|z| span(0).map(move |x| [x, z]));
        spots.filter(|&at| ground.stands(at)).collect()
    }

    #[test]
    fn every_open_spot_in_town_reaches_its_errands_without_touching_a_wall() {
        let towns = SEEDS.map(|seed| {
            let ground = ground(&world(seed));
            let errands = ground.errands();
            let starts = open_spots(&ground, &errands);
            assert!(starts.len() > 100, "seed {seed}: {}", starts.len());
            (seed, ground, errands, starts)
        });
        // Each start walks to every fifth errand. Walks to different goals share
        // nothing, so a few workers take them one goal at a time.
        let jobs: Vec<_> = (towns.iter())
            .flat_map(|town| (0..town.2.len()).map(move |goal| (town, goal)))
            .collect();
        let taken = AtomicUsize::new(0);
        let routed = SEEDS.map(|_| AtomicUsize::new(0));
        let work = || {
            while let Some(&((seed, ground, errands, starts), pick)) =
                jobs.get(taken.fetch_add(1, Relaxed))
            {
                let (goal, mut known) = (errands[pick], HashMap::new());
                for &from in starts.iter().skip(pick % 5).step_by(5) {
                    let (_, walked) = ground.walk(from, goal, false, &mut known);
                    assert!(
                        walked <= 2 * length(from, goal) + 20_000,
                        "seed {seed}: {walked} mm from {from:?} to {goal:?}"
                    );
                    if !ground.obstacles.clear(from, goal) {
                        let slot = SEEDS.iter().position(|s| s == seed).unwrap();
                        routed[slot].fetch_add(1, Relaxed);
                    }
                }
            }
        };
        // Leaves a quarter of the machine to everything else.
        let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
        std::thread::scope(|scope| {
            for _ in 0..(cores * 3 / 4).max(1) {
                scope.spawn(work);
            }
        });
        for (seed, routed) in SEEDS.iter().zip(routed) {
            assert!(routed.into_inner() > 100, "seed {seed} had open walks only");
        }
    }

    #[test]
    fn a_forgotten_route_is_walked_the_same_way() {
        for seed in SEEDS {
            let ground = ground(&world(seed));
            let errands = ground.errands();
            for (i, &from) in errands.iter().enumerate() {
                let goal = errands[(i * 7 + 5) % errands.len()];
                let walk = |forgetful| ground.walk(from, goal, forgetful, &mut HashMap::new());
                assert_eq!(walk(true), walk(false), "{from:?} to {goal:?}");
            }
        }
    }

    #[test]
    fn routes_go_round_a_pond_and_give_up_on_an_island() {
        // Open ground and one distant house, so only water is in the way.
        let mut nav = NavBake::bake(&world(8)).unwrap();
        let side = nav.side;
        nav.components.fill(1);
        nav.cells.fill(NavCell::Walkable);
        let obstacles = || {
            Obstacles(vec![Footprint {
                centre: [100_000, 100_000],
                half: [2_500, 3_000],
                roof_mm: 3_000,
                kind: BuildingKind::Cottage,
            }])
        };
        for z in 10..=20 {
            for x in 14..=16 {
                nav.cells[z * side + x] = NavCell::Water;
            }
        }
        let ground = Ground {
            nav: Navigator::new(Some(nav.clone())),
            obstacles: obstacles(),
        };
        let (from, goal) = ([20_300, 30_700], [40_100, 29_900]);
        // The walk itself checks that every step is dry.
        let (_, walked) = ground.walk(from, goal, false, &mut HashMap::new());
        assert!(walked > length(from, goal) + 5_000, "{walked}");

        // Standing in the pond, the nearest bank comes first.
        let mut memo = RouteMemo::default();
        let next =
            |from, goal, memo: &mut RouteMemo| ground.nav.next(&ground.obstacles, memo, from, goal);
        assert_eq!(
            next([28_300, 30_000], goal, &mut memo),
            Some([26_000, 30_000])
        );
        // Goals in the water or off the grid have no route.
        assert_eq!(next(from, [30_000, 30_000], &mut memo), None);
        assert_eq!(next(from, [-90_000, 30_000], &mut memo), None);
        assert_eq!(next([500_000, 30_000], goal, &mut memo), None);

        // A moat on every side: the island is its own component.
        for z in 0..side {
            for x in 0..side {
                let ring = x.abs_diff(40).max(z.abs_diff(40));
                if (4..=5).contains(&ring) {
                    nav.cells[z * side + x] = NavCell::Water;
                } else if ring < 4 {
                    nav.components[z * side + x] = 2;
                }
            }
        }
        let ground = Ground {
            nav: Navigator::new(Some(nav)),
            obstacles: obstacles(),
        };
        let mut memo = RouteMemo::default();
        let none = ground
            .nav
            .next(&ground.obstacles, &mut memo, from, [80_000, 80_000]);
        assert_eq!(none, None);
        // The failure is remembered too, so waiting costs no further search.
        assert!(memo.ends.is_some() && memo.path.is_empty());
    }

    /// Length of the walk by corner detours alone, which ignore water.
    fn corner_walk(obstacles: &Obstacles, mut at: Point, goal: Point) -> i64 {
        let (limit, mut walked) = (4 * length(at, goal) + 60_000, 0);
        while length(at, goal) > ARRIVAL_MM {
            assert!(walked < limit, "corners circle at {at:?}");
            let next = obstacles.waypoint(at, goal);
            let far = length(at, next).max(1);
            let step = [0, 1].map(|k| i64::from(next[k] - at[k]) * STRIDE_MM.min(far) / far);
            at = [at[0] + step[0] as i32, at[1] + step[1] as i32];
            walked += STRIDE_MM.min(far);
        }
        walked
    }

    /// Four-way steps can pick the longer side of a block. Dry towns bound the cost.
    #[test]
    fn grid_routes_stay_close_to_the_corner_walk() {
        let compare = |seed: u64| {
            let ground = ground(&world(seed));
            let errands = ground.errands();
            let (mut walks, mut by_grid, mut by_corner) = (0, 0, 0);
            for (i, &from) in errands.iter().enumerate() {
                for (j, &goal) in errands.iter().enumerate() {
                    // Every walk on one lot and a seventh of the rest.
                    let picked = i / 3 == j / 3 || (i * 31 + j) % 7 == 0;
                    if !picked || ground.obstacles.clear(from, goal) {
                        continue;
                    }
                    let (_, grid) = ground.walk(from, goal, false, &mut HashMap::new());
                    let corner = corner_walk(&ground.obstacles, from, goal);
                    assert!(
                        grid <= corner + 16_000,
                        "seed {seed}: {grid} mm, {corner} by corners, {from:?} to {goal:?}"
                    );
                    walks += 1;
                    by_grid += grid;
                    by_corner += corner;
                }
            }
            assert!(walks > 100, "seed {seed}: {walks}");
            assert!(
                by_grid * 100 <= by_corner * 106,
                "seed {seed}: {by_grid} mm, {by_corner} by corners"
            );
        };
        std::thread::scope(|scope| {
            for seed in SEEDS {
                scope.spawn(move || compare(seed));
            }
        });
    }

    #[test]
    fn a_coarse_grid_is_not_walked() {
        let mut nav = NavBake::bake(&world(8)).unwrap();
        assert!(Navigator::new(Some(nav.clone())).0.is_some());
        nav.spacing_mm = MAX_SPACING_MM + 1;
        assert!(Navigator::new(Some(nav)).0.is_none());
    }

    #[test]
    fn a_spent_budget_is_no_route() {
        // One corridor folded back and forth across the whole region.
        let mut nav = NavBake::bake(&world(8)).unwrap();
        let side = nav.side;
        nav.components.fill(1);
        for z in 0..side {
            for x in 0..side {
                let gap = if z % 4 == 1 { side - 1 } else { 0 };
                let wall = z % 2 == 1 && x != gap;
                nav.cells[z * side + x] = if wall {
                    NavCell::Water
                } else {
                    NavCell::Walkable
                };
            }
        }
        let far = [side - 1, side - 1];
        assert!(nav.find_path(Sample::default(), far).unwrap().len() > MAX_ROUTE_EXPANSIONS);
        let navigator = Navigator::new(Some(nav));
        let (open, mut memo) = (Obstacles::default(), RouteMemo::default());
        let mut next = |goal| navigator.next(&open, &mut memo, [400, 0], goal);
        let short = [128_000, 8_000];
        let first = next(short).unwrap();
        // Change the endpoint each time to force replans, including a longer
        // successful route and recovery from an exhausted search budget.
        let mut replan = |goal| {
            let (step, used) = crate::heap::allocated(|| next(goal));
            assert_eq!(used.calls, 0);
            step
        };
        assert!(replan([128_000, 16_000]).is_some());
        assert_eq!(replan([128_000, 128_000]), None);
        assert_eq!(replan(short), Some(first));
    }

    #[test]
    fn town_errands_fit_well_inside_the_budget() {
        for seed in SEEDS {
            let ground = ground(&world(seed));
            let (nav, open) = (ground.bake(), &ground.obstacles);
            let ends: Vec<Sample> = (ground.errands().iter())
                .map(|&at| join(nav, open, at, false).unwrap())
                .collect();
            for &from in &ends {
                for &to in &ends {
                    let route = nav.find_path_mm(from, to, MAX_ROUTE_EXPANSIONS / 2);
                    assert!(route.is_some(), "seed {seed}: {from:?} to {to:?}");
                }
            }
        }
    }
}
