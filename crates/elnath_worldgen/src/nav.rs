//! Offline, sample-aligned navigation. Coordinates are [x, z], in grid steps.
use elnath_core::{
    LotId, Region, RegionId, VerifiedBundle, WorldBundle, digest,
    serde::{Deserialize, Serialize},
};
use std::{cmp::Reverse, collections::BinaryHeap};

pub const NAV_SCHEMA: u32 = 1;
// Match elnath_sim's obstacle::CLEARANCE_MM (300 mm capsule plus standing room)
// and simulation::BENCH_GAP_MM. Worldgen cannot depend on the simulation.
const CLEARANCE_MM: u32 = 450;
/// Largest clearance for [`NavBake::bake_with_clearance`]: one millimetre short
/// of the generator's sample spacing. Wider actors would also need water, slopes
/// and the neighbouring region's buildings eroded, which this grid does not do.
pub const MAX_CLEARANCE_MM: u32 = super::SPACING_MM - 1;
const BENCH_GAP_MM: u32 = 1_000;

type Point = [usize; 2];

/// One flag per sample. Water takes priority over buildings, then slope.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(crate = "elnath_core::serde")]
pub enum NavCell {
    #[serde(rename = ".")]
    Walkable,
    #[serde(rename = "~")]
    Water,
    #[serde(rename = "#")]
    Building,
    #[serde(rename = "^")]
    Slope,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(crate = "elnath_core::serde", deny_unknown_fields)]
pub struct NavBake {
    pub schema: u32,
    pub region_id: RegionId,
    pub region_digest: String,
    pub side: usize,
    pub spacing_mm: u32,
    pub max_slope_mm_per_step: u32,
    pub agent_clearance_mm: u32,
    /// Row-major, X fastest, including the overlapping border samples.
    pub cells: Vec<NavCell>,
    /// Zero for obstacles. Islands numbered by first row-major sample, from one.
    pub components: Vec<u32>,
    pub walkable_count: usize,
    pub blocked_water_count: usize,
    pub blocked_slope_count: usize,
    pub blocked_building_count: usize,
    /// BLAKE3 of compact JSON in declaration order with this field omitted.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub digest: String,
}

#[derive(Debug, PartialEq, Eq)]
pub struct LotReachability {
    pub lot: LotId,
    pub door: Point,
    pub door_reachable: bool,
    pub bench: Point,
    pub bench_reachable: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub struct ReachabilityReport {
    pub origin: Point,
    pub buildings: Vec<LotReachability>,
    /// North is Z=0, west is X=0.
    pub north: bool,
    pub south: bool,
    pub east: bool,
    pub west: bool,
}

fn neighbours(i: usize, side: usize) -> impl Iterator<Item = usize> {
    let x = i % side;
    [
        i.checked_sub(side),
        (x > 0).then(|| i - 1),
        (x + 1 < side).then_some(i + 1),
        (i / side + 1 < side).then(|| i + side),
    ]
    .into_iter()
    .flatten()
}

fn cell_counts(cells: &[NavCell]) -> [usize; 4] {
    let mut counts = [0; 4];
    for cell in cells {
        let index = match cell {
            NavCell::Walkable => 0,
            NavCell::Water => 1,
            NavCell::Slope => 2,
            NavCell::Building => 3,
        };
        counts[index] += 1;
    }
    counts
}

fn components(cells: &[NavCell], side: usize) -> Vec<u32> {
    let mut ids = vec![0; cells.len()];
    let mut next = 0;
    let mut stack = Vec::new();
    for i in 0..cells.len() {
        if cells[i] != NavCell::Walkable || ids[i] != 0 {
            continue;
        }
        next += 1;
        ids[i] = next;
        stack.push(i);
        while let Some(at) = stack.pop() {
            for j in neighbours(at, side) {
                if cells[j] == NavCell::Walkable && ids[j] == 0 {
                    ids[j] = next;
                    stack.push(j);
                }
            }
        }
    }
    ids
}

fn classify(region: &Region, i: usize, max_rise_mm: u32, clearance_mm: u32) -> NavCell {
    if region.water_mm[i].is_some() {
        return NavCell::Water;
    }
    let side = usize::from(region.side);
    let spacing = region.spacing_mm;
    let x = (i % side) as u32 * spacing;
    let z = (i / side) as u32 * spacing;
    for building in &region.settlement.buildings {
        let [bx, _, bz] = building.base.0;
        let [w, _, d] = building.size_mm;
        // Simulation boxes use integer half extents. For thin, off-grid boxes
        // cover at least the closest sample so no cardinal step spans a wall.
        let inside = |at: u32, centre: i32, size: u32| {
            let distance = i64::from(at).abs_diff(i64::from(centre));
            distance < u64::from(size / 2 + clearance_mm) || distance * 2 <= u64::from(spacing)
        };
        if inside(x, bx, w) && inside(z, bz, d) {
            return NavCell::Building;
        }
    }
    // Check each steep step at its less shared endpoint (both on ties).
    // Borders only depend on their own line, corners on their own sample.
    let boundary_axes = |j: usize| {
        let edge = |v| usize::from(v == 0 || v == side - 1);
        edge(j % side) + edge(j / side)
    };
    if neighbours(i, side).any(|j| {
        boundary_axes(i) <= boundary_axes(j)
            && region.heights_mm[i].abs_diff(region.heights_mm[j]) > max_rise_mm
    }) {
        NavCell::Slope
    } else {
        NavCell::Walkable
    }
}

impl NavBake {
    /// Bake for the simulation's standing clearance of 450 mm.
    pub fn bake(bundle: &WorldBundle) -> Result<Self, &'static str> {
        Self::bake_with_clearance(bundle, CLEARANCE_MM)
    }

    /// [`Self::bake`] without hashing a region that was already checked.
    pub fn bake_verified(bundle: &VerifiedBundle) -> Result<Self, &'static str> {
        Self::bake_checked(bundle, CLEARANCE_MM)
    }

    /// Keep actors at least `clearance_mm` from building walls, from 1 to
    /// [`MAX_CLEARANCE_MM`]. Water and slope are judged at the samples alone.
    pub fn bake_with_clearance(
        bundle: &WorldBundle,
        clearance_mm: u32,
    ) -> Result<Self, &'static str> {
        if !(1..=MAX_CLEARANCE_MM).contains(&clearance_mm) {
            return Err("Unsupported actor clearance");
        }
        if !WorldBundle::verify(bundle) {
            return Err("Invalid world bundle");
        }
        Self::bake_checked(bundle, clearance_mm)
    }

    fn bake_checked(bundle: &WorldBundle, clearance_mm: u32) -> Result<Self, &'static str> {
        let region = &bundle.region;
        let side = usize::from(region.side);
        let spacing_mm = region.spacing_mm;
        if !valid_grid(side, spacing_mm) {
            return Err("Unsupported navigation grid");
        }
        // Offline walking policy: at most one millimetre up or down per two across.
        let max_slope_mm_per_step = spacing_mm / 2;
        let cells: Vec<_> = (0..side * side)
            .map(|i| classify(region, i, max_slope_mm_per_step, clearance_mm))
            .collect();
        let [
            walkable_count,
            blocked_water_count,
            blocked_slope_count,
            blocked_building_count,
        ] = cell_counts(&cells);
        let mut bake = Self {
            schema: NAV_SCHEMA,
            region_id: region.id,
            region_digest: bundle.blake3.clone(),
            side,
            spacing_mm,
            max_slope_mm_per_step,
            agent_clearance_mm: clearance_mm,
            components: components(&cells, side),
            walkable_count,
            blocked_water_count,
            blocked_slope_count,
            blocked_building_count,
            cells,
            digest: String::new(),
        };
        bake.digest = digest(&bake).map_err(|_| "Cannot hash navigation grid")?;
        Ok(bake)
    }

    pub fn verify(&self) -> Result<(), &'static str> {
        if self.schema != NAV_SCHEMA
            || !valid_grid(self.side, self.spacing_mm)
            || self.max_slope_mm_per_step != self.spacing_mm / 2
            || !(1..=MAX_CLEARANCE_MM).contains(&self.agent_clearance_mm)
            || self.region_digest.len() != 64
            || !self
                .region_digest
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
            || self.cells.len() != self.side * self.side
            || self.components.len() != self.cells.len()
        {
            return Err("Invalid navigation header or dimensions");
        }
        if cell_counts(&self.cells)
            != [
                self.walkable_count,
                self.blocked_water_count,
                self.blocked_slope_count,
                self.blocked_building_count,
            ]
        {
            return Err("Invalid navigation counts");
        }
        if self.components != components(&self.cells, self.side) {
            return Err("Invalid navigation components");
        }
        let mut payload = self.clone();
        payload.digest.clear();
        if digest(&payload).map_err(|_| "Cannot hash navigation grid")? != self.digest {
            return Err("Invalid navigation digest");
        }
        Ok(())
    }

    /// Four-way A* with unit costs and inclusive endpoints. Verify imported grids first.
    pub fn find_path(&self, start: Point, goal: Point) -> Option<Vec<Point>> {
        // The heuristic is consistent, so no cell is expanded twice.
        self.search(start, goal, self.cells.len())
    }

    /// [`Self::find_path`] as region-local [x, z] millimetres, one waypoint per
    /// sample, giving up once `max_expansions` cells have been expanded.
    ///
    /// `None` means a blocked, outside or disconnected endpoint, or a spent
    /// budget. A route of `n` steps needs at least `n` expansions, and
    /// `cells.len()` is always enough. Read ground height from the region.
    pub fn find_path_mm(
        &self,
        start: Point,
        goal: Point,
        max_expansions: usize,
    ) -> Option<Vec<[i32; 2]>> {
        let mm = |steps: usize| {
            let steps = u32::try_from(steps).ok()?;
            i32::try_from(steps.checked_mul(self.spacing_mm)?).ok()
        };
        self.search(start, goal, max_expansions)?
            .into_iter()
            .map(|[x, z]| Some([mm(x)?, mm(z)?]))
            .collect()
    }

    fn search(&self, start: Point, goal: Point, max_expansions: usize) -> Option<Vec<Point>> {
        let side = self.side;
        if !valid_grid(side, self.spacing_mm)
            || self.cells.len() != side * side
            || self.components.len() != self.cells.len()
        {
            return None;
        }
        let index = |[x, z]: Point| (x < side && z < side).then(|| z * side + x);
        let (from, to) = (index(start)?, index(goal)?);
        if self.cells[from] != NavCell::Walkable
            || self.cells[to] != NavCell::Walkable
            || self.components[from] != self.components[to]
        {
            return None;
        }
        let heuristic = |i: usize| (i % side).abs_diff(goal[0]) + (i / side).abs_diff(goal[1]);
        let mut cost = vec![usize::MAX; self.cells.len()];
        let mut parent = vec![0; self.cells.len()];
        let mut open = BinaryHeap::new();
        let mut expansions = 0;
        cost[from] = 0;
        // A row-major index orders ties by (z, x).
        open.push(Reverse((heuristic(from), heuristic(from), from)));
        while let Some(Reverse((f, h, mut i))) = open.pop() {
            if f - h != cost[i] {
                continue;
            }
            if i == to {
                let mut path = vec![goal];
                while i != from {
                    i = parent[i];
                    path.push([i % side, i / side]);
                }
                path.reverse();
                return Some(path);
            }
            if expansions == max_expansions {
                return None;
            }
            expansions += 1;
            for j in neighbours(i, side) {
                let g = cost[i] + 1;
                if self.cells[j] == NavCell::Walkable && g < cost[j] {
                    cost[j] = g;
                    parent[j] = i;
                    let h = heuristic(j);
                    open.push(Reverse((g + h, h, j)));
                }
            }
        }
        None
    }

    /// Sample the plaza (settlement centre in wilderness), +Z door and +X
    /// workplace bench. Never substitute a reachable cell for a blocked target.
    ///
    /// Checks this grid's integrity with [`Self::verify`] and matches `region`
    /// by ID, dimensions and `region_digest`. It does not re-bake the region,
    /// so a re-digested grid with altered cells can pass. For untrusted grids,
    /// compare with a fresh [`Self::bake`].
    pub fn reachability_report(&self, region: &Region) -> Result<ReachabilityReport, &'static str> {
        self.verify()?;
        if region.id != self.region_id
            || usize::from(region.side) != self.side
            || region.spacing_mm != self.spacing_mm
            || digest(region).map_err(|_| "Cannot hash region")? != self.region_digest
        {
            return Err("Navigation grid belongs to another region");
        }
        let side = self.side;
        let sample = |mm: i64| -> Result<usize, &'static str> {
            let spacing = i64::from(self.spacing_mm);
            if !(0..=(side as i64 - 1) * spacing).contains(&mm) {
                return Err("Navigation target outside region");
            }
            Ok(((mm + spacing / 2) / spacing) as usize)
        };
        let town = &region.settlement;
        let [x, _, z] = town.plaza.as_ref().map_or(town.centre, |p| p.centre).0;
        let origin = [sample(x.into())?, sample(z.into())?];
        let id = |[x, z]: Point| self.components[z * side + x];
        let source = id(origin);
        let reachable = |at| source != 0 && id(at) == source;
        let mut buildings = Vec::new();
        for lot in &town.buildings {
            let [x, _, z] = lot.base.0.map(i64::from);
            let [w, _, d] = lot.size_mm;
            let door = [
                sample(x)?,
                sample(z + i64::from(d / 2 + self.agent_clearance_mm))?,
            ];
            let bench = [sample(x + i64::from(w / 2 + BENCH_GAP_MM))?, sample(z)?];
            buildings.push(LotReachability {
                lot: lot.id,
                door,
                door_reachable: reachable(door),
                bench,
                bench_reachable: reachable(bench),
            });
        }
        Ok(ReachabilityReport {
            origin,
            buildings,
            north: (0..side).any(|x| reachable([x, 0])),
            south: (0..side).any(|x| reachable([x, side - 1])),
            east: (0..side).any(|z| reachable([side - 1, z])),
            west: (0..side).any(|z| reachable([0, z])),
        })
    }
}

// Require an interior sample (generated regions use 65 per side), fit Region's
// u16 side and ensure every sample fits in millimetres.
fn valid_grid(side: usize, spacing_mm: u32) -> bool {
    side >= 3
        && u16::try_from(side).is_ok()
        && spacing_mm > 0
        && spacing_mm.checked_mul(side as u32 - 1).is_some()
}
