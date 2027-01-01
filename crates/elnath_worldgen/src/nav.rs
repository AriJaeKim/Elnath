//! Offline, sample-aligned navigation. Coordinates are [x, z], in grid steps.
use elnath_core::{
    LotId, Region, RegionId, VerifiedBundle, WorldBundle, digest,
    serde::{Deserialize, Serialize},
};
use std::{cmp::Reverse, collections::BinaryHeap, ops::Range};

pub const NAV_SCHEMA: u32 = 1;
// Match elnath_sim's obstacle::CLEARANCE_MM (300 mm capsule plus standing room)
// and simulation::BENCH_GAP_MM. Worldgen cannot depend on the simulation.
const CLEARANCE_MM: u32 = 450;
/// One millimetre short of the generator's sample spacing. Navigation only
/// knows about hazards and buildings in the supplied region.
pub const MAX_CLEARANCE_MM: u32 = super::SPACING_MM - 1;
const BENCH_GAP_MM: u32 = 1_000;

type Point = [usize; 2];

/// Reusable A* storage. A score and parent are live only in the generation
/// that stamped their cell. This is derived work space, independent of the bake.
#[derive(Debug, Default)]
pub struct SearchScratch {
    generation: u32,
    stamp: Vec<u32>,
    g_score: Vec<u32>,
    parent: Vec<u32>,
    open: BinaryHeap<Reverse<(u32, u32, u32)>>,
}

impl SearchScratch {
    fn begin(&mut self, side: usize, max_expansions: usize) {
        let cells = side * side;
        self.open.clear();
        if self.stamp.len() != cells || self.generation == u32::MAX {
            self.stamp.clear();
            self.stamp.resize(cells, 0);
            self.g_score.resize(cells, 0);
            self.parent.resize(cells, 0);
            self.generation = 1;
        } else {
            self.generation += 1;
        }
        // The first expansion can add four entries. Every later expansion
        // pops one and adds at most three (its parent already costs less).
        // Stale pops only shrink the heap. Reserve that bound for budgeted
        // routes. For whole-grid queries keep the old linear initial capacity
        // and retain any larger frontier reached during warm-up.
        let capacity = if max_expansions < cells {
            2 * max_expansions + 2
        } else {
            4 * side
        };
        self.open.reserve(capacity);
    }
}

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

/// Contiguous runs of one island's samples along each region edge, as
/// half-open sample ranges in ascending order. North and south run along X,
/// east and west along Z. A corner sample belongs to both of its edges.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BorderRuns {
    pub north: Vec<Range<usize>>,
    pub south: Vec<Range<usize>>,
    pub east: Vec<Range<usize>>,
    pub west: Vec<Range<usize>>,
}

/// A run of shared edge samples that joins one island of each region, as a
/// half-open range in the numbering of [`BorderRuns`]. Made by [`seam`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Portal {
    pub run: Range<usize>,
    /// Island of the first bake's [`NavBake::components`].
    pub a: u32,
    /// Island of the second bake's.
    pub b: u32,
}

#[derive(Clone, Copy)]
enum Edge {
    North,
    South,
    East,
    West,
}

impl Edge {
    /// Cell indices along this edge, in the order [`BorderRuns`] numbers them.
    fn cells(self, side: usize) -> impl Iterator<Item = usize> {
        let (first, step) = match self {
            Self::North => (0, 1),
            Self::South => (side * (side - 1), 1),
            Self::East => (side - 1, side),
            Self::West => (0, side),
        };
        (0..side).map(move |i| first + i * step)
    }

    fn runs(self, borders: BorderRuns) -> Vec<Range<usize>> {
        match self {
            Self::North => borders.north,
            Self::South => borders.south,
            Self::East => borders.east,
            Self::West => borders.west,
        }
    }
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
    /// The border samples reachable from `origin`.
    pub borders: BorderRuns,
}

pub(super) fn neighbours(i: usize, side: usize) -> impl Iterator<Item = usize> {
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

/// Island IDs and `[walkable, water, slope, building]` counts from one
/// row-major pass. The flood fill visits only walkable samples.
fn label(cells: &[NavCell], side: usize) -> (Vec<u32>, [usize; 4]) {
    let mut ids = vec![0; cells.len()];
    let mut counts = [0; 4];
    let mut next = 0;
    let mut stack = Vec::new();
    for (i, &cell) in cells.iter().enumerate() {
        let index = match cell {
            NavCell::Walkable => 0,
            NavCell::Water => 1,
            NavCell::Slope => 2,
            NavCell::Building => 3,
        };
        counts[index] += 1;
        if cell != NavCell::Walkable || ids[i] != 0 {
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
    (ids, counts)
}

/// Expand terrain before placing buildings so a wall cannot hide a steep step.
fn classify(region: &Region, max_rise_mm: u32, clearance_mm: u32, schema: u32) -> Vec<NavCell> {
    let side = usize::from(region.side);
    let mut cells = vec![NavCell::Walkable; side * side];
    mark_slopes(&mut cells, &region.heights_mm, side, max_rise_mm);
    for (cell, water) in cells.iter_mut().zip(&region.water_mm) {
        if water.is_some() {
            *cell = NavCell::Water;
        }
    }
    if schema == NavBake::TERRAIN_CLEARANCE_SCHEMA {
        let radius = clearance_mm.div_ceil(region.spacing_mm) as usize;
        expand_terrain(&mut cells, side, radius);
    }
    for building in &region.settlement.buildings {
        let [bx, _, bz] = building.base.0;
        let [w, _, d] = building.size_mm;
        let covered = |centre, size| covered(centre, size, clearance_mm, side, region.spacing_mm);
        let columns = covered(bx, w);
        for z in covered(bz, d) {
            for cell in &mut cells[z * side..][columns.clone()] {
                if *cell != NavCell::Water {
                    *cell = NavCell::Building;
                }
            }
        }
    }
    cells
}

/// A square margin covers the actor disc, including corners between samples.
/// Slide along rows then columns in linear time, even on fine custom grids.
/// Read ahead before writing so newly blocked samples never seed another ring.
fn expand_terrain(cells: &mut [NavCell], side: usize, radius: usize) {
    for (line_stride, step) in [(side, 1), (1, side)] {
        for line in 0..side {
            let at = |i: usize| line * line_stride + i * step;
            let (mut water_end, mut slope_end) = (0, 0);
            let mut next = 0;
            for i in 0..side {
                while next < side.min(i + radius + 1) {
                    match cells[at(next)] {
                        NavCell::Water => water_end = next + radius + 1,
                        NavCell::Slope => slope_end = next + radius + 1,
                        _ => {}
                    }
                    next += 1;
                }
                cells[at(i)] = if i < water_end {
                    NavCell::Water
                } else if i < slope_end {
                    NavCell::Slope
                } else {
                    NavCell::Walkable
                };
            }
        }
    }
}

/// Mark each steep step at its less shared endpoint (both on ties).
/// Borders only depend on their own line, corners on their own sample.
pub(super) fn mark_slopes(
    cells: &mut [NavCell],
    heights_mm: &[i32],
    side: usize,
    max_rise_mm: u32,
) {
    let boundary_axes = |i: usize| {
        let edge = |v| usize::from(v == 0 || v == side - 1);
        edge(i % side) + edge(i / side)
    };
    let mut step = |i: usize, j: usize| {
        if heights_mm[i].abs_diff(heights_mm[j]) > max_rise_mm {
            let (at_i, at_j) = (boundary_axes(i), boundary_axes(j));
            if at_i <= at_j {
                cells[i] = NavCell::Slope;
            }
            if at_j <= at_i {
                cells[j] = NavCell::Slope;
            }
        }
    };
    for z in 0..side {
        let row = z * side;
        for i in row..row + side - 1 {
            step(i, i + 1);
        }
        if z + 1 < side {
            for i in row..row + side {
                step(i, i + side);
            }
        }
    }
}

/// Samples along one axis that a building blocks: those nearer than the
/// clearance to its wall. Simulation boxes use integer half extents. For thin,
/// off-grid boxes cover at least the closest sample so no cardinal step spans
/// a wall.
fn covered(
    centre_mm: i32,
    size_mm: u32,
    clearance_mm: u32,
    side: usize,
    spacing_mm: u32,
) -> Range<usize> {
    let spacing = i64::from(spacing_mm);
    // The furthest blocked distance. Clearance is at least one millimetre.
    let reach = i64::from(size_mm / 2 + clearance_mm - 1).max(spacing / 2);
    let centre = i64::from(centre_mm);
    let clamp = |sample: i64| sample.clamp(0, side as i64) as usize;
    let start = clamp((centre - reach + spacing - 1).div_euclid(spacing));
    let end = clamp((centre + reach).div_euclid(spacing) + 1);
    start..end
}

impl NavBake {
    /// Wide bakes with water and steep-ground margins. Schema 1 remains
    /// the replay-compatible policy for every legacy clearance.
    pub const TERRAIN_CLEARANCE_SCHEMA: u32 = 2;

    /// Bake for the simulation's standing clearance of 450 mm.
    pub fn bake(bundle: &WorldBundle) -> Result<Self, &'static str> {
        Self::bake_with_clearance(bundle, CLEARANCE_MM)
    }

    /// [`Self::bake`] without hashing a region that was already checked.
    pub fn bake_verified(bundle: &VerifiedBundle) -> Result<Self, &'static str> {
        Self::bake_checked(bundle, CLEARANCE_MM, NAV_SCHEMA)
    }

    /// Keep actors at least `clearance_mm` from building walls, from 1 to
    /// [`MAX_CLEARANCE_MM`]. Water and slope are judged at the samples alone.
    /// For wide actors use [`Self::bake_with_terrain_clearance`].
    pub fn bake_with_clearance(
        bundle: &WorldBundle,
        clearance_mm: u32,
    ) -> Result<Self, &'static str> {
        Self::bake_policy(bundle, clearance_mm, NAV_SCHEMA)
    }

    /// As [`Self::bake_with_clearance`], but above 450 mm also keep a margin
    /// around wet and steep samples. Round out to whole steps on both axes:
    /// even a partial step can overlap terrain between samples. Margins stop
    /// at the region boundary. No neighbouring region is inspected.
    /// Both path queries use the resulting cells and connected components.
    pub fn bake_with_terrain_clearance(
        bundle: &WorldBundle,
        clearance_mm: u32,
    ) -> Result<Self, &'static str> {
        if clearance_mm <= CLEARANCE_MM {
            return Self::bake_with_clearance(bundle, clearance_mm);
        }
        Self::bake_policy(bundle, clearance_mm, Self::TERRAIN_CLEARANCE_SCHEMA)
    }

    fn bake_policy(
        bundle: &WorldBundle,
        clearance_mm: u32,
        schema: u32,
    ) -> Result<Self, &'static str> {
        if !(1..=MAX_CLEARANCE_MM).contains(&clearance_mm) {
            return Err("Unsupported actor clearance");
        }
        if !WorldBundle::verify(bundle) {
            return Err("Invalid world bundle");
        }
        Self::bake_checked(bundle, clearance_mm, schema)
    }

    fn bake_checked(
        bundle: &WorldBundle,
        clearance_mm: u32,
        schema: u32,
    ) -> Result<Self, &'static str> {
        let region = &bundle.region;
        let side = usize::from(region.side);
        let spacing_mm = region.spacing_mm;
        if !valid_grid(side, spacing_mm) {
            return Err("Unsupported navigation grid");
        }
        // Offline walking policy: at most one millimetre up or down per two across.
        let max_slope_mm_per_step = spacing_mm / 2;
        let cells = classify(region, max_slope_mm_per_step, clearance_mm, schema);
        let (
            components,
            [
                walkable_count,
                blocked_water_count,
                blocked_slope_count,
                blocked_building_count,
            ],
        ) = label(&cells, side);
        let mut bake = Self {
            schema,
            region_id: region.id,
            region_digest: bundle.blake3.clone(),
            side,
            spacing_mm,
            max_slope_mm_per_step,
            agent_clearance_mm: clearance_mm,
            components,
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

    fn valid_policy(&self) -> bool {
        (1..=MAX_CLEARANCE_MM).contains(&self.agent_clearance_mm)
            && (self.schema == NAV_SCHEMA
                || (self.schema == Self::TERRAIN_CLEARANCE_SCHEMA
                    && self.agent_clearance_mm > CLEARANCE_MM))
    }

    /// Whether the stored counts and islands are those of the stored cells.
    fn verify_labels(&self) -> Result<(), &'static str> {
        let (components, counts) = label(&self.cells, self.side);
        if counts
            != [
                self.walkable_count,
                self.blocked_water_count,
                self.blocked_slope_count,
                self.blocked_building_count,
            ]
        {
            return Err("Invalid navigation counts");
        }
        if self.components != components {
            return Err("Invalid navigation components");
        }
        Ok(())
    }

    pub fn verify(&self) -> Result<(), &'static str> {
        if !self.valid_policy()
            || !valid_grid(self.side, self.spacing_mm)
            || self.max_slope_mm_per_step != self.spacing_mm / 2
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
        self.verify_labels()?;
        let mut payload = self.clone();
        payload.digest.clear();
        if digest(&payload).map_err(|_| "Cannot hash navigation grid")? != self.digest {
            return Err("Invalid navigation digest");
        }
        Ok(())
    }

    /// Checks that this navigation bake matches `region` at `clearance_mm`
    /// (schema, dimensions, clearance, classified cells, counts and components)
    /// without recomputing the JSON/BLAKE3 digest.
    pub(crate) fn matches_region(&self, region: &Region, clearance_mm: u32) -> bool {
        self.matches_cells(region, clearance_mm) && self.verify_labels().is_ok()
    }

    /// [`Self::matches_region`] without the counts and components, for callers
    /// whose [`Self::verify`] already checked them against these cells.
    pub(crate) fn matches_cells(&self, region: &Region, clearance_mm: u32) -> bool {
        let side = usize::from(region.side);
        self.valid_policy()
            && self.region_id == region.id
            && valid_grid(side, region.spacing_mm)
            && self.side == side
            && self.spacing_mm == region.spacing_mm
            && self.max_slope_mm_per_step == region.spacing_mm / 2
            && self.agent_clearance_mm == clearance_mm
            && self.cells.len() == side * side
            && self.components.len() == side * side
            && self.cells
                == classify(
                    region,
                    self.max_slope_mm_per_step,
                    clearance_mm,
                    self.schema,
                )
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
        self.find_path_mm_with(start, goal, max_expansions, &mut SearchScratch::default())
    }

    /// Like [`Self::find_path_mm`], reusing search storage across routes.
    pub fn find_path_mm_with(
        &self,
        start: Point,
        goal: Point,
        max_expansions: usize,
        scratch: &mut SearchScratch,
    ) -> Option<Vec<[i32; 2]>> {
        let mut path = Vec::new();
        self.find_path_mm_into(start, goal, max_expansions, scratch, &mut path)
            .then_some(path)
    }

    /// Like [`Self::find_path_mm`], reusing both search and waypoint storage.
    /// Replaces `out` on success and leaves it empty on failure.
    pub fn find_path_mm_into(
        &self,
        start: Point,
        goal: Point,
        max_expansions: usize,
        scratch: &mut SearchScratch,
        out: &mut Vec<[i32; 2]>,
    ) -> bool {
        let mm = |steps: usize| {
            let steps = u32::try_from(steps).ok()?;
            i32::try_from(steps.checked_mul(self.spacing_mm)?).ok()
        };
        self.search_mapped(start, goal, max_expansions, scratch, out, |[x, z]| {
            Some([mm(x)?, mm(z)?])
        })
        .is_some()
    }

    /// Like [`Self::find_path`], with an explicit expansion budget.
    pub fn search(&self, start: Point, goal: Point, max_expansions: usize) -> Option<Vec<Point>> {
        self.search_with(start, goal, max_expansions, &mut SearchScratch::default())
    }

    /// Like [`Self::search`], reusing storage even across different bakes.
    pub fn search_with(
        &self,
        start: Point,
        goal: Point,
        max_expansions: usize,
        scratch: &mut SearchScratch,
    ) -> Option<Vec<Point>> {
        let mut path = Vec::new();
        self.search_mapped(start, goal, max_expansions, scratch, &mut path, Some)?;
        Some(path)
    }

    // Reconstruct directly in the caller's units and storage.
    fn search_mapped<T>(
        &self,
        start: Point,
        goal: Point,
        max_expansions: usize,
        scratch: &mut SearchScratch,
        path: &mut Vec<T>,
        waypoint: impl Fn(Point) -> Option<T>,
    ) -> Option<()> {
        path.clear();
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
        // Even g + h fits u32: at most side² - 1 steps plus 2 * (side - 1)
        // Manhattan distance, and `valid_grid` bounds side by u16::MAX.
        let heuristic =
            |i: usize| ((i % side).abs_diff(goal[0]) + (i / side).abs_diff(goal[1])) as u32;
        scratch.begin(side, max_expansions);
        let SearchScratch {
            generation,
            stamp,
            g_score,
            parent,
            open,
        } = scratch;
        let generation = *generation;
        let mut expansions = 0;
        stamp[from] = generation;
        g_score[from] = 0;
        // A row-major index orders ties by (z, x).
        let h = heuristic(from);
        open.push(Reverse((h, h, from as u32)));
        while let Some(Reverse((f, h, index))) = open.pop() {
            let mut i = index as usize;
            if f - h != g_score[i] {
                continue;
            }
            if i == to {
                path.reserve_exact(f as usize + 1);
                loop {
                    let Some(point) = waypoint([i % side, i / side]) else {
                        path.clear();
                        return None;
                    };
                    path.push(point);
                    if i == from {
                        break;
                    }
                    i = parent[i] as usize;
                }
                path.reverse();
                return Some(());
            }
            if expansions == max_expansions {
                return None;
            }
            expansions += 1;
            let g = g_score[i] + 1;
            for j in neighbours(i, side) {
                if self.cells[j] == NavCell::Walkable && (stamp[j] != generation || g < g_score[j])
                {
                    stamp[j] = generation;
                    g_score[j] = g;
                    parent[j] = index;
                    let h = heuristic(j);
                    open.push(Reverse((g + h, h, j as u32)));
                }
            }
        }
        None
    }

    /// The border runs of one island of [`Self::components`]. Island zero, the
    /// obstacles, has none, and neither does a grid of the wrong size. Verify
    /// imported grids first.
    pub fn border_runs(&self, component: u32) -> BorderRuns {
        let side = self.side;
        if component == 0
            || !valid_grid(side, self.spacing_mm)
            || self.components.len() != side * side
        {
            return BorderRuns::default();
        }
        let runs = |edge: Edge| {
            let mut runs: Vec<Range<usize>> = Vec::new();
            for (i, cell) in edge.cells(side).enumerate() {
                if self.components[cell] != component {
                    continue;
                }
                match runs.last_mut() {
                    Some(run) if run.end == i => run.end = i + 1,
                    _ => runs.push(i..i + 1),
                }
            }
            runs
        };
        BorderRuns {
            north: runs(Edge::North),
            south: runs(Edge::South),
            east: runs(Edge::East),
            west: runs(Edge::West),
        }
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
        let borders = self.border_runs(source);
        Ok(ReachabilityReport {
            origin,
            buildings,
            north: !borders.north.is_empty(),
            south: !borders.south.is_empty(),
            east: !borders.east.is_empty(),
            west: !borders.west.is_empty(),
            borders,
        })
    }
}

impl NavBake {
    /// Exact integer min-cut between two samples, by the Ford-Fulkerson (1956)
    /// max-flow min-cut theorem with Edmonds-Karp augmentation.
    ///
    /// Every walkable sample other than `from`, `to` and `gated` is a removable
    /// crossing, split into an in/out pair joined by an arc of capacity 1. All
    /// other arcs have capacity 2. So a result below 2 means that the route is
    /// missing (0) or that losing one crossing cuts it (1). Larger values only
    /// count augmenting units under those capacities, not disjoint routes.
    ///
    /// `None` for equal or outside endpoints or a grid of the wrong size.
    /// Reads `cells` only. Verify imported grids first.
    pub fn approach_min_cut(&self, from: Point, to: Point, gated: &[Point]) -> Option<u32> {
        let side = self.side;
        if !valid_grid(side, self.spacing_mm) || self.cells.len() != side * side || from == to {
            return None;
        }
        let index = |[x, z]: Point| (x < side && z < side).then(|| z * side + x);
        let (from, to) = (index(from)?, index(to)?);
        let walkable = |i: usize| self.cells[i] == NavCell::Walkable;
        if !walkable(from) || !walkable(to) {
            return Some(0);
        }
        let mut capacity = vec![1u8; side * side];
        for i in gated.iter().filter_map(|&at| index(at)) {
            capacity[i] = 2;
        }

        // Node 2i enters sample i and 2i + 1 leaves it.
        let (source, sink) = (2 * from + 1, 2 * to);
        let mut through = vec![0u8; side * side];
        // Flow on the arc from i_out to j_in, by the direction from i to j. The
        // arc from j_out to i_in is a separate one, so the two never net out.
        let mut across = vec![[0u8; 4]; side * side];
        let direction = |i: usize, j: usize| {
            if j + side == i {
                0
            } else if j + 1 == i {
                1
            } else if j == i + 1 {
                2
            } else {
                3
            }
        };
        let mut parent = vec![usize::MAX; 2 * side * side];
        let mut queue = Vec::with_capacity(parent.len());
        let mut flow = 0;
        loop {
            parent.fill(usize::MAX);
            parent[source] = source;
            queue.clear();
            queue.push(source);
            let mut head = 0;
            while head < queue.len() && parent[sink] == usize::MAX {
                let node = queue[head];
                head += 1;
                let (i, leaving) = (node / 2, node % 2 == 1);
                let mut visit = |next: usize| {
                    if parent[next] == usize::MAX {
                        parent[next] = node;
                        queue.push(next);
                    }
                };
                // The sample's own arc, forwards or as its residual.
                if !leaving && through[i] < capacity[i] {
                    visit(node + 1);
                } else if leaving && through[i] > 0 {
                    visit(node - 1);
                }
                for j in neighbours(i, side).filter(|&j| walkable(j)) {
                    if leaving && across[i][direction(i, j)] < 2 {
                        visit(2 * j);
                    } else if !leaving && across[j][direction(j, i)] > 0 {
                        // Cancel flow that arrived from `j`.
                        visit(2 * j + 1);
                    }
                }
            }
            if parent[sink] == usize::MAX {
                return Some(flow);
            }
            let mut node = sink;
            while node != source {
                let before = parent[node];
                let (i, j) = (before / 2, node / 2);
                if i == j {
                    if node % 2 == 1 {
                        through[i] += 1;
                    } else {
                        through[i] -= 1;
                    }
                } else if before % 2 == 1 {
                    across[i][direction(i, j)] += 1;
                } else {
                    across[j][direction(j, i)] -= 1;
                }
                node = before;
            }
            flow += 1;
        }
    }
}

/// Where an actor can walk between two regions that share an edge. Portals are
/// in ascending order and each is as long as its pair of islands allows. A
/// sample blocked on either side is closed. `seam(b, a)` gives the same runs
/// with the islands swapped.
///
/// It is an error if the bakes differ in seed, grid or walking policy, or if
/// the regions are not north, south, east or west of each other. Regions that
/// only share a corner have no seam. Standing bakes ([`NAV_SCHEMA`]) record
/// water exactly, so they must also agree on which shared samples are wet.
///
/// A bake holds no heights, so a caller that needs equal ground on both sides
/// must compare the regions. Verify imported grids first. This describes
/// walking routes only and does not decide whether the simulation lets an
/// actor cross.
pub fn seam(a: &NavBake, b: &NavBake) -> Result<Vec<Portal>, &'static str> {
    for nav in [a, b] {
        if !valid_grid(nav.side, nav.spacing_mm)
            || nav.cells.len() != nav.side * nav.side
            || nav.components.len() != nav.cells.len()
        {
            return Err("Invalid navigation header or dimensions");
        }
    }
    if a.region_id.seed != b.region_id.seed {
        return Err("Regions are from different worlds");
    }
    let policy = |nav: &NavBake| {
        (
            nav.schema,
            nav.side,
            nav.spacing_mm,
            nav.max_slope_mm_per_step,
            nav.agent_clearance_mm,
        )
    };
    if policy(a) != policy(b) {
        return Err("Navigation grids or policies differ");
    }
    // Distant regions can be further apart than an i32 holds.
    let offset = (
        b.region_id.x.checked_sub(a.region_id.x),
        b.region_id.z.checked_sub(a.region_id.z),
    );
    let (edge_a, edge_b) = match offset {
        (Some(0), Some(-1)) => (Edge::North, Edge::South),
        (Some(0), Some(1)) => (Edge::South, Edge::North),
        (Some(1), Some(0)) => (Edge::East, Edge::West),
        (Some(-1), Some(0)) => (Edge::West, Edge::East),
        _ => return Err("Regions do not share an edge"),
    };
    let side = a.side;
    // Terrain margins stop at the region boundary, so they may differ there.
    if a.schema == NAV_SCHEMA
        && edge_a
            .cells(side)
            .zip(edge_b.cells(side))
            .any(|(i, j)| (a.cells[i] == NavCell::Water) != (b.cells[j] == NavCell::Water))
    {
        return Err("Shared edge water differs");
    }

    let islands = |nav: &NavBake, edge: Edge| {
        let mut ids: Vec<u32> = edge.cells(side).map(|i| nav.components[i]).collect();
        ids.sort_unstable();
        ids.dedup();
        let mut runs: Vec<(Range<usize>, u32)> = Vec::new();
        for id in ids {
            let borders = nav.border_runs(id);
            runs.extend(edge.runs(borders).into_iter().map(|run| (run, id)));
        }
        runs.sort_unstable_by_key(|(run, _)| run.start);
        runs
    };
    let (runs_a, runs_b) = (islands(a, edge_a), islands(b, edge_b));
    let mut portals = Vec::new();
    let (mut i, mut j) = (0, 0);
    while let (Some((run_a, id_a)), Some((run_b, id_b))) = (runs_a.get(i), runs_b.get(j)) {
        let run = run_a.start.max(run_b.start)..run_a.end.min(run_b.end);
        if !run.is_empty() {
            portals.push(Portal {
                run,
                a: *id_a,
                b: *id_b,
            });
        }
        if run_a.end < run_b.end {
            i += 1;
        } else {
            j += 1;
        }
    }
    Ok(portals)
}

// Require an interior sample (generated regions use 65 per side), fit Region's
// u16 side and ensure every sample fits in millimetres.
fn valid_grid(side: usize, spacing_mm: u32) -> bool {
    side >= 3
        && u16::try_from(side).is_ok()
        && spacing_mm > 0
        && spacing_mm.checked_mul(side as u32 - 1).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn open_grid() -> NavBake {
        let bundle = crate::generate(RegionId {
            seed: 42,
            x: 0,
            z: 0,
        })
        .unwrap();
        let mut nav = NavBake::bake(&bundle).unwrap();
        nav.cells.fill(NavCell::Walkable);
        nav.components.fill(1);
        nav
    }

    /// The previous two traversals: count, then flood fill.
    fn two_pass_labels(cells: &[NavCell], side: usize) -> (Vec<u32>, [usize; 4]) {
        let counts = [
            NavCell::Walkable,
            NavCell::Water,
            NavCell::Slope,
            NavCell::Building,
        ]
        .map(|kind| cells.iter().filter(|&&cell| cell == kind).count());
        let mut ids = vec![0; cells.len()];
        let mut next = 0;
        for i in 0..cells.len() {
            if cells[i] != NavCell::Walkable || ids[i] != 0 {
                continue;
            }
            next += 1;
            ids[i] = next;
            let mut stack = vec![i];
            while let Some(at) = stack.pop() {
                for j in neighbours(at, side) {
                    if cells[j] == NavCell::Walkable && ids[j] == 0 {
                        ids[j] = next;
                        stack.push(j);
                    }
                }
            }
        }
        (ids, counts)
    }

    #[test]
    fn single_pass_labels_match_two_passes_over_seeds_and_grids() {
        for seed in 0..16 {
            let bundle = crate::generate(RegionId { seed, x: 0, z: 0 }).unwrap();
            let nav = NavBake::bake(&bundle).unwrap();
            let expected = two_pass_labels(&nav.cells, nav.side);
            assert_eq!(label(&nav.cells, nav.side), expected, "seed {seed}");
            assert_eq!(nav.components, expected.0, "seed {seed}");
        }
        // Scrambled grids reach many small islands and all four cell kinds.
        let mut state = 0x9e37_79b9_u32;
        for side in [3, 4, 7, 16, 65] {
            for _ in 0..32 {
                let cells: Vec<_> = (0..side * side)
                    .map(|_| {
                        state ^= state << 13;
                        state ^= state >> 17;
                        state ^= state << 5;
                        match state % 6 {
                            0 => NavCell::Water,
                            1 => NavCell::Slope,
                            2 => NavCell::Building,
                            _ => NavCell::Walkable,
                        }
                    })
                    .collect();
                assert_eq!(label(&cells, side), two_pass_labels(&cells, side));
            }
        }
    }

    #[test]
    fn border_runs_split_at_blocked_samples_and_other_islands() {
        let mut nav = open_grid();
        let side = 5;
        nav.side = side;
        // North is split, south is blocked, and the east run belongs to island 2.
        nav.components = [
            [1, 1, 0, 1, 1],
            [1, 0, 0, 0, 0],
            [0, 0, 0, 0, 2],
            [1, 0, 0, 0, 2],
            [0, 0, 0, 0, 0],
        ]
        .concat();
        let one = nav.border_runs(1);
        assert_eq!(one.north, [0..2, 3..5]);
        assert_eq!(one.south, []);
        assert_eq!(one.east, vec![0..1; 1]);
        assert_eq!(one.west, [0..2, 3..4]);
        let two = nav.border_runs(2);
        assert_eq!(two.east, std::iter::once(2..4).collect::<Vec<_>>());
        assert!(two.north.is_empty() && two.south.is_empty() && two.west.is_empty());
        assert_eq!(nav.border_runs(0), BorderRuns::default());
        assert_eq!(nav.border_runs(3), BorderRuns::default());
        nav.components.pop();
        assert_eq!(nav.border_runs(1), BorderRuns::default());
        nav.components = vec![1; side * side];
        let whole: Vec<_> = std::iter::once(0..side).collect();
        let all = nav.border_runs(1);
        assert_eq!(
            [all.north, all.south, all.east, all.west],
            [whole.clone(), whole.clone(), whole.clone(), whole]
        );
    }

    #[test]
    fn reported_border_runs_match_a_sample_scan_of_generated_regions() {
        for seed in 0..8 {
            let bundle = crate::generate(RegionId { seed, x: 0, z: 0 }).unwrap();
            let nav = NavBake::bake(&bundle).unwrap();
            let report = nav.reachability_report(&bundle.region).unwrap();
            let side = nav.side;
            let source = nav.components[report.origin[1] * side + report.origin[0]];
            let at = |x: usize, z: usize| nav.components[z * side + x];
            let row = |z| (0..side).map(|x| at(x, z)).collect::<Vec<_>>();
            let column = |x| (0..side).map(|z| at(x, z)).collect::<Vec<_>>();
            let b = &report.borders;
            let edges = [
                (&b.north, report.north, row(0)),
                (&b.south, report.south, row(side - 1)),
                (&b.east, report.east, column(side - 1)),
                (&b.west, report.west, column(0)),
            ];
            for (runs, open, ids) in edges {
                let expected: Vec<_> = (0..side)
                    .filter(|&i| source != 0 && ids[i] == source)
                    .collect();
                let listed: Vec<_> = runs.iter().cloned().flatten().collect();
                assert_eq!(listed, expected, "seed {seed}");
                assert!(runs.windows(2).all(|pair| pair[0].end < pair[1].start));
                assert_eq!(open, !expected.is_empty());
            }
        }
    }

    fn connected(nav: &NavBake, from: Point, to: Point, removed: Option<usize>) -> bool {
        let side = nav.side;
        let index = |[x, z]: Point| z * side + x;
        let open = |i| nav.cells[i] == NavCell::Walkable && removed != Some(i);
        if !open(index(from)) || !open(index(to)) {
            return false;
        }
        let mut seen = vec![false; nav.cells.len()];
        seen[index(from)] = true;
        let mut stack = vec![index(from)];
        while let Some(at) = stack.pop() {
            for j in neighbours(at, side) {
                if open(j) && !seen[j] {
                    seen[j] = true;
                    stack.push(j);
                }
            }
        }
        seen[index(to)]
    }

    #[test]
    fn min_cut_below_two_matches_single_removal_on_scrambled_grids() {
        let mut nav = open_grid();
        let side = 7;
        nav.side = side;
        let mut state = 0x9e37_79b9_u32;
        let mut seen = [0usize; 3];
        for grid in 0..200 {
            nav.cells = (0..side * side)
                .map(|_| {
                    state ^= state << 13;
                    state ^= state >> 17;
                    state ^= state << 5;
                    if state % 10 < 3 {
                        NavCell::Water
                    } else {
                        NavCell::Walkable
                    }
                })
                .collect();
            // Odd grids gate every third sample of one column.
            let gated: Vec<Point> = (0..side)
                .filter(|z| grid % 2 == 1 && z % 3 == 0)
                .map(|z| [3, z])
                .collect();
            for (from, to) in [([0, 0], [6, 6]), ([0, 3], [4, 3]), ([2, 1], [3, 1])] {
                let cut = nav.approach_min_cut(from, to, &gated).unwrap();
                let reachable = connected(&nav, from, to, None);
                let single = (0..side * side).any(|i| {
                    let at = [i % side, i / side];
                    at != from
                        && at != to
                        && !gated.contains(&at)
                        && !connected(&nav, from, to, Some(i))
                });
                assert_eq!(cut == 0, !reachable, "grid {grid} {from:?} {to:?}");
                assert_eq!(cut < 2, !reachable || single, "grid {grid} {from:?} {to:?}");
                seen[cut.min(2) as usize] += 1;
            }
        }
        assert!(seen.iter().all(|&count| count > 20), "{seen:?}");
    }

    #[test]
    fn min_cut_values_and_invalid_queries() {
        let mut nav = open_grid();
        nav.side = 5;
        nav.cells = vec![NavCell::Walkable; 25];
        // Each corner has two neighbours, both crossings of capacity 1. Gate
        // all four and the three samples on the next diagonal bound the flow.
        assert_eq!(nav.approach_min_cut([0, 0], [4, 4], &[]), Some(2));
        let beside = [[1, 0], [0, 1], [3, 4], [4, 3]];
        assert_eq!(nav.approach_min_cut([0, 0], [4, 4], &beside), Some(3));
        // A wall with one ford, then the same ford gated.
        for z in [0, 1, 3, 4] {
            nav.cells[z * 5 + 2] = NavCell::Water;
        }
        assert_eq!(nav.approach_min_cut([0, 2], [4, 2], &[[2, 2]]), Some(1));
        let gated = [[1, 2], [2, 2], [3, 2]];
        assert_eq!(nav.approach_min_cut([0, 2], [4, 2], &gated), Some(2));
        assert_eq!(nav.approach_min_cut([0, 2], [2, 0], &[]), Some(0));
        assert_eq!(nav.approach_min_cut([0, 2], [0, 2], &[]), None);
        assert_eq!(nav.approach_min_cut([0, 2], [5, 2], &[]), None);
        nav.cells.pop();
        assert_eq!(nav.approach_min_cut([0, 2], [4, 2], &[]), None);
    }

    #[test]
    fn min_cut_keeps_both_arcs_between_two_samples_across_three_paths() {
        let side = 6;
        let grid = |rows: [&str; 6]| {
            let mut nav = open_grid();
            nav.side = side;
            nav.cells = rows
                .concat()
                .bytes()
                .map(|at| match at {
                    b'#' => NavCell::Water,
                    _ => NavCell::Walkable,
                })
                .collect();
            nav
        };
        // In both grids an augmenting path runs against flow already going the
        // other way between two samples. Each value matches an independent
        // max-flow. Netting the two arcs into one gives 2 on the gated grid.
        let nav = grid(["######", "######", "......", ".#.#..", "......", "###..."]);
        let gated = [
            [2, 2],
            [3, 2],
            [4, 2],
            [0, 3],
            [0, 4],
            [1, 4],
            [2, 4],
            [4, 5],
        ];
        assert_eq!(nav.approach_min_cut([3, 5], [0, 2], &gated), Some(3));
        let nav = grid(["#.....", "..#...", ".#....", "...#..", "#.#...", "......"]);
        assert_eq!(nav.approach_min_cut([3, 0], [3, 5], &[]), Some(3));
    }

    #[test]
    fn millimetre_overflow_clears_a_partially_reconstructed_path() {
        let mut nav = open_grid();
        let last = nav.side - 1;
        nav.spacing_mm = i32::MAX as u32 / last as u32 + 1;
        let mut scratch = SearchScratch::default();
        let mut path = Vec::new();
        // The goal fits, but the preceding sample exceeds i32::MAX.
        assert!(!nav.find_path_mm_into([last, 0], [last - 1, 0], 1, &mut scratch, &mut path));
        assert!(path.is_empty());
    }

    #[test]
    fn generation_wrap_cannot_revive_an_old_score_or_frontier() {
        let nav = open_grid();
        let mut scratch = SearchScratch::default();
        let route = |a, b, scratch: &mut SearchScratch| {
            nav.search_with([a, 0], [b, 0], 1, scratch).unwrap()
        };
        route(0, 1, &mut scratch);
        assert!(!scratch.open.is_empty());
        assert_eq!(scratch.generation, 1);
        assert_eq!(scratch.stamp[nav.side], 1);
        scratch.generation = u32::MAX;
        // The old start has score zero and cannot be relaxed if its stamp survived.
        assert_eq!(route(1, 0, &mut scratch), [[1, 0], [0, 0]]);
        assert_eq!(scratch.generation, 1);
        assert_eq!(scratch.stamp[nav.side], 0);
        assert_eq!(scratch.open.len(), 2);
        route(3, 4, &mut scratch);
        assert_eq!(scratch.generation, 2);
        assert_eq!(scratch.stamp[0], 1);
        assert_eq!(scratch.g_score[0], 1);
        assert_eq!(scratch.parent[0], 1);
    }

    #[test]
    fn resizing_resets_even_the_retained_prefix_of_the_grid() {
        let mut nav = open_grid();
        let mut scratch = SearchScratch::default();
        for side in [5, 3, 7] {
            let cells = side * side;
            nav.side = side;
            nav.cells.resize(cells, NavCell::Walkable);
            nav.components.resize(cells, 1);
            let goal = [side - 1; 2];
            assert_eq!(
                nav.search_with(goal, goal, 0, &mut scratch),
                Some(vec![goal])
            );
            assert_eq!(scratch.generation, 1);
            assert_eq!(scratch.stamp.len(), cells);
            assert!(scratch.stamp[..cells - 1].iter().all(|&stamp| stamp == 0));
            assert_eq!(
                nav.search_with(goal, [0, 0], cells, &mut scratch),
                nav.find_path(goal, [0, 0])
            );
            assert_eq!(scratch.generation, 2);
        }
    }
}
