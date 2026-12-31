//! Authored landmark slope, clearance, dry-spawn and nav-mesh connectivity
//! validators and solvers.
//!
//! Validation runs directly over any [`WorldBundle`] + [`NavBake`] without
//! mutating pinned v2 digests. [`solve_dry_spawn`] guarantees a dry, walkable
//! spawn anchor even in flooded wilderness regions, and
//! [`solve_landmark_constraints`] repairs synthetic or rough regions in place
//! so plazas, cottages, forges and road approaches satisfy every authored bound.
use super::{
    WATER_MM,
    biome::{BiomeKind, BiomeProfile, LANDMARK_AGENT_CLEARANCE_MM, WALKABLE_SLOPE_MM_PER_STEP},
    nav::{MAX_CLEARANCE_MM, NavBake, NavCell, neighbours},
};
use elnath_core::{
    Building, BuildingKind, LotId, Paving, PositionMm, REGION_GENERATOR, REGION_SCHEMA, Region,
    RegionId, VerifiedBundle, WorldBundle,
    serde::{Deserialize, Serialize},
};

/// Minimum dry clearance above [`WATER_MM`] required for settled landmarks.
pub const DEFAULT_MIN_DRY_CLEARANCE_MM: i32 = 500;
/// Maximum allowed height step across plaza, cottage and forge footprints.
pub const DEFAULT_MAX_LANDMARK_SLOPE_MM: u32 = 250;
/// Maximum allowed height step along road approaches and aprons (matches `NavBake`).
pub const DEFAULT_MAX_APPROACH_SLOPE_MM: u32 = WALKABLE_SLOPE_MM_PER_STEP;
/// Minimum horizontal wall-to-wall clearance between neighbouring buildings (2 × 450 mm).
pub const DEFAULT_MIN_BUILDING_CLEARANCE_MM: u32 = LANDMARK_AGENT_CLEARANCE_MM * 2;
/// Apron relaxation passes used by [`solve_landmark_constraints`].
pub const DEFAULT_APRON_RELAX_PASSES: usize = 6;

/// Maximum distinct border component IDs tracked on the stack (`4 * (65 - 1) = 256`).
const MAX_BORDER_COMPONENTS: usize = 256;

/// Authored slope, dryness, clearance and connectivity limits for a region.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(crate = "elnath_core::serde", deny_unknown_fields)]
pub struct LandmarkConstraints {
    /// Required ground clearance above [`WATER_MM`] for settled landmarks, in mm.
    pub min_dry_clearance_mm: i32,
    /// Maximum vertical step across plaza, cottage and forge footprints, in mm.
    pub max_landmark_slope_mm_per_step: u32,
    /// Maximum vertical step along road strips and road approach aprons, in mm.
    pub max_approach_slope_mm_per_step: u32,
    /// Minimum horizontal gap between any two building walls, in mm.
    pub min_building_clearance_mm: u32,
    /// Standing actor clearance expected by the navigation bake, in mm.
    pub agent_clearance_mm: u32,
    /// Require the resolved spawn / plaza to reach at least one region border.
    pub require_border_connectivity: bool,
    /// When `true`, a flooded raw `settlement.centre` in wilderness is a violation
    /// even if [`solve_dry_spawn`] can relocate it. When `false`, wilderness
    /// regions pass as long as [`solve_dry_spawn`] finds a dry walkable spawn.
    pub require_raw_centre_dry: bool,
}

impl Default for LandmarkConstraints {
    fn default() -> Self {
        Self {
            min_dry_clearance_mm: DEFAULT_MIN_DRY_CLEARANCE_MM,
            max_landmark_slope_mm_per_step: DEFAULT_MAX_LANDMARK_SLOPE_MM,
            max_approach_slope_mm_per_step: DEFAULT_MAX_APPROACH_SLOPE_MM,
            min_building_clearance_mm: DEFAULT_MIN_BUILDING_CLEARANCE_MM,
            agent_clearance_mm: LANDMARK_AGENT_CLEARANCE_MM,
            require_border_connectivity: true,
            require_raw_centre_dry: false,
        }
    }
}

impl LandmarkConstraints {
    /// Derives authored constraints from a deterministic [`BiomeProfile`].
    pub fn for_biome(profile: &BiomeProfile) -> Self {
        Self {
            min_dry_clearance_mm: profile
                .elevation
                .min_dry_mm
                .saturating_sub(profile.elevation.water_level_mm)
                .max(0),
            max_landmark_slope_mm_per_step: profile.slope.max_landmark_slope_mm_per_step,
            max_approach_slope_mm_per_step: profile.slope.max_approach_slope_mm_per_step,
            min_building_clearance_mm: profile.scatter.min_landmark_clearance_mm.saturating_mul(2),
            agent_clearance_mm: profile.scatter.min_landmark_clearance_mm,
            require_border_connectivity: true,
            require_raw_centre_dry: false,
        }
    }

    /// Strict mode requiring even raw wilderness `settlement.centre` to be dry.
    pub const fn strict(mut self) -> Self {
        self.require_raw_centre_dry = true;
        self
    }
}

/// Guaranteed dry, walkable spawn point produced by [`solve_dry_spawn`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(crate = "elnath_core::serde", deny_unknown_fields)]
pub struct SpawnResolution {
    pub position: PositionMm,
    pub cell: [usize; 2],
    pub relocated: bool,
    pub displacement_mm: u32,
    pub border_connected: bool,
}

/// Connectivity and slope check for one settlement road approach.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(crate = "elnath_core::serde", deny_unknown_fields)]
pub struct RoadApproach {
    pub road_index: usize,
    pub start_cell: [usize; 2],
    pub end_cell: [usize; 2],
    pub start_connected: bool,
    pub end_connected: bool,
    pub max_slope_mm_per_step: u32,
    pub dry: bool,
}

/// Specific authored constraint violation detected by [`validate_landmarks`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(crate = "elnath_core::serde")]
pub enum ConstraintViolation {
    InvalidBundle,
    InvalidNavBake,
    FloodedSpawn {
        cell: [usize; 2],
        height_mm: i32,
        water_mm: i32,
    },
    UnwalkableSpawn {
        cell: [usize; 2],
        cell_kind: NavCell,
    },
    NoDrySpawnAvailable,
    PlazaOutOfBounds {
        centre: PositionMm,
    },
    PlazaFlooded {
        cell: [usize; 2],
        height_mm: i32,
        water_mm: i32,
    },
    PlazaSlopeExceeded {
        from: [usize; 2],
        to: [usize; 2],
        rise_mm: u32,
        limit_mm: u32,
    },
    BuildingOutOfBounds {
        lot: LotId,
        kind: BuildingKind,
    },
    BuildingFlooded {
        lot: LotId,
        kind: BuildingKind,
        cell: [usize; 2],
        height_mm: i32,
        water_mm: i32,
    },
    BuildingDryClearanceShort {
        lot: LotId,
        kind: BuildingKind,
        cell: [usize; 2],
        height_mm: i32,
        min_dry_mm: i32,
    },
    BuildingSlopeExceeded {
        lot: LotId,
        kind: BuildingKind,
        from: [usize; 2],
        to: [usize; 2],
        rise_mm: u32,
        limit_mm: u32,
    },
    BuildingClearanceViolation {
        first: LotId,
        second: LotId,
        gap_mm: i32,
        min_gap_mm: u32,
    },
    LotDisconnected {
        lot: LotId,
        kind: BuildingKind,
        door_reachable: bool,
        bench_reachable: bool,
    },
    RoadOutOfBounds {
        road_index: usize,
    },
    RoadFlooded {
        road_index: usize,
        cell: [usize; 2],
        height_mm: i32,
        water_mm: i32,
    },
    RoadSlopeExceeded {
        road_index: usize,
        from: [usize; 2],
        to: [usize; 2],
        rise_mm: u32,
        limit_mm: u32,
    },
    RoadApproachDisconnected {
        road_index: usize,
        endpoint: [usize; 2],
    },
    RoadApproachSlopeExceeded {
        road_index: usize,
        from: [usize; 2],
        to: [usize; 2],
        rise_mm: u32,
        limit_mm: u32,
    },
    BorderDisconnected {
        origin: [usize; 2],
    },
    ScatterClearanceViolation {
        cell: [usize; 2],
    },
}

/// Complete landmark slope, clearance and nav-connectivity validation report.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(crate = "elnath_core::serde", deny_unknown_fields)]
pub struct LandmarkReport {
    pub region_id: RegionId,
    pub biome: BiomeKind,
    pub settled: bool,
    pub building_count: usize,
    pub cottage_count: usize,
    pub forge_count: usize,
    pub road_count: usize,
    pub spawn: Option<SpawnResolution>,
    pub max_plaza_slope_mm: u32,
    pub max_building_slope_mm: u32,
    pub max_road_slope_mm: u32,
    pub max_approach_slope_mm: u32,
    pub min_building_gap_mm: Option<i32>,
    pub all_lots_connected: bool,
    pub all_road_approaches_connected: bool,
    pub border_connected: bool,
    pub violations: Vec<ConstraintViolation>,
}

impl LandmarkReport {
    /// Returns `true` when every authored landmark, slope, clearance and
    /// connectivity constraint passed with zero violations.
    pub fn is_valid(&self) -> bool {
        self.violations.is_empty()
    }
}

/// Result of [`solve_landmark_constraints`] on a mutable [`Region`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConstraintRepairSummary {
    pub cells_graded: usize,
    pub water_updated: usize,
    pub scatter_pruned: usize,
    pub spawn_relocated: bool,
    pub report: LandmarkReport,
}

/// A verified generated region paired with its navigation grid, deterministic
/// [`BiomeProfile`], dry [`SpawnResolution`] and [`LandmarkReport`].
#[derive(Debug, Clone)]
pub struct ConstrainedRegion {
    pub bundle: VerifiedBundle,
    pub nav: NavBake,
    pub biome: BiomeProfile,
    pub spawn: SpawnResolution,
    pub validation: LandmarkReport,
}

/// Stack-allocated set of navigation component IDs that touch any region border.
struct BorderComponents {
    ids: [u32; MAX_BORDER_COMPONENTS],
    len: usize,
}

impl BorderComponents {
    fn from_nav(nav: &NavBake) -> Self {
        let mut set = Self {
            ids: [0; MAX_BORDER_COMPONENTS],
            len: 0,
        };
        let side = nav.side;
        if side == 0 || nav.components.len() != side * side {
            return set;
        }
        let mut insert = |comp: u32| {
            if comp == 0 || set.contains(comp) {
                return;
            }
            if set.len < MAX_BORDER_COMPONENTS {
                set.ids[set.len] = comp;
                set.len += 1;
            }
        };
        let last = side - 1;
        for i in 0..side {
            insert(nav.components[i]);
            insert(nav.components[last * side + i]);
            insert(nav.components[i * side]);
            insert(nav.components[i * side + last]);
        }
        set
    }

    fn contains(&self, comp: u32) -> bool {
        comp != 0 && self.ids[..self.len].contains(&comp)
    }
}

fn grid_matches(region: &Region, nav: &NavBake) -> bool {
    let side = usize::from(region.side);
    let span_ok = u32::try_from(side.saturating_sub(1))
        .ok()
        .and_then(|steps| steps.checked_mul(region.spacing_mm))
        .and_then(|width| i32::try_from(width).ok())
        .is_some();
    side >= 3
        && span_ok
        && nav.side == side
        && region.spacing_mm > 0
        && nav.spacing_mm == region.spacing_mm
        && region.heights_mm.len() == side * side
        && region.water_mm.len() == side * side
        && nav.cells.len() == side * side
        && nav.components.len() == side * side
}

fn nearest_sample(mm: i64, side: usize, spacing_mm: u32) -> Option<usize> {
    let spacing = i64::from(spacing_mm);
    let max_mm = (side as i64 - 1) * spacing;
    if !(0..=max_mm).contains(&mm) {
        return None;
    }
    Some(((mm + spacing / 2) / spacing) as usize)
}

fn isqrt_u128(n: u128) -> u128 {
    if n < 2 {
        return n;
    }
    let mut x = 1u128 << (u128::BITS - n.leading_zeros()).div_ceil(2);
    loop {
        let next = (x + n / x) / 2;
        if next >= x {
            return x;
        }
        x = next;
    }
}

/// Deterministically resolves a guaranteed dry, walkable spawn point for `region`.
///
/// If `settlement.centre` (or plaza centre) is already dry and walkable in `nav`,
/// it is returned unmodified (`relocated == false`). Otherwise the solver picks
/// the nearest dry walkable interior sample, preferring components connected to
/// a region border and breaking ties by squared distance, then lower X, then
/// lower Z. Runs with zero heap allocations.
pub fn solve_dry_spawn(region: &Region, nav: &NavBake) -> Option<SpawnResolution> {
    if !grid_matches(region, nav) {
        return None;
    }
    let side = nav.side;
    let spacing = region.spacing_mm;
    let border_comps = BorderComponents::from_nav(nav);
    let anchor = region
        .settlement
        .plaza
        .as_ref()
        .map_or(region.settlement.centre, |p| p.centre);

    if let (Some(cx), Some(cz)) = (
        nearest_sample(i64::from(anchor.0[0]), side, spacing),
        nearest_sample(i64::from(anchor.0[2]), side, spacing),
    ) {
        let idx = cz * side + cx;
        if region.water_mm[idx].is_none() && nav.cells[idx] == NavCell::Walkable {
            let border_connected = border_comps.contains(nav.components[idx]);
            return Some(SpawnResolution {
                position: PositionMm([
                    (cx as u32 * spacing) as i32,
                    region.heights_mm[idx],
                    (cz as u32 * spacing) as i32,
                ]),
                cell: [cx, cz],
                relocated: false,
                displacement_mm: 0,
                border_connected,
            });
        }
    }

    let target_x = i64::from(anchor.0[0]);
    let target_z = i64::from(anchor.0[2]);
    let mut best_border: Option<(u128, usize, usize)> = None;
    let mut best_any: Option<(u128, usize, usize)> = None;

    let search = |x_range: std::ops::Range<usize>,
                  z_range: std::ops::Range<usize>,
                  best_border: &mut Option<(u128, usize, usize)>,
                  best_any: &mut Option<(u128, usize, usize)>| {
        for z in z_range {
            let pz = i64::from((z as u32 * spacing) as i32);
            let dz = u128::from(pz.abs_diff(target_z));
            let row = z * side;
            for x in x_range.clone() {
                let idx = row + x;
                if region.water_mm[idx].is_some() || nav.cells[idx] != NavCell::Walkable {
                    continue;
                }
                let px = i64::from((x as u32 * spacing) as i32);
                let dx = u128::from(px.abs_diff(target_x));
                let dist_sq = dx * dx + dz * dz;
                let key = (dist_sq, x, z);
                if border_comps.contains(nav.components[idx]) {
                    if best_border.is_none_or(|cur| key < cur) {
                        *best_border = Some(key);
                    }
                } else if best_any.is_none_or(|cur| key < cur) {
                    *best_any = Some(key);
                }
            }
        }
    };

    // Prefer interior dry walkable samples (at least one step inside border walls).
    search(1..side - 1, 1..side - 1, &mut best_border, &mut best_any);
    if best_border.is_none() && best_any.is_none() {
        search(0..side, 0..side, &mut best_border, &mut best_any);
    }

    let (dist_sq, x, z) = best_border.or(best_any)?;
    let idx = z * side + x;
    let displacement_mm = isqrt_u128(dist_sq).min(u128::from(u32::MAX)) as u32;
    Some(SpawnResolution {
        position: PositionMm([
            (x as u32 * spacing) as i32,
            region.heights_mm[idx],
            (z as u32 * spacing) as i32,
        ]),
        cell: [x, z],
        relocated: true,
        displacement_mm,
        border_connected: border_comps.contains(nav.components[idx]),
    })
}

// Generated centres are sample-aligned and clear of buildings. Match
// simulation::spawn_place, which moves an actor only off a flooded centre, and
// only wilderness can have one: nearest gentle interior point, row-major ties,
// no border preference. The landmark solver uses a different tie break and may
// select another island.
fn actor_component(region: &Region, nav: &NavBake) -> Result<u32, &'static str> {
    const NO_SPAWN: &str = "No walkable actor spawn";
    let [x, _, z] = region.settlement.centre.0;
    let sample = |mm| nearest_sample(i64::from(mm), nav.side, nav.spacing_mm).ok_or(NO_SPAWN);
    let [cx, cz] = [sample(x)?, sample(z)?];
    let centre = cz * nav.side + cx;
    if region.water_mm[centre].is_none() {
        return match nav.cells[centre] {
            NavCell::Walkable => Ok(nav.components[centre]),
            NavCell::Slope => leave_slope(region, nav, centre)
                .ok_or("Actor spawn is cut off by steep ground or water"),
            NavCell::Water | NavCell::Building => Err(NO_SPAWN),
        };
    }
    (0..nav.cells.len())
        .filter(|&i| interior(i, nav.side) && nav.components[i] != 0)
        .min_by_key(|&i| {
            let dx = (i % nav.side).abs_diff(cx) as u64;
            let dz = (i / nav.side).abs_diff(cz) as u64;
            dx * dx + dz * dz
        })
        .map(|i| nav.components[i])
        .ok_or(NO_SPAWN)
}

// An actor on a dry, steep wilderness centre stays there. One steep step marks
// the whole sample, so the others can still be gentle. Follow gentle steps
// over interior slope samples to the first walkable one, fewest steps first.
fn leave_slope(region: &Region, nav: &NavBake, centre: usize) -> Option<u32> {
    let mut seen = vec![false; nav.cells.len()];
    seen[centre] = true;
    let mut queue = std::collections::VecDeque::from([centre]);
    while let Some(at) = queue.pop_front() {
        if nav.components[at] != 0 {
            return Some(nav.components[at]);
        }
        for next in neighbours(at, nav.side) {
            let rise = region.heights_mm[at].abs_diff(region.heights_mm[next]);
            if !seen[next]
                && interior(next, nav.side)
                && rise <= nav.max_slope_mm_per_step
                && matches!(nav.cells[next], NavCell::Walkable | NavCell::Slope)
            {
                seen[next] = true;
                queue.push_back(next);
            }
        }
    }
    None
}

fn interior(i: usize, side: usize) -> bool {
    (1..side - 1).contains(&(i % side)) && (1..side - 1).contains(&(i / side))
}

// Match simulation::materials and ItemKind::gathered. The first channel wins
// ties. Grass yields reed, dirt clay, and both rock and snow yield ore.
fn dominant(weights: [u8; 4]) -> usize {
    (1..4).fold(
        0,
        |best, i| if weights[i] > weights[best] { i } else { best },
    )
}

const ORE: usize = 2;
const ALL_RESOURCES: usize = 0b111;

// Transfer one unit from the current winner until the target wins. Each
// transfer raises the target and lowers its strongest competitor, preserving
// the rounded splat sum. For ore, start with the stronger of rock and snow.
fn promote(mut weights: [u8; 4], resource: usize) -> Option<([u8; 4], u16)> {
    let target = if resource == ORE && weights[3] > weights[2] {
        3
    } else {
        resource
    };
    let original = weights[target];
    loop {
        let donor = dominant(weights);
        if donor == target {
            return Some((weights, u16::from(weights[target] - original)));
        }
        weights[donor] = weights[donor].checked_sub(1)?;
        weights[target] = weights[target].checked_add(1)?;
    }
}

// Field order is the optimization order. Only edits contribute to the
// score. Unchanged witnesses must not push an edit to a later row.
#[derive(Clone, Copy, Default, Eq, Ord, PartialEq, PartialOrd)]
struct ResourcePlan {
    changes: usize,
    transferred: u16,
    elevation_mm: u64,
    indices: [usize; 3],
    weights: [[u8; 4]; 3],
}

pub(super) fn repair_resources(
    mut bundle: WorldBundle,
) -> Result<WorldBundle, Box<dyn std::error::Error>> {
    let nav = NavBake::bake(&bundle)?;
    let region = &bundle.region;
    let component = actor_component(region, &nav)?;
    let sites =
        (0..nav.cells.len()).filter(|&i| interior(i, nav.side) && nav.components[i] == component);
    let mut present = 0;
    let mut count = 0;
    let (mut low, mut high) = (i32::MAX, i32::MIN);
    for i in sites.clone() {
        count += 1;
        present |= 1 << dominant(region.biome_weights[i]).min(ORE);
        if present == ALL_RESOURCES {
            return Ok(bundle);
        }
        low = low.min(region.heights_mm[i]);
        high = high.max(region.heights_mm[i]);
    }

    if count < 3 {
        return Err("Fewer than three reachable interior samples".into());
    }

    // Prefer low ground for reeds, middle ground for clay and high ground
    // for ore after minimizing changed samples and transferred biome weight.
    let levels = [low, low.midpoint(high), high];
    let mut best = [None; 8];
    best[0] = Some(ResourcePlan::default());
    for i in sites {
        let weights = region.biome_weights[i];
        let current = dominant(weights).min(ORE);
        // Read the previous row only, so one site can witness at most one bit.
        let previous = best;
        for (resource, level) in levels.into_iter().enumerate() {
            let bit = 1 << resource;
            // Each missing resource requires one edit. With >=3 sites we
            // can retain one witness of each present kind and meet that bound.
            if resource != current && present & bit != 0 {
                continue;
            }
            let (replacement, transferred) =
                promote(weights, resource).ok_or("Invalid biome weights")?;
            for (mask, plan) in previous.iter().enumerate() {
                let Some(mut next) = *plan else { continue };
                if mask & bit != 0 {
                    continue;
                }
                if transferred != 0 {
                    next.indices[next.changes] = i;
                    next.weights[next.changes] = replacement;
                    next.changes += 1;
                    next.transferred += transferred;
                    next.elevation_mm += u64::from(region.heights_mm[i].abs_diff(level));
                }
                let slot = &mut best[mask | bit];
                if slot.is_none_or(|old| next < old) {
                    *slot = Some(next);
                }
            }
        }
    }
    let plan = best[ALL_RESOURCES].ok_or("No feasible resource assignment")?;
    for edit in 0..plan.changes {
        bundle.region.biome_weights[plan.indices[edit]] = plan.weights[edit];
    }
    Ok(WorldBundle::new(bundle.region)?)
}

/// Covered inclusive sample range `[low, high]` along one axis for a footprint.
fn footprint_samples(
    centre_mm: i32,
    span_mm: u32,
    side: usize,
    spacing_mm: u32,
) -> Option<(usize, usize)> {
    let half = i64::from(span_mm.div_ceil(2));
    let spacing = i64::from(spacing_mm);
    let max_mm = (side as i64 - 1) * spacing;
    let low_mm = i64::from(centre_mm) - half;
    let high_mm = i64::from(centre_mm) + half;
    if low_mm < 0 || high_mm > max_mm {
        return None;
    }
    let low = (low_mm / spacing) as usize;
    let high = ((high_mm + spacing - 1) / spacing).min(side as i64 - 1) as usize;
    Some((low, high))
}

/// Evaluates road strips and their immediate approach cells against `nav`.
pub fn solve_road_approaches(region: &Region, nav: &NavBake) -> Vec<RoadApproach> {
    if !grid_matches(region, nav) {
        return Vec::new();
    }
    road_approaches(
        region,
        nav,
        spawn_component(nav, solve_dry_spawn(region, nav)),
    )
}

/// The island of a resolved spawn, or zero without one.
fn spawn_component(nav: &NavBake, spawn: Option<SpawnResolution>) -> u32 {
    spawn.map_or(0, |s| nav.components[s.cell[1] * nav.side + s.cell[0]])
}

/// Whether a route endpoint is walkable and on the `origin` island.
fn reachable_from(nav: &NavBake, origin: u32, [x, z]: [usize; 2]) -> bool {
    let i = z * nav.side + x;
    origin != 0 && nav.cells[i] == NavCell::Walkable && nav.components[i] == origin
}

/// [`solve_road_approaches`] on a matching grid with its spawn already solved.
/// A road whose footprint falls outside the grid gets no entry.
fn road_approaches(region: &Region, nav: &NavBake, origin_comp: u32) -> Vec<RoadApproach> {
    let side = nav.side;
    let spacing = region.spacing_mm;
    let mut approaches = Vec::with_capacity(region.settlement.roads.len());
    for (road_index, road) in region.settlement.roads.iter().enumerate() {
        let Some((x0, x1)) = footprint_samples(road.centre.0[0], road.size_xz_mm[0], side, spacing)
        else {
            continue;
        };
        let Some((z0, z1)) = footprint_samples(road.centre.0[2], road.size_xz_mm[1], side, spacing)
        else {
            continue;
        };
        let mut dry = true;
        let mut max_slope = 0u32;
        for z in z0..=z1 {
            for x in x0..=x1 {
                let idx = z * side + x;
                if region.water_mm[idx].is_some() {
                    dry = false;
                }
                let h = region.heights_mm[idx];
                if x < x1 {
                    max_slope = max_slope.max(h.abs_diff(region.heights_mm[idx + 1]));
                }
                if z < z1 {
                    max_slope = max_slope.max(h.abs_diff(region.heights_mm[idx + side]));
                }
            }
        }
        let cx = nearest_sample(i64::from(road.centre.0[0]), side, spacing).unwrap_or(x0);
        let cz = nearest_sample(i64::from(road.centre.0[2]), side, spacing).unwrap_or(z0);
        let (start_cell, end_cell) = if road.size_xz_mm[1] >= road.size_xz_mm[0] {
            ([cx, z0], [cx, z1])
        } else {
            ([x0, cz], [x1, cz])
        };
        // Also measure immediate approach transition one step beyond each road end.
        for &[ex, ez] in &[start_cell, end_cell] {
            let h = region.heights_mm[ez * side + ex];
            for (nx, nz) in [
                (ex.saturating_sub(1), ez),
                ((ex + 1).min(side - 1), ez),
                (ex, ez.saturating_sub(1)),
                (ex, (ez + 1).min(side - 1)),
            ] {
                max_slope = max_slope.max(h.abs_diff(region.heights_mm[nz * side + nx]));
            }
        }
        approaches.push(RoadApproach {
            road_index,
            start_cell,
            end_cell,
            start_connected: reachable_from(nav, origin_comp, start_cell),
            end_connected: reachable_from(nav, origin_comp, end_cell),
            max_slope_mm_per_step: max_slope,
            dry,
        });
    }
    approaches
}

/// The min-cut from one road entrance to the town's plaza.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ApproachCut {
    pub road_index: usize,
    pub entrance: [usize; 2],
    pub plaza: [usize; 2],
    /// See [`NavBake::approach_min_cut`].
    pub min_cut: u32,
}

impl ApproachCut {
    /// Whether the approach is missing or hangs on a single crossing.
    pub fn is_fragile(&self) -> bool {
        self.min_cut < 2
    }
}

/// The paper fixture of `CORE_LOOP.md` has one bridge on purpose.
const PAPER_FIXTURE: RegionId = RegionId {
    seed: 42,
    x: 0,
    z: 0,
};

/// Audits both ends of every road against the plaza sample, which is where the
/// simulation puts the town stall. Entries follow road order, start before end.
///
/// Name deliberately gated crossings in `gated`; losing one is not reported.
/// Empty for the paper fixture, a region without a plaza and a grid that does
/// not match `region`. A road whose footprint falls outside the grid is skipped,
/// as is an entrance equal to the plaza sample, which has no cut to measure.
/// Offline and pure: no RNG, and neither input changes.
pub fn audit_fragile_approaches(
    region: &Region,
    nav: &NavBake,
    gated: &[[usize; 2]],
) -> Vec<ApproachCut> {
    let Some(paving) = &region.settlement.plaza else {
        return Vec::new();
    };
    if region.id == PAPER_FIXTURE || !grid_matches(region, nav) {
        return Vec::new();
    }
    let sample = |mm| nearest_sample(i64::from(mm), nav.side, nav.spacing_mm);
    let Some((x, z)) = sample(paving.centre.0[0]).zip(sample(paving.centre.0[2])) else {
        return Vec::new();
    };
    let plaza = [x, z];
    road_approaches(region, nav, 0)
        .iter()
        .flat_map(|road| [road.start_cell, road.end_cell].map(|end| (road.road_index, end)))
        .filter_map(|(road_index, entrance)| {
            Some(ApproachCut {
                road_index,
                entrance,
                plaza,
                min_cut: nav.approach_min_cut(entrance, plaza, gated)?,
            })
        })
        .collect()
}

/// Validates every authored landmark, slope, clearance, dry-spawn and nav-mesh
/// connectivity constraint on `bundle` and `nav`.
pub fn validate_landmarks(
    bundle: &WorldBundle,
    nav: &NavBake,
    constraints: &LandmarkConstraints,
) -> LandmarkReport {
    let biome = BiomeProfile::for_region(bundle.region.id).kind;
    if !bundle.verify() {
        return invalid_report(bundle.region.id, biome, ConstraintViolation::InvalidBundle);
    }
    // `verify` covers the counts and components, so only the cells remain.
    if nav.verify().is_err()
        || nav.region_digest != bundle.blake3
        || !nav.matches_cells(&bundle.region, constraints.agent_clearance_mm)
    {
        return invalid_report(bundle.region.id, biome, ConstraintViolation::InvalidNavBake);
    }
    validate_landmarks_unchecked(&bundle.region, nav, biome, constraints)
}

/// [`validate_landmarks`] for a [`VerifiedBundle`] whose digest was already checked.
///
/// Still verifies that `nav` matches `bundle.region` at
/// `constraints.agent_clearance_mm` (cells, counts, components and clearance)
/// so modified or clearance-mismatched bakes are rejected fail-closed.
pub fn validate_landmarks_verified(
    bundle: &VerifiedBundle,
    nav: &NavBake,
    constraints: &LandmarkConstraints,
) -> LandmarkReport {
    let biome = BiomeProfile::for_region(bundle.region.id).kind;
    if nav.region_digest != bundle.blake3
        || !nav.matches_region(&bundle.region, constraints.agent_clearance_mm)
    {
        return invalid_report(bundle.region.id, biome, ConstraintViolation::InvalidNavBake);
    }
    validate_landmarks_unchecked(&bundle.region, nav, biome, constraints)
}

fn invalid_report(
    region_id: RegionId,
    biome: BiomeKind,
    violation: ConstraintViolation,
) -> LandmarkReport {
    LandmarkReport {
        region_id,
        biome,
        settled: false,
        building_count: 0,
        cottage_count: 0,
        forge_count: 0,
        road_count: 0,
        spawn: None,
        max_plaza_slope_mm: 0,
        max_building_slope_mm: 0,
        max_road_slope_mm: 0,
        max_approach_slope_mm: 0,
        min_building_gap_mm: None,
        all_lots_connected: false,
        all_road_approaches_connected: false,
        border_connected: false,
        violations: vec![violation],
    }
}

fn validate_landmarks_unchecked(
    region: &Region,
    nav: &NavBake,
    biome: BiomeKind,
    constraints: &LandmarkConstraints,
) -> LandmarkReport {
    let side = nav.side;
    let spacing = region.spacing_mm;
    let town = &region.settlement;
    let settled = town.plaza.is_some() || !town.buildings.is_empty();
    let min_dry_mm = i64::from(WATER_MM) + i64::from(constraints.min_dry_clearance_mm);

    let mut violations = Vec::new();
    let spawn = solve_dry_spawn(region, nav);
    let border_connected = spawn.is_some_and(|s| s.border_connected);

    match spawn {
        None => violations.push(ConstraintViolation::NoDrySpawnAvailable),
        Some(resolved) => {
            if resolved.relocated && (settled || constraints.require_raw_centre_dry) {
                let anchor = town.plaza.as_ref().map_or(town.centre, |p| p.centre);
                if let (Some(cx), Some(cz)) = (
                    nearest_sample(i64::from(anchor.0[0]), side, spacing),
                    nearest_sample(i64::from(anchor.0[2]), side, spacing),
                ) {
                    let idx = cz * side + cx;
                    if let Some(water_mm) = region.water_mm[idx] {
                        violations.push(ConstraintViolation::FloodedSpawn {
                            cell: [cx, cz],
                            height_mm: region.heights_mm[idx],
                            water_mm,
                        });
                    } else {
                        violations.push(ConstraintViolation::UnwalkableSpawn {
                            cell: [cx, cz],
                            cell_kind: nav.cells[idx],
                        });
                    }
                } else {
                    violations.push(ConstraintViolation::PlazaOutOfBounds { centre: anchor });
                }
            }
            if constraints.require_border_connectivity && !resolved.border_connected {
                violations.push(ConstraintViolation::BorderDisconnected {
                    origin: resolved.cell,
                });
            }
        }
    }

    // 1. Plaza footprint: dry and bounded slope.
    let mut max_plaza_slope_mm = 0u32;
    if let Some(plaza) = &town.plaza {
        check_paving_footprint(
            region,
            plaza,
            constraints.max_landmark_slope_mm_per_step,
            &mut max_plaza_slope_mm,
            &mut violations,
            None,
        );
    }

    // 2. Building footprints (cottages & forges): dry, min dry clearance, bounded slope,
    //    pairwise wall clearance, and door/bench reachability in `nav`.
    let mut max_building_slope_mm = 0u32;
    let mut cottage_count = 0usize;
    let mut forge_count = 0usize;
    for b in &town.buildings {
        match b.kind {
            BuildingKind::Cottage => cottage_count += 1,
            BuildingKind::Forge => forge_count += 1,
        }
        check_building_footprint(
            region,
            b,
            min_dry_mm,
            constraints.max_landmark_slope_mm_per_step,
            &mut max_building_slope_mm,
            &mut violations,
        );
    }

    let mut min_building_gap_mm: Option<i32> = None;
    for i in 0..town.buildings.len() {
        for j in (i + 1)..town.buildings.len() {
            let gap = building_wall_gap_mm(&town.buildings[i], &town.buildings[j]);
            let gap_i32 = gap.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32;
            min_building_gap_mm = Some(min_building_gap_mm.map_or(gap_i32, |cur| cur.min(gap_i32)));
            if gap < i64::from(constraints.min_building_clearance_mm) {
                violations.push(ConstraintViolation::BuildingClearanceViolation {
                    first: town.buildings[i].id,
                    second: town.buildings[j].id,
                    gap_mm: gap_i32,
                    min_gap_mm: constraints.min_building_clearance_mm,
                });
            }
        }
    }

    let origin_comp = spawn_component(nav, spawn);
    let mut all_lots_connected = true;
    if !town.buildings.is_empty() {
        const BENCH_GAP_MM: u32 = 1_000;
        for lot in &town.buildings {
            let [bx, _, bz] = lot.base.0;
            let [w, _, d] = lot.size_mm;
            let door = nearest_sample(i64::from(bx), side, spacing).zip(nearest_sample(
                i64::from(bz) + i64::from(d / 2) + i64::from(constraints.agent_clearance_mm),
                side,
                spacing,
            ));
            let bench = nearest_sample(
                i64::from(bx) + i64::from(w / 2) + i64::from(BENCH_GAP_MM),
                side,
                spacing,
            )
            .zip(nearest_sample(i64::from(bz), side, spacing));
            let reachable = |(x, z)| reachable_from(nav, origin_comp, [x, z]);
            let door_ok = door.is_some_and(reachable);
            let bench_ok = bench.is_some_and(reachable);
            if !door_ok || !bench_ok {
                all_lots_connected = false;
                violations.push(ConstraintViolation::LotDisconnected {
                    lot: lot.id,
                    kind: lot.kind,
                    door_reachable: door_ok,
                    bench_reachable: bench_ok,
                });
            }
        }
    }

    // 3. Roads & road approaches: dry, bounded slope, connected endpoints.
    let mut max_road_slope_mm = 0u32;
    let mut max_approach_slope_mm = 0u32;
    for (road_index, road) in town.roads.iter().enumerate() {
        check_paving_footprint(
            region,
            road,
            constraints.max_approach_slope_mm_per_step,
            &mut max_road_slope_mm,
            &mut violations,
            Some(road_index),
        );
    }
    // Reuse the spawn solved above instead of scanning the grid again.
    let approaches = if grid_matches(region, nav) {
        road_approaches(region, nav, origin_comp)
    } else {
        Vec::new()
    };
    let mut all_road_approaches_connected = true;
    for approach in &approaches {
        max_approach_slope_mm = max_approach_slope_mm.max(approach.max_slope_mm_per_step);
        for &[ex, ez] in &[approach.start_cell, approach.end_cell] {
            let h = region.heights_mm[ez * side + ex];
            for (nx, nz) in [
                (ex.saturating_sub(1), ez),
                ((ex + 1).min(side - 1), ez),
                (ex, ez.saturating_sub(1)),
                (ex, (ez + 1).min(side - 1)),
            ] {
                if (nx, nz) == (ex, ez) {
                    continue;
                }
                let rise = h.abs_diff(region.heights_mm[nz * side + nx]);
                if rise > constraints.max_approach_slope_mm_per_step {
                    violations.push(ConstraintViolation::RoadApproachSlopeExceeded {
                        road_index: approach.road_index,
                        from: [ex, ez],
                        to: [nx, nz],
                        rise_mm: rise,
                        limit_mm: constraints.max_approach_slope_mm_per_step,
                    });
                }
            }
        }
        if !approach.start_connected {
            all_road_approaches_connected = false;
            violations.push(ConstraintViolation::RoadApproachDisconnected {
                road_index: approach.road_index,
                endpoint: approach.start_cell,
            });
        }
        if !approach.end_connected {
            all_road_approaches_connected = false;
            violations.push(ConstraintViolation::RoadApproachDisconnected {
                road_index: approach.road_index,
                endpoint: approach.end_cell,
            });
        }
    }

    // 4. Scatter clearance: no foliage/prop anchor underwater or inside a building footprint.
    for zone in &region.scatter {
        for &PositionMm([sx, _, sz]) in zone.foliage_sites.iter().chain(&zone.prop_sites) {
            let Some(cx) = nearest_sample(i64::from(sx), side, spacing) else {
                violations.push(ConstraintViolation::ScatterClearanceViolation { cell: [0, 0] });
                continue;
            };
            let Some(cz) = nearest_sample(i64::from(sz), side, spacing) else {
                violations.push(ConstraintViolation::ScatterClearanceViolation { cell: [cx, 0] });
                continue;
            };
            let idx = cz * side + cx;
            if region.water_mm[idx].is_some() || inside_any_building(sx, sz, &town.buildings) {
                violations.push(ConstraintViolation::ScatterClearanceViolation { cell: [cx, cz] });
            }
        }
    }

    LandmarkReport {
        region_id: region.id,
        biome,
        settled,
        building_count: town.buildings.len(),
        cottage_count,
        forge_count,
        road_count: town.roads.len(),
        spawn,
        max_plaza_slope_mm,
        max_building_slope_mm,
        max_road_slope_mm,
        max_approach_slope_mm,
        min_building_gap_mm,
        all_lots_connected,
        all_road_approaches_connected,
        border_connected,
        violations,
    }
}

fn check_paving_footprint(
    region: &Region,
    paving: &Paving,
    max_slope_mm: u32,
    observed_max: &mut u32,
    violations: &mut Vec<ConstraintViolation>,
    road_index: Option<usize>,
) {
    let side = usize::from(region.side);
    let spacing = region.spacing_mm;
    let Some((x0, x1)) = footprint_samples(paving.centre.0[0], paving.size_xz_mm[0], side, spacing)
    else {
        violations.push(match road_index {
            Some(idx) => ConstraintViolation::RoadOutOfBounds { road_index: idx },
            None => ConstraintViolation::PlazaOutOfBounds {
                centre: paving.centre,
            },
        });
        return;
    };
    let Some((z0, z1)) = footprint_samples(paving.centre.0[2], paving.size_xz_mm[1], side, spacing)
    else {
        violations.push(match road_index {
            Some(idx) => ConstraintViolation::RoadOutOfBounds { road_index: idx },
            None => ConstraintViolation::PlazaOutOfBounds {
                centre: paving.centre,
            },
        });
        return;
    };

    for z in z0..=z1 {
        for x in x0..=x1 {
            let idx = z * side + x;
            let h = region.heights_mm[idx];
            if let Some(water_mm) = region.water_mm[idx] {
                violations.push(match road_index {
                    Some(road_index) => ConstraintViolation::RoadFlooded {
                        road_index,
                        cell: [x, z],
                        height_mm: h,
                        water_mm,
                    },
                    None => ConstraintViolation::PlazaFlooded {
                        cell: [x, z],
                        height_mm: h,
                        water_mm,
                    },
                });
            }
            if x < x1 {
                let rise = h.abs_diff(region.heights_mm[idx + 1]);
                *observed_max = (*observed_max).max(rise);
                if rise > max_slope_mm {
                    violations.push(match road_index {
                        Some(road_index) => ConstraintViolation::RoadSlopeExceeded {
                            road_index,
                            from: [x, z],
                            to: [x + 1, z],
                            rise_mm: rise,
                            limit_mm: max_slope_mm,
                        },
                        None => ConstraintViolation::PlazaSlopeExceeded {
                            from: [x, z],
                            to: [x + 1, z],
                            rise_mm: rise,
                            limit_mm: max_slope_mm,
                        },
                    });
                }
            }
            if z < z1 {
                let rise = h.abs_diff(region.heights_mm[idx + side]);
                *observed_max = (*observed_max).max(rise);
                if rise > max_slope_mm {
                    violations.push(match road_index {
                        Some(road_index) => ConstraintViolation::RoadSlopeExceeded {
                            road_index,
                            from: [x, z],
                            to: [x, z + 1],
                            rise_mm: rise,
                            limit_mm: max_slope_mm,
                        },
                        None => ConstraintViolation::PlazaSlopeExceeded {
                            from: [x, z],
                            to: [x, z + 1],
                            rise_mm: rise,
                            limit_mm: max_slope_mm,
                        },
                    });
                }
            }
        }
    }
}

fn check_building_footprint(
    region: &Region,
    building: &Building,
    min_dry_mm: i64,
    max_slope_mm: u32,
    observed_max: &mut u32,
    violations: &mut Vec<ConstraintViolation>,
) {
    let side = usize::from(region.side);
    let spacing = region.spacing_mm;
    let Some((x0, x1)) = footprint_samples(building.base.0[0], building.size_mm[0], side, spacing)
    else {
        violations.push(ConstraintViolation::BuildingOutOfBounds {
            lot: building.id,
            kind: building.kind,
        });
        return;
    };
    let Some((z0, z1)) = footprint_samples(building.base.0[2], building.size_mm[2], side, spacing)
    else {
        violations.push(ConstraintViolation::BuildingOutOfBounds {
            lot: building.id,
            kind: building.kind,
        });
        return;
    };

    let min_dry_clamped = min_dry_mm.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32;
    for z in z0..=z1 {
        for x in x0..=x1 {
            let idx = z * side + x;
            let h = region.heights_mm[idx];
            if let Some(water_mm) = region.water_mm[idx] {
                violations.push(ConstraintViolation::BuildingFlooded {
                    lot: building.id,
                    kind: building.kind,
                    cell: [x, z],
                    height_mm: h,
                    water_mm,
                });
            } else if i64::from(h) < min_dry_mm {
                violations.push(ConstraintViolation::BuildingDryClearanceShort {
                    lot: building.id,
                    kind: building.kind,
                    cell: [x, z],
                    height_mm: h,
                    min_dry_mm: min_dry_clamped,
                });
            }
            if x < x1 {
                let rise = h.abs_diff(region.heights_mm[idx + 1]);
                *observed_max = (*observed_max).max(rise);
                if rise > max_slope_mm {
                    violations.push(ConstraintViolation::BuildingSlopeExceeded {
                        lot: building.id,
                        kind: building.kind,
                        from: [x, z],
                        to: [x + 1, z],
                        rise_mm: rise,
                        limit_mm: max_slope_mm,
                    });
                }
            }
            if z < z1 {
                let rise = h.abs_diff(region.heights_mm[idx + side]);
                *observed_max = (*observed_max).max(rise);
                if rise > max_slope_mm {
                    violations.push(ConstraintViolation::BuildingSlopeExceeded {
                        lot: building.id,
                        kind: building.kind,
                        from: [x, z],
                        to: [x, z + 1],
                        rise_mm: rise,
                        limit_mm: max_slope_mm,
                    });
                }
            }
        }
    }
}

/// Chebyshev horizontal gap between two axis-aligned building footprints in mm.
/// Negative values indicate overlap.
fn building_wall_gap_mm(a: &Building, b: &Building) -> i64 {
    let dx = a.base.0[0].abs_diff(b.base.0[0]) as i64
        - i64::from(a.size_mm[0] / 2)
        - i64::from(b.size_mm[0] / 2);
    let dz = a.base.0[2].abs_diff(b.base.0[2]) as i64
        - i64::from(a.size_mm[2] / 2)
        - i64::from(b.size_mm[2] / 2);
    dx.max(dz)
}

fn inside_any_building(x_mm: i32, z_mm: i32, buildings: &[Building]) -> bool {
    buildings.iter().any(|b| {
        let [bx, _, bz] = b.base.0;
        x_mm.abs_diff(bx) <= b.size_mm[0] / 2 && z_mm.abs_diff(bz) <= b.size_mm[2] / 2
    })
}

/// Solves and repairs landmark slope, dry-clearance, scatter-clearance and
/// dry-spawn constraints in place on `region`.
///
/// Validates all preconditions before mutating `region` (a failing call leaves
/// `region` completely untouched). Apron slope relaxation propagates strictly
/// within a bounded neighborhood around affected landmark/approach cells and
/// never alters unrelated interior terrain.
pub fn solve_landmark_constraints(
    region: &mut Region,
    constraints: &LandmarkConstraints,
) -> Result<ConstraintRepairSummary, &'static str> {
    let side = usize::from(region.side);
    let spacing = region.spacing_mm;
    let span_ok = u32::try_from(side.saturating_sub(1))
        .ok()
        .and_then(|steps| steps.checked_mul(spacing))
        .and_then(|width| i32::try_from(width).ok())
        .is_some();
    if region.schema != REGION_SCHEMA
        || region.generator != REGION_GENERATOR
        || side < 3
        || spacing == 0
        || !span_ok
        || region.heights_mm.len() != side * side
        || region.water_mm.len() != side * side
        || region.biome_weights.len() != side * side
    {
        return Err("Invalid region dimensions for constraint solver");
    }
    if !(1..=MAX_CLEARANCE_MM).contains(&constraints.agent_clearance_mm) {
        return Err("Unsupported actor clearance");
    }
    let Some(min_dry_mm) = WATER_MM.checked_add(constraints.min_dry_clearance_mm) else {
        return Err("Dry clearance overflows elevation range");
    };

    // Work on a clone so any error leaves the caller's region completely untouched.
    let mut working = region.clone();
    let mut cells_graded = 0usize;
    let mut water_updated = 0usize;
    let mut scatter_pruned = 0usize;
    let mut spawn_relocated = false;

    let has_landmarks =
        working.settlement.plaza.is_some() || !working.settlement.buildings.is_empty();
    if has_landmarks {
        let mut locked = vec![false; side * side];
        let mut road_locked = vec![false; side * side];
        let reference_y = working
            .settlement
            .plaza
            .as_ref()
            .map_or(working.settlement.centre.0[1], |p| p.centre.0[1]);
        let target_y = reference_y.max(min_dry_mm);

        let mark_pad = |mask: &mut [bool], cx: i32, cz: i32, sx: u32, sz: u32, extra: usize| {
            let Some((x0, x1)) = footprint_samples(cx, sx, side, spacing) else {
                return;
            };
            let Some((z0, z1)) = footprint_samples(cz, sz, side, spacing) else {
                return;
            };
            let lo_x = x0.saturating_sub(extra).max(1);
            let hi_x = (x1 + extra).min(side - 2);
            let lo_z = z0.saturating_sub(extra).max(1);
            let hi_z = (z1 + extra).min(side - 2);
            for z in lo_z..=hi_z {
                for x in lo_x..=hi_x {
                    mask[z * side + x] = true;
                }
            }
        };

        if let Some(plaza) = &working.settlement.plaza {
            mark_pad(
                &mut locked,
                plaza.centre.0[0],
                plaza.centre.0[2],
                plaza.size_xz_mm[0],
                plaza.size_xz_mm[1],
                0,
            );
        }
        for road in &working.settlement.roads {
            mark_pad(
                &mut locked,
                road.centre.0[0],
                road.centre.0[2],
                road.size_xz_mm[0],
                road.size_xz_mm[1],
                0,
            );
            mark_pad(
                &mut road_locked,
                road.centre.0[0],
                road.centre.0[2],
                road.size_xz_mm[0],
                road.size_xz_mm[1],
                0,
            );
        }
        for b in &working.settlement.buildings {
            // Include the door (+Z) and bench (+X) standing apron around every lot.
            mark_pad(
                &mut locked,
                b.base.0[0],
                b.base.0[2],
                b.size_mm[0],
                b.size_mm[2],
                1,
            );
        }

        let max_step_u32 = constraints.max_approach_slope_mm_per_step.min(spacing / 2);
        let max_step_i64 = i64::from(max_step_u32);
        let max_road_locked_slope_u32 = constraints
            .max_landmark_slope_mm_per_step
            .min(constraints.max_approach_slope_mm_per_step);

        // Only grade locked cells when a landmark or road-slope violation exists
        // (keeps clean regions bit-identical). Road cells and edges touching a road
        // cell enforce the stricter of landmark and approach slope limits so an
        // interior road step between the two thresholds never escapes grading.
        let needs_pad_grading = locked.iter().enumerate().any(|(idx, &is_locked)| {
            if !is_locked {
                return false;
            }
            let h = working.heights_mm[idx];
            if working.water_mm[idx].is_some() || h < min_dry_mm {
                return true;
            }
            let x = idx % side;
            let z = idx / side;
            let edge_limit = |neighbor: usize| {
                if road_locked[idx] || road_locked[neighbor] {
                    max_road_locked_slope_u32
                } else {
                    constraints.max_landmark_slope_mm_per_step
                }
            };
            let right_bad = x + 1 < side
                && locked[idx + 1]
                && h.abs_diff(working.heights_mm[idx + 1]) > edge_limit(idx + 1);
            let down_bad = z + 1 < side
                && locked[idx + side]
                && h.abs_diff(working.heights_mm[idx + side]) > edge_limit(idx + side);
            right_bad || down_bad
        });

        let mut active = vec![false; side * side];
        if needs_pad_grading {
            for (idx, &is_locked) in locked.iter().enumerate() {
                if is_locked {
                    if working.heights_mm[idx] != target_y {
                        working.heights_mm[idx] = target_y;
                        cells_graded += 1;
                        active[idx] = true;
                    } else {
                        // Also seed locked boundary cells whose existing edge to an exterior neighbour is steep.
                        let x = idx % side;
                        let z = idx / side;
                        let h = working.heights_mm[idx];
                        let steep_outer = [
                            (x > 0).then(|| idx - 1),
                            (x + 1 < side).then_some(idx + 1),
                            (z > 0).then(|| idx - side),
                            (z + 1 < side).then_some(idx + side),
                        ]
                        .into_iter()
                        .flatten()
                        .any(|n| !locked[n] && h.abs_diff(working.heights_mm[n]) > max_step_u32);
                        if steep_outer {
                            active[idx] = true;
                        }
                    }
                }
            }
            if let Some(plaza) = &mut working.settlement.plaza {
                plaza.centre.0[1] = target_y;
            }
            working.settlement.centre.0[1] = target_y;
            for road in &mut working.settlement.roads {
                road.centre.0[1] = target_y;
            }
            for b in &mut working.settlement.buildings {
                b.base.0[1] = target_y;
            }
        } else {
            // Even when pads are already clean, seed road endpoints that have a steep approach transition.
            for road in &working.settlement.roads {
                let Some((x0, x1)) =
                    footprint_samples(road.centre.0[0], road.size_xz_mm[0], side, spacing)
                else {
                    continue;
                };
                let Some((z0, z1)) =
                    footprint_samples(road.centre.0[2], road.size_xz_mm[1], side, spacing)
                else {
                    continue;
                };
                let cx = nearest_sample(i64::from(road.centre.0[0]), side, spacing).unwrap_or(x0);
                let cz = nearest_sample(i64::from(road.centre.0[2]), side, spacing).unwrap_or(z0);
                let endpoints = if road.size_xz_mm[1] >= road.size_xz_mm[0] {
                    [[cx, z0], [cx, z1]]
                } else {
                    [[x0, cz], [x1, cz]]
                };
                for [ex, ez] in endpoints {
                    let idx = ez * side + ex;
                    let h = working.heights_mm[idx];
                    let steep = [
                        (ex > 0).then(|| idx - 1),
                        (ex + 1 < side).then_some(idx + 1),
                        (ez > 0).then(|| idx - side),
                        (ez + 1 < side).then_some(idx + side),
                    ]
                    .into_iter()
                    .flatten()
                    .any(|n| !locked[n] && h.abs_diff(working.heights_mm[n]) > max_step_u32);
                    if steep {
                        active[idx] = true;
                    }
                }
            }
        }

        // Propagate apron slope relaxation strictly outward from `active` landmark/approach cells,
        // bounded to `DEFAULT_APRON_RELAX_PASSES` hops and never touching unrelated interior terrain
        // or the region's shared border seam samples.
        for _ in 0..DEFAULT_APRON_RELAX_PASSES {
            if !active.iter().any(|&a| a) {
                break;
            }
            let mut next_active = vec![false; side * side];
            for z in 1..side - 1 {
                for x in 1..side - 1 {
                    let idx = z * side + x;
                    if locked[idx] {
                        continue;
                    }
                    let h = i64::from(working.heights_mm[idx]);
                    let mut low = i64::MIN;
                    let mut high = i64::MAX;
                    let mut has_active_neighbor = false;
                    for n in [idx - 1, idx + 1, idx - side, idx + side] {
                        if active[n] {
                            has_active_neighbor = true;
                            let nh = i64::from(working.heights_mm[n]);
                            low = low.max(nh - max_step_i64);
                            high = high.min(nh + max_step_i64);
                        }
                    }
                    if has_active_neighbor && low <= high {
                        let clamped = h
                            .clamp(low, high)
                            .clamp(i64::from(i32::MIN), i64::from(i32::MAX))
                            as i32;
                        if clamped != working.heights_mm[idx] {
                            working.heights_mm[idx] = clamped;
                            cells_graded += 1;
                            next_active[idx] = true;
                        }
                    }
                }
            }
            active = next_active;
        }
    }

    // Re-sync water surface with terrain heights when needed.
    for (water, &height) in working.water_mm.iter_mut().zip(&working.heights_mm) {
        let expected = (height < WATER_MM).then_some(WATER_MM);
        if *water != expected {
            *water = expected;
            water_updated += 1;
        }
    }

    // Prune invalid scatter sites and keep heights synced to ground.
    let buildings = &working.settlement.buildings;
    for zone in &mut working.scatter {
        for list in [&mut zone.foliage_sites, &mut zone.prop_sites] {
            let before = list.len();
            list.retain_mut(|pos| {
                let Some(cx) = nearest_sample(i64::from(pos.0[0]), side, spacing) else {
                    return false;
                };
                let Some(cz) = nearest_sample(i64::from(pos.0[2]), side, spacing) else {
                    return false;
                };
                let idx = cz * side + cx;
                if working.water_mm[idx].is_some()
                    || inside_any_building(pos.0[0], pos.0[2], buildings)
                {
                    return false;
                }
                pos.0[1] = working.heights_mm[idx];
                true
            });
            scatter_pruned += before - list.len();
        }
    }

    let bundle =
        WorldBundle::new(working.clone()).map_err(|_| "Cannot serialize repaired region")?;
    let nav = NavBake::bake_with_clearance(&bundle, constraints.agent_clearance_mm)?;

    // Ensure wilderness spawn centre is never submerged or unwalkable.
    if working.settlement.plaza.is_none()
        && let Some(resolved) = solve_dry_spawn(&working, &nav)
        && resolved.relocated
    {
        working.settlement.centre = resolved.position;
        spawn_relocated = true;
    }

    let final_bundle =
        WorldBundle::new(working.clone()).map_err(|_| "Cannot serialize final repaired region")?;
    let final_nav = NavBake::bake_with_clearance(&final_bundle, constraints.agent_clearance_mm)?;
    let report = validate_landmarks(&final_bundle, &final_nav, &constraints.strict());

    *region = working;

    Ok(ConstraintRepairSummary {
        cells_graded,
        water_updated,
        scatter_pruned,
        spawn_relocated,
        report,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::generate;
    use elnath_core::{REGION_GENERATOR, REGION_SCHEMA, Settlement};

    fn home(seed: u64) -> RegionId {
        RegionId { seed, x: 0, z: 0 }
    }

    // Flood the centre and split the interior into two islands. The actor
    // chooses the north island on the distance tie. Only it needs repair.
    fn islands() -> Region {
        let mut region = Region {
            schema: REGION_SCHEMA,
            generator: REGION_GENERATOR,
            id: home(7),
            side: 5,
            spacing_mm: 2_000,
            heights_mm: vec![WATER_MM; 25],
            water_mm: vec![Some(WATER_MM + 1); 25],
            biome_weights: vec![[255, 0, 0, 0]; 25],
            scatter: vec![],
            settlement: Settlement {
                centre: PositionMm([4_000, WATER_MM, 4_000]),
                roads: vec![],
                plaza: None,
                buildings: vec![],
            },
        };
        for i in [5, 6, 7, 8, 9, 16, 17, 18] {
            region.water_mm[i] = None;
        }
        region.biome_weights[5] = [0, 255, 0, 0];
        region.biome_weights[9] = [0, 0, 255, 0];
        region.biome_weights[16] = [0, 255, 0, 0];
        region.biome_weights[18] = [0, 0, 0, 255];
        region
    }

    /// Single-crossing removal, tried at every walkable sample. Returns, for
    /// each entrance, whether it starts cut off and which samples cut it off.
    fn removals(nav: &NavBake, cuts: &[ApproachCut]) -> Vec<(bool, Vec<[usize; 2]>)> {
        let side = nav.side;
        let index = |[x, z]: [usize; 2]| z * side + x;
        let open: Vec<bool> = nav.cells.iter().map(|&c| c == NavCell::Walkable).collect();
        let next: Vec<Vec<usize>> = (0..open.len())
            .map(|i| neighbours(i, side).filter(|&j| open[j]).collect())
            .collect();
        let plaza = index(cuts[0].plaza);
        let mut seen = vec![usize::MAX; open.len()];
        let mut stack = Vec::new();
        let mut flood = |removed: usize, stamp: usize| {
            if open[plaza] && removed != plaza {
                seen[plaza] = stamp;
                stack.push(plaza);
            }
            while let Some(at) = stack.pop() {
                for &j in &next[at] {
                    if j != removed && seen[j] != stamp {
                        seen[j] = stamp;
                        stack.push(j);
                    }
                }
            }
            cuts.iter()
                .map(|cut| seen[index(cut.entrance)] == stamp)
                .collect::<Vec<_>>()
        };
        let base = flood(usize::MAX, open.len());
        let mut result: Vec<_> = base.iter().map(|&ok| (!ok, Vec::new())).collect();
        for removed in (0..open.len()).filter(|&i| open[i] && i != plaza) {
            for (k, ok) in flood(removed, removed).into_iter().enumerate() {
                if !ok && base[k] && removed != index(cuts[k].entrance) {
                    result[k].1.push([removed % side, removed / side]);
                }
            }
        }
        result
    }

    #[test]
    fn min_cut_warnings_match_single_removal_across_24_towns() {
        let towns: Vec<_> = (0..)
            .map(home)
            .filter(|&id| id != PAPER_FIXTURE)
            .map(|id| generate(id).unwrap())
            .filter(|town| town.region.settlement.plaza.is_some())
            .take(24)
            .collect();
        // [approaches, fragile, false positives, false negatives] per variant:
        // as generated, a moat with one ford, that crossing gated, and two fords.
        let mut totals = [[0usize; 4]; 4];
        for town in &towns {
            let region = &town.region;
            let id = region.id;
            let nav = NavBake::bake(town).unwrap();
            let before = (region.clone(), nav.clone());
            let cuts = audit_fragile_approaches(region, &nav, &[]);
            assert_eq!(cuts.len(), 2 * region.settlement.roads.len(), "{id:?}");
            assert_eq!(cuts, audit_fragile_approaches(region, &nav, &[]), "{id:?}");
            assert_eq!((region.clone(), nav.clone()), before, "{id:?}");

            let [px, pz] = cuts[0].plaza;
            let (east, west) = ([px + 3, pz], [px - 3, pz]);
            let moat = |fords: &[[usize; 2]]| {
                let mut moated = nav.clone();
                for i in 0..moated.cells.len() {
                    let at = [i % moated.side, i / moated.side];
                    if at[0].abs_diff(px).max(at[1].abs_diff(pz)) == 3 && !fords.contains(&at) {
                        moated.cells[i] = NavCell::Water;
                    }
                }
                moated
            };
            let one = moat(&[east]);
            let two = moat(&[east, west]);
            // The ford and the sample on each side of it are one crossing.
            let gate = [[px + 2, pz], east, [px + 4, pz]];
            let variants: [(&NavBake, &[[usize; 2]]); 4] =
                [(&nav, &[]), (&one, &[]), (&one, &gate), (&two, &[])];
            let oracle = [&nav, &one, &two].map(|grid| removals(grid, &cuts));
            for (v, (grid, gated)) in variants.into_iter().enumerate() {
                let found = audit_fragile_approaches(region, grid, gated);
                let oracle = &oracle[[0, 1, 1, 2][v]];
                assert_eq!(found.len(), oracle.len(), "{id:?} variant {v}");
                let identity = |c: &ApproachCut| (c.road_index, c.entrance, c.plaza);
                assert!(
                    found.iter().map(identity).eq(cuts.iter().map(identity)),
                    "{id:?} variant {v}"
                );
                for (cut, (cut_off, lost)) in found.iter().zip(oracle) {
                    let expected = *cut_off || lost.iter().any(|at| !gated.contains(at));
                    totals[v][0] += 1;
                    totals[v][1] += usize::from(cut.is_fragile());
                    totals[v][2] += usize::from(cut.is_fragile() && !expected);
                    totals[v][3] += usize::from(!cut.is_fragile() && expected);
                }
            }
        }
        println!("towns {} totals {totals:?}", towns.len());
        assert_eq!(towns.len(), 24);
        assert_eq!(totals.map(|[approaches, ..]| approaches), [152; 4]);
        assert_eq!(totals.iter().map(|t| t[0]).sum::<usize>(), 608);
        for [_, _, positive, negative] in totals {
            assert_eq!((positive, negative), (0, 0), "{totals:?}");
        }
        // Both answers occur, and gating the crossing clears warnings.
        assert!(totals[1][1] > totals[2][1], "{totals:?}");
        assert!(totals[3][1] < totals[3][0], "{totals:?}");
    }

    #[test]
    fn paper_fixture_wilderness_and_mismatched_grids_are_not_audited() {
        let fixture = generate(PAPER_FIXTURE).unwrap();
        let nav = NavBake::bake(&fixture).unwrap();
        assert!(fixture.region.settlement.plaza.is_some());
        assert!(audit_fragile_approaches(&fixture.region, &nav, &[]).is_empty());
        // The same town under another ID is audited.
        let mut region = fixture.region.clone();
        region.id.x = 1;
        assert!(!audit_fragile_approaches(&region, &nav, &[]).is_empty());
        let mut short = nav.clone();
        short.cells.pop();
        assert!(audit_fragile_approaches(&region, &short, &[]).is_empty());
        region.settlement.plaza = None;
        assert!(audit_fragile_approaches(&region, &nav, &[]).is_empty());
    }

    #[test]
    fn resource_assignment_reserves_distinct_sites_and_minimizes_total_transfer() {
        let mut region = islands();
        // Sample 6 is cheapest for either missing kind, but spending it on
        // clay would leave a much more expensive ore conversion.
        region.biome_weights[6] = [87, 86, 82, 0];
        region.biome_weights[7] = [130, 125, 0, 0];
        let fixed = repair_resources(WorldBundle::new(region.clone()).unwrap()).unwrap();
        region.biome_weights[6] = [84, 85, 86, 0];
        region.biome_weights[7] = [127, 128, 0, 0];
        assert_eq!(fixed.region, region);
        assert_eq!(repair_resources(fixed.clone()).unwrap(), fixed);
    }

    #[test]
    fn only_clay_is_preserved_and_ore_ties_use_height_then_row_major() {
        let mut region = islands();
        region.biome_weights[7] = [0, 128, 127, 0];
        for (rise, expected) in [(0, 6), (1, 8)] {
            region.heights_mm[8] = WATER_MM + rise;
            let fixed = repair_resources(WorldBundle::new(region.clone()).unwrap()).unwrap();
            let mut wanted = region.clone();
            wanted.biome_weights[expected] = [127, 0, 128, 0];
            assert_eq!(fixed.region, wanted);
        }
        region.biome_weights[6] = [127, 0, 0, 128];
        let complete = WorldBundle::new(region).unwrap();
        assert_eq!(repair_resources(complete.clone()).unwrap(), complete);
    }

    #[test]
    fn resource_assignment_reports_insufficient_walkable_interior() {
        let mut region = islands();
        for i in [8, 6] {
            region.water_mm[i] = Some(WATER_MM + 1);
            let result = repair_resources(WorldBundle::new(region.clone()).unwrap());
            assert_eq!(
                result.unwrap_err().to_string(),
                "Fewer than three reachable interior samples"
            );
        }
        region.water_mm.fill(Some(WATER_MM + 1));
        let result = repair_resources(WorldBundle::new(region).unwrap());
        assert_eq!(result.unwrap_err().to_string(), "No walkable actor spawn");
    }

    #[test]
    fn a_dry_steep_centre_uses_the_ground_its_gentle_steps_reach() {
        let repair = |region: &Region| repair_resources(WorldBundle::new(region.clone()).unwrap());
        let component = |region: &Region| {
            let nav = NavBake::bake(&WorldBundle::new(region.clone()).unwrap()).unwrap();
            assert_eq!(nav.cells[12], NavCell::Slope);
            actor_component(region, &nav).map(|id| (id, nav.components))
        };
        let mut dry = islands();
        dry.water_mm[12] = None;
        dry.heights_mm[12] += 800;

        // Only the step south is steep, so the actor belongs to the north.
        let mut north = dry.clone();
        north.heights_mm[17] -= 400;
        let (id, components) = component(&north).unwrap();
        assert!(id == components[7] && id != components[16]);
        let fixed = repair(&north).unwrap().region;
        assert_ne!(fixed, north);
        assert_eq!(fixed.biome_weights[15..], north.biome_weights[15..]);

        // Only the step north is steep. The south is not the first component,
        // nor the one a flooded centre would pick.
        let mut south = dry.clone();
        south.heights_mm[7] -= 400;
        let (id, components) = component(&south).unwrap();
        assert!(id == components[17] && id != components[6] && id != components[8]);

        // The sample to the north is steep as well, but still leads on.
        let mut onward = north.clone();
        onward.heights_mm[7] += 800;
        onward.heights_mm[2] -= 400;
        let (id, components) = component(&onward).unwrap();
        assert_eq!((id, components[7]), (components[6], 0));

        // Every step off the centre is steep.
        dry.heights_mm[12] += 1_000;
        assert_eq!(
            repair(&dry).unwrap_err().to_string(),
            "Actor spawn is cut off by steep ground or water"
        );
    }

    #[test]
    fn reachable_generation_preserves_complete_regions_and_matches_cached_output() {
        let cached = crate::RegionGenerator::default();
        for seed in [0, 5, 8, 42, 99, 1337] {
            let id = home(seed);
            let original = generate(id).unwrap();
            assert_eq!(crate::generate_reachable(id).unwrap(), original);
            assert_eq!(cached.generate_reachable(id).unwrap(), original);
        }
        let id = home(5625365687987180108);
        let fixed = crate::generate_reachable(id).unwrap();
        assert_ne!(fixed.blake3, generate(id).unwrap().blake3);
        assert_eq!(cached.generate_reachable(id).unwrap(), fixed);
        assert_eq!(cached.generate_reachable(id).unwrap(), fixed);
    }

    #[test]
    fn settled_default_region_passes_all_authored_constraints_without_edits() {
        let bundle = generate(home(42)).unwrap();
        let nav = NavBake::bake(&bundle).unwrap();
        let profile = BiomeProfile::for_region(home(42));
        let constraints = LandmarkConstraints::for_biome(&profile);
        let report = validate_landmarks(&bundle, &nav, &constraints);
        assert!(report.is_valid(), "{:?}", report.violations);
        assert!(report.settled);
        assert!(report.all_lots_connected);
        assert!(report.all_road_approaches_connected);
        assert!(report.border_connected);
        assert_eq!(report.max_plaza_slope_mm, 0);
        assert_eq!(report.max_building_slope_mm, 0);
        assert!(!report.spawn.unwrap().relocated);

        let mut copy = bundle.region.clone();
        let summary = solve_landmark_constraints(&mut copy, &constraints).unwrap();
        assert_eq!(summary.cells_graded, 0);
        assert_eq!(summary.water_updated, 0);
        assert_eq!(summary.scatter_pruned, 0);
        assert!(!summary.spawn_relocated);
        assert!(summary.report.is_valid());
        assert_eq!(copy, bundle.region);
    }

    #[test]
    fn solver_repairs_flooded_and_steep_landmarks_and_restores_connectivity() {
        let mut region = generate(home(42)).unwrap().region;
        let side = usize::from(region.side);
        let spacing = region.spacing_mm;
        let plaza_centre = region.settlement.plaza.as_ref().unwrap().centre;
        let px = (plaza_centre.0[0] as usize) / spacing as usize;
        let pz = (plaza_centre.0[2] as usize) / spacing as usize;

        // Inject a flooded pit under the plaza and a steep cliff across the first building.
        region.heights_mm[pz * side + px] = WATER_MM - 1_500;
        region.water_mm[pz * side + px] = Some(WATER_MM);
        let b0 = region.settlement.buildings[0].base;
        let bx = (b0.0[0] as usize) / spacing as usize;
        let bz = (b0.0[2] as usize) / spacing as usize;
        region.heights_mm[bz * side + bx] += 2_400;

        let broken_bundle = WorldBundle::new(region.clone()).unwrap();
        let broken_nav = NavBake::bake(&broken_bundle).unwrap();
        let constraints = LandmarkConstraints::default();
        let broken_report = validate_landmarks(&broken_bundle, &broken_nav, &constraints);
        assert!(!broken_report.is_valid());
        assert!(broken_report.violations.iter().any(|v| matches!(
            v,
            ConstraintViolation::PlazaFlooded { .. } | ConstraintViolation::FloodedSpawn { .. }
        )));
        assert!(
            broken_report
                .violations
                .iter()
                .any(|v| matches!(v, ConstraintViolation::BuildingSlopeExceeded { .. }))
        );

        let repaired = solve_landmark_constraints(&mut region, &constraints).unwrap();
        assert!(repaired.cells_graded > 0);
        assert!(repaired.water_updated > 0);
        assert!(
            repaired.report.is_valid(),
            "{:?}",
            repaired.report.violations
        );
        assert!(repaired.report.all_lots_connected);
        assert!(repaired.report.all_road_approaches_connected);
        assert!(repaired.report.border_connected);
    }

    #[test]
    fn solver_relocates_flooded_wilderness_spawn_deterministically() {
        // 5x5 region with a flooded centre (2, 2) and gentle dry ring around it (900 mm step <= 1000 mm).
        let mut heights = vec![WATER_MM + 400; 25];
        let mut water = vec![None; 25];
        heights[12] = WATER_MM - 500;
        water[12] = Some(WATER_MM);
        let mut region = Region {
            schema: REGION_SCHEMA,
            generator: REGION_GENERATOR,
            id: home(7),
            side: 5,
            spacing_mm: 2_000,
            heights_mm: heights,
            water_mm: water,
            biome_weights: vec![[255, 0, 0, 0]; 25],
            scatter: vec![],
            settlement: Settlement {
                centre: PositionMm([4_000, WATER_MM - 500, 4_000]),
                roads: vec![],
                plaza: None,
                buildings: vec![],
            },
        };

        let bundle = WorldBundle::new(region.clone()).unwrap();
        let nav = NavBake::bake(&bundle).unwrap();
        let resolved = solve_dry_spawn(&region, &nav).unwrap();
        assert!(resolved.relocated);
        assert!(resolved.border_connected);
        // Closest dry walkable interior cells are (1,2), (2,1), (2,3), (3,2) at dist 2000 mm.
        // Tie-break: lower X then lower Z -> [1, 2].
        assert_eq!(resolved.cell, [1, 2]);
        assert_eq!(resolved.displacement_mm, 2_000);

        // With a steep pit (1500 mm bank > 1000 mm slope cap), cardinal neighbours are Slope
        // and the solver skips them to pick the nearest walkable diagonal [1, 1].
        let mut steep = region.clone();
        steep.heights_mm.fill(WATER_MM + 1_000);
        steep.heights_mm[12] = WATER_MM - 500;
        let steep_bundle = WorldBundle::new(steep).unwrap();
        let steep_nav = NavBake::bake(&steep_bundle).unwrap();
        let steep_resolved = solve_dry_spawn(&steep_bundle.region, &steep_nav).unwrap();
        assert_eq!(steep_resolved.cell, [1, 1]);

        let constraints = LandmarkConstraints::default();
        assert!(validate_landmarks(&bundle, &nav, &constraints).is_valid());
        assert!(!validate_landmarks(&bundle, &nav, &constraints.strict()).is_valid());

        let repaired = solve_landmark_constraints(&mut region, &constraints).unwrap();
        assert!(repaired.spawn_relocated);
        assert_eq!(region.settlement.centre, resolved.position);
        assert!(repaired.report.is_valid());
    }

    #[test]
    fn fully_submerged_region_reports_no_dry_spawn() {
        let region = Region {
            schema: REGION_SCHEMA,
            generator: REGION_GENERATOR,
            id: home(99),
            side: 5,
            spacing_mm: 2_000,
            heights_mm: vec![WATER_MM - 500; 25],
            water_mm: vec![Some(WATER_MM); 25],
            biome_weights: vec![[255, 0, 0, 0]; 25],
            scatter: vec![],
            settlement: Settlement {
                centre: PositionMm([4_000, WATER_MM - 500, 4_000]),
                roads: vec![],
                plaza: None,
                buildings: vec![],
            },
        };
        let bundle = WorldBundle::new(region).unwrap();
        let nav = NavBake::bake(&bundle).unwrap();
        assert_eq!(solve_dry_spawn(&bundle.region, &nav), None);
        let report = validate_landmarks(&bundle, &nav, &LandmarkConstraints::default());
        assert!(!report.is_valid());
        assert!(
            report
                .violations
                .contains(&ConstraintViolation::NoDrySpawnAvailable)
        );
    }
}
