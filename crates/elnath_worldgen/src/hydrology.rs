//! Deterministic, pure-integer Priority-Flood depression filling, D8 flow
//! direction/accumulation, Strahler stream ordering, and watermill siting
//! (Polymath 63).
//!
//! All arithmetic is strictly integer (`i32` / `i64` / `u32` / `u64` / `u128`),
//! with zero floating-point operations, zero wall-clock reads, and zero
//! non-deterministic hash collections. Existing `Region` v2 generation digests
//! are completely untouched.

use elnath_core::{
    Region,
    serde::{Deserialize, Serialize},
};
use std::{
    cmp::Reverse,
    collections::{BinaryHeap, VecDeque},
    fmt,
};

/// Schema version for serialized [`HydrologyBake`] artifacts.
pub const HYDROLOGY_SCHEMA: u32 = 1;

/// Hard upper bound on grid cell count (`width * height`) to bound memory and
/// bake latency (`256 * 256 = 65_536`).
pub const MAX_HYDROLOGY_CELLS: usize = 65_536;

/// Default minimum upstream cell count required for a cell to receive a
/// nonzero Strahler stream order (`1` assigns Strahler order to every cell).
pub const DEFAULT_CHANNEL_THRESHOLD: u32 = 1;

/// D8 neighbor offsets `(dx, dy)` in canonical clockwise order starting East.
const D8_OFFSETS: [(i32, i32); 8] = [
    (1, 0),   // East
    (1, 1),   // SouthEast
    (0, 1),   // South
    (-1, 1),  // SouthWest
    (-1, 0),  // West
    (-1, -1), // NorthWest
    (0, -1),  // North
    (1, -1),  // NorthEast
];

/// Configuration knobs for [`HydrologyBake::bake_with_config`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(crate = "elnath_core::serde", deny_unknown_fields)]
pub struct HydrologyConfig {
    /// Minimum upstream cell count (`flow_acc`) required to classify a cell as
    /// part of the Strahler stream network (`>= 1`; `0` is treated as `1`).
    pub channel_threshold: u32,
}

impl Default for HydrologyConfig {
    fn default() -> Self {
        Self {
            channel_threshold: DEFAULT_CHANNEL_THRESHOLD,
        }
    }
}

/// Typed validation errors returned by [`HydrologyBake::bake`] and checked
/// deserialization (`TryFrom<RawHydrologyBake>`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(crate = "elnath_core::serde")]
pub enum HydrologyError {
    /// `width * height` overflowed `usize`.
    DimensionOverflow { width: usize, height: usize },
    /// `width * height` exceeded [`MAX_HYDROLOGY_CELLS`].
    GridTooLarge { cells: usize, max: usize },
    /// `elevations_mm.len()` did not equal `width * height`.
    LengthMismatch { expected: usize, actual: usize },
    /// Serialized `schema` did not match [`HYDROLOGY_SCHEMA`].
    UnsupportedSchema { found: u32, expected: u32 },
    /// Serialized `channel_threshold` was `0` (must be `>= 1`).
    InvalidChannelThreshold { value: u32 },
    /// A serialized per-cell vector length did not equal `width * height`.
    FieldLengthMismatch {
        field: &'static str,
        expected: usize,
        actual: usize,
    },
    /// A boundary cell had a non-`Pit` flow direction.
    BoundaryNotPit { idx: usize },
    /// An interior cell was marked `Pit` instead of draining downstream.
    InteriorPit { idx: usize },
    /// An interior cell's `FlowDir` stepped outside the grid bounds.
    FlowOutOfBounds { idx: usize },
    /// An interior cell flowed strictly uphill (`filled_mm[next] > filled_mm[idx]`).
    UphillFlow {
        idx: usize,
        next: usize,
        from_mm: i32,
        to_mm: i32,
    },
    /// `flow_dir` graph contained a cycle.
    FlowCycleDetected,
    /// `flow_acc` did not match exact topological D8 accumulation.
    FlowAccMismatch {
        idx: usize,
        expected: u32,
        actual: u32,
    },
    /// `strahler_order` did not match exact Strahler stream order.
    StrahlerMismatch {
        idx: usize,
        expected: u8,
        actual: u8,
    },
    /// `watermill_scores` did not match `head_drop_mm * flow_acc`.
    WatermillScoreMismatch {
        idx: usize,
        expected: u64,
        actual: u64,
    },
}

impl fmt::Display for HydrologyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::DimensionOverflow { width, height } => {
                write!(
                    f,
                    "hydrology grid dimensions {width}x{height} overflow usize"
                )
            }
            Self::GridTooLarge { cells, max } => {
                write!(f, "hydrology grid has {cells} cells, exceeding max {max}")
            }
            Self::LengthMismatch { expected, actual } => {
                write!(
                    f,
                    "hydrology elevation slice length {actual} does not match expected {expected}"
                )
            }
            Self::UnsupportedSchema { found, expected } => {
                write!(
                    f,
                    "hydrology bake schema {found} does not match expected {expected}"
                )
            }
            Self::InvalidChannelThreshold { value } => {
                write!(
                    f,
                    "hydrology bake channel_threshold {value} must be at least 1"
                )
            }
            Self::FieldLengthMismatch {
                field,
                expected,
                actual,
            } => {
                write!(
                    f,
                    "hydrology bake field `{field}` length {actual} does not match expected {expected}"
                )
            }
            Self::BoundaryNotPit { idx } => {
                write!(f, "hydrology boundary cell {idx} must have FlowDir::Pit")
            }
            Self::InteriorPit { idx } => {
                write!(f, "hydrology interior cell {idx} cannot be FlowDir::Pit")
            }
            Self::FlowOutOfBounds { idx } => {
                write!(f, "hydrology interior cell {idx} flows out of grid bounds")
            }
            Self::UphillFlow {
                idx,
                next,
                from_mm,
                to_mm,
            } => {
                write!(
                    f,
                    "hydrology cell {idx} ({from_mm} mm) flows uphill to {next} ({to_mm} mm)"
                )
            }
            Self::FlowCycleDetected => {
                write!(f, "hydrology flow_dir graph contains a cycle")
            }
            Self::FlowAccMismatch {
                idx,
                expected,
                actual,
            } => {
                write!(
                    f,
                    "hydrology flow_acc[{idx}] is {actual}, expected {expected}"
                )
            }
            Self::StrahlerMismatch {
                idx,
                expected,
                actual,
            } => {
                write!(
                    f,
                    "hydrology strahler_order[{idx}] is {actual}, expected {expected}"
                )
            }
            Self::WatermillScoreMismatch {
                idx,
                expected,
                actual,
            } => {
                write!(
                    f,
                    "hydrology watermill_scores[{idx}] is {actual}, expected {expected}"
                )
            }
        }
    }
}

impl std::error::Error for HydrologyError {}

/// Canonical D8 flow direction (`0..=7`) or terminal boundary sink (`Pit`).
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(crate = "elnath_core::serde")]
pub enum FlowDir {
    East = 0,
    SouthEast = 1,
    South = 2,
    SouthWest = 3,
    West = 4,
    NorthWest = 5,
    North = 6,
    NorthEast = 7,
    Pit = 8,
}

impl FlowDir {
    /// All eight cardinal and diagonal flow directions in canonical index order.
    pub const ALL_DIRS: [Self; 8] = [
        Self::East,
        Self::SouthEast,
        Self::South,
        Self::SouthWest,
        Self::West,
        Self::NorthWest,
        Self::North,
        Self::NorthEast,
    ];

    /// Converts a canonical direction index (`0..=7`) to its [`FlowDir`].
    pub const fn from_index(dir: u8) -> Option<Self> {
        match dir {
            0 => Some(Self::East),
            1 => Some(Self::SouthEast),
            2 => Some(Self::South),
            3 => Some(Self::SouthWest),
            4 => Some(Self::West),
            5 => Some(Self::NorthWest),
            6 => Some(Self::North),
            7 => Some(Self::NorthEast),
            _ => None,
        }
    }

    /// Returns `(dx, dy)` step offset; `(0, 0)` for [`FlowDir::Pit`].
    pub const fn offset(self) -> (i32, i32) {
        match self {
            Self::East => D8_OFFSETS[0],
            Self::SouthEast => D8_OFFSETS[1],
            Self::South => D8_OFFSETS[2],
            Self::SouthWest => D8_OFFSETS[3],
            Self::West => D8_OFFSETS[4],
            Self::NorthWest => D8_OFFSETS[5],
            Self::North => D8_OFFSETS[6],
            Self::NorthEast => D8_OFFSETS[7],
            Self::Pit => (0, 0),
        }
    }

    /// Returns `true` if this direction steps diagonally (`len^2 == 2`).
    pub const fn is_diagonal(self) -> bool {
        matches!(
            self,
            Self::SouthEast | Self::SouthWest | Self::NorthWest | Self::NorthEast
        )
    }

    /// Returns `true` for [`FlowDir::Pit`].
    pub const fn is_pit(self) -> bool {
        matches!(self, Self::Pit)
    }

    /// Returns the downstream cell index for `idx` on a `width x height` grid,
    /// or `None` if `self` is [`FlowDir::Pit`] or steps outside the grid.
    pub fn step_index(self, idx: usize, width: usize, height: usize) -> Option<usize> {
        if self.is_pit() || width == 0 || height == 0 {
            return None;
        }
        let x = idx % width;
        let y = idx / width;
        if y >= height {
            return None;
        }
        let (dx, dy) = self.offset();
        let nx = i64::try_from(x).ok()?.checked_add(i64::from(dx))?;
        let ny = i64::try_from(y).ok()?.checked_add(i64::from(dy))?;
        let w = i64::try_from(width).ok()?;
        let h = i64::try_from(height).ok()?;
        if nx < 0 || ny < 0 || nx >= w || ny >= h {
            return None;
        }
        let ux = usize::try_from(nx).ok()?;
        let uy = usize::try_from(ny).ok()?;
        uy.checked_mul(width)?.checked_add(ux)
    }
}

/// Candidate hydropower / watermill site derived from local head drop and D8 discharge.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(crate = "elnath_core::serde", deny_unknown_fields)]
pub struct WatermillSite {
    pub idx: usize,
    pub x: usize,
    pub y: usize,
    /// Vertical drop in millimetres from this cell to its downstream neighbor.
    pub head_drop_mm: u32,
    /// Upstream D8 flow accumulation in cells (proportional to discharge `Q`).
    pub discharge_cells: u32,
    /// Strahler stream order at this cell.
    pub strahler_order: u8,
    /// Pure-integer siting power proxy: `u64::from(head_drop_mm) * u64::from(discharge_cells)`.
    pub score: u64,
}

/// Unchecked wire mirror validated by `#[serde(try_from = "RawHydrologyBake")]`.
#[derive(Debug, Clone, Deserialize)]
#[serde(crate = "elnath_core::serde", deny_unknown_fields)]
struct RawHydrologyBake {
    schema: u32,
    width: usize,
    height: usize,
    channel_threshold: u32,
    filled_mm: Vec<i32>,
    flow_dir: Vec<FlowDir>,
    flow_acc: Vec<u32>,
    strahler_order: Vec<u8>,
    watermill_scores: Vec<u64>,
}

/// Offline pure-integer hydrology bake over a row-major elevation grid.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(crate = "elnath_core::serde", try_from = "RawHydrologyBake")]
pub struct HydrologyBake {
    pub schema: u32,
    pub width: usize,
    pub height: usize,
    pub channel_threshold: u32,
    /// Priority-Flood depression-filled elevations in millimetres (`filled[i] >= raw[i]`).
    pub filled_mm: Vec<i32>,
    /// D8 flow direction per cell. Every boundary cell is [`FlowDir::Pit`];
    /// every interior cell points along an acyclic monotonically non-increasing
    /// drainage path to the boundary.
    pub flow_dir: Vec<FlowDir>,
    /// Upstream D8 cell accumulation count (`>= 1` for every cell).
    pub flow_acc: Vec<u32>,
    /// Strahler stream order per cell (`0` below `channel_threshold`, `1+` on channels).
    pub strahler_order: Vec<u8>,
    /// Per-cell watermill siting score (`head_drop_mm * flow_acc`).
    pub watermill_scores: Vec<u64>,
}

impl TryFrom<RawHydrologyBake> for HydrologyBake {
    type Error = HydrologyError;

    fn try_from(raw: RawHydrologyBake) -> Result<Self, Self::Error> {
        if raw.schema != HYDROLOGY_SCHEMA {
            return Err(HydrologyError::UnsupportedSchema {
                found: raw.schema,
                expected: HYDROLOGY_SCHEMA,
            });
        }
        if raw.channel_threshold == 0 {
            return Err(HydrologyError::InvalidChannelThreshold {
                value: raw.channel_threshold,
            });
        }
        let cells = raw
            .width
            .checked_mul(raw.height)
            .ok_or(HydrologyError::DimensionOverflow {
                width: raw.width,
                height: raw.height,
            })?;
        if cells > MAX_HYDROLOGY_CELLS {
            return Err(HydrologyError::GridTooLarge {
                cells,
                max: MAX_HYDROLOGY_CELLS,
            });
        }

        let check_len = |field: &'static str, actual: usize| -> Result<(), HydrologyError> {
            if actual != cells {
                Err(HydrologyError::FieldLengthMismatch {
                    field,
                    expected: cells,
                    actual,
                })
            } else {
                Ok(())
            }
        };
        check_len("filled_mm", raw.filled_mm.len())?;
        check_len("flow_dir", raw.flow_dir.len())?;
        check_len("flow_acc", raw.flow_acc.len())?;
        check_len("strahler_order", raw.strahler_order.len())?;
        check_len("watermill_scores", raw.watermill_scores.len())?;

        if cells > 0 {
            let max_x = raw.width.saturating_sub(1);
            let max_y = raw.height.saturating_sub(1);
            for idx in 0..cells {
                let x = idx % raw.width;
                let y = idx / raw.width;
                let dir = raw.flow_dir[idx];
                let on_boundary = x == 0 || y == 0 || x >= max_x || y >= max_y;
                if on_boundary {
                    if !dir.is_pit() {
                        return Err(HydrologyError::BoundaryNotPit { idx });
                    }
                } else {
                    if dir.is_pit() {
                        return Err(HydrologyError::InteriorPit { idx });
                    }
                    let Some(next) = dir.step_index(idx, raw.width, raw.height) else {
                        return Err(HydrologyError::FlowOutOfBounds { idx });
                    };
                    if raw.filled_mm[next] > raw.filled_mm[idx] {
                        return Err(HydrologyError::UphillFlow {
                            idx,
                            next,
                            from_mm: raw.filled_mm[idx],
                            to_mm: raw.filled_mm[next],
                        });
                    }
                }
            }

            let (expected_acc, expected_strahler, visited) = accumulate_and_strahler(
                raw.width,
                raw.height,
                &raw.flow_dir,
                raw.channel_threshold,
            );
            if visited != cells {
                return Err(HydrologyError::FlowCycleDetected);
            }
            for (idx, (&actual, &expected)) in
                raw.flow_acc.iter().zip(expected_acc.iter()).enumerate()
            {
                if actual != expected {
                    return Err(HydrologyError::FlowAccMismatch {
                        idx,
                        expected,
                        actual,
                    });
                }
            }
            for (idx, (&actual, &expected)) in raw
                .strahler_order
                .iter()
                .zip(expected_strahler.iter())
                .enumerate()
            {
                if actual != expected {
                    return Err(HydrologyError::StrahlerMismatch {
                        idx,
                        expected,
                        actual,
                    });
                }
            }
            let expected_scores = compute_watermill_scores(
                raw.width,
                raw.height,
                &raw.filled_mm,
                &raw.flow_dir,
                &raw.flow_acc,
            );
            for (idx, (&actual, &expected)) in raw
                .watermill_scores
                .iter()
                .zip(expected_scores.iter())
                .enumerate()
            {
                if actual != expected {
                    return Err(HydrologyError::WatermillScoreMismatch {
                        idx,
                        expected,
                        actual,
                    });
                }
            }
        }

        Ok(Self {
            schema: raw.schema,
            width: raw.width,
            height: raw.height,
            channel_threshold: raw.channel_threshold,
            filled_mm: raw.filled_mm,
            flow_dir: raw.flow_dir,
            flow_acc: raw.flow_acc,
            strahler_order: raw.strahler_order,
            watermill_scores: raw.watermill_scores,
        })
    }
}

impl HydrologyBake {
    /// Runs Priority-Flood depression filling, integer D8 flow routing, D8 flow
    /// accumulation, Strahler stream ordering, and watermill siting with default
    /// configuration (`channel_threshold = 1`).
    pub fn bake(
        width: usize,
        height: usize,
        elevations_mm: &[i32],
    ) -> Result<Self, HydrologyError> {
        Self::bake_with_config(width, height, elevations_mm, HydrologyConfig::default())
    }

    /// Runs the hydrology bake directly over a generated [`Region`]'s elevation
    /// grid without mutating or altering the region's pinned v2 digest.
    pub fn bake_region(region: &Region) -> Result<Self, HydrologyError> {
        let side = usize::from(region.side);
        Self::bake(side, side, &region.heights_mm)
    }

    /// Runs the hydrology bake with explicit [`HydrologyConfig`].
    pub fn bake_with_config(
        width: usize,
        height: usize,
        elevations_mm: &[i32],
        config: HydrologyConfig,
    ) -> Result<Self, HydrologyError> {
        let cells = width
            .checked_mul(height)
            .ok_or(HydrologyError::DimensionOverflow { width, height })?;
        if cells > MAX_HYDROLOGY_CELLS {
            return Err(HydrologyError::GridTooLarge {
                cells,
                max: MAX_HYDROLOGY_CELLS,
            });
        }
        if elevations_mm.len() != cells {
            return Err(HydrologyError::LengthMismatch {
                expected: cells,
                actual: elevations_mm.len(),
            });
        }

        let channel_threshold = config.channel_threshold.max(1);
        if cells == 0 {
            return Ok(Self {
                schema: HYDROLOGY_SCHEMA,
                width,
                height,
                channel_threshold,
                filled_mm: Vec::new(),
                flow_dir: Vec::new(),
                flow_acc: Vec::new(),
                strahler_order: Vec::new(),
                watermill_scores: Vec::new(),
            });
        }

        // Pass 1: Barnes et al. (2014) Priority-Flood depression filling with
        // deterministic min-heap ordered by `(filled_mm, flood_dist, idx)`.
        //
        // Recording exact equal-elevation BFS hop distance `flood_dist` guarantees
        // that `(filled_mm, flood_dist)` strictly decreases along a valid path from
        // every interior cell to the boundary — even on completely flat plains or
        // depressions saturated at `i32::MAX`.
        let (filled_mm, flood_dist) = priority_flood(width, height, elevations_mm);

        // Pass 2: Integer D8 flow directions (exact `u128` squared-slope comparison
        // on strictly downhill neighbors, falling back to shortest `flood_dist` on
        // flats and filled depressions).
        let flow_dir = compute_d8_flow_dirs(width, height, &filled_mm, &flood_dist);

        // Pass 3: Topological Kahn traversal over the acyclic D8 forest for exact
        // integer flow accumulation and Strahler stream order.
        let (flow_acc, strahler_order, _visited) =
            accumulate_and_strahler(width, height, &flow_dir, channel_threshold);

        // Pass 4: Pure-integer watermill siting score (`head_drop_mm * flow_acc`).
        let watermill_scores =
            compute_watermill_scores(width, height, &filled_mm, &flow_dir, &flow_acc);

        Ok(Self {
            schema: HYDROLOGY_SCHEMA,
            width,
            height,
            channel_threshold,
            filled_mm,
            flow_dir,
            flow_acc,
            strahler_order,
            watermill_scores,
        })
    }

    /// Total cell count (`width * height`).
    pub const fn cell_count(&self) -> usize {
        self.width.saturating_mul(self.height)
    }

    /// Returns `true` if `(x, y)` lies on or outside the outer perimeter of the grid.
    pub const fn is_boundary(&self, x: usize, y: usize) -> bool {
        self.width == 0
            || self.height == 0
            || x == 0
            || y == 0
            || x >= self.width.saturating_sub(1)
            || y >= self.height.saturating_sub(1)
    }

    /// Converts `(x, y)` to a row-major cell index if in bounds.
    pub fn index(&self, x: usize, y: usize) -> Option<usize> {
        if x < self.width && y < self.height {
            y.checked_mul(self.width)?.checked_add(x)
        } else {
            None
        }
    }

    /// Returns the sum of [`flow_acc`](Self::flow_acc) across all boundary
    /// outflow cells (`is_boundary` / `FlowDir::Pit`). Always equals
    /// `width * height` for every valid bake.
    pub fn total_boundary_outflow(&self) -> u64 {
        if self.width == 0 || self.height == 0 {
            return 0;
        }
        let mut sum = 0u64;
        for (idx, (&dir, &acc)) in self.flow_dir.iter().zip(self.flow_acc.iter()).enumerate() {
            let x = idx % self.width;
            let y = idx / self.width;
            if self.is_boundary(x, y) && dir.is_pit() {
                sum = sum.saturating_add(u64::from(acc));
            }
        }
        sum
    }

    /// Follows [`flow_dir`](Self::flow_dir) from `start_idx` until reaching a
    /// [`FlowDir::Pit`], returning the terminal outlet index if `start_idx` is
    /// in bounds.
    pub fn trace_outlet(&self, start_idx: usize) -> Option<usize> {
        let n = self.flow_dir.len();
        if start_idx >= n {
            return None;
        }
        let mut cur = start_idx;
        for _ in 0..=n {
            let dir = *self.flow_dir.get(cur)?;
            match dir.step_index(cur, self.width, self.height) {
                Some(next) => cur = next,
                None => return Some(cur),
            }
        }
        None
    }

    /// Returns up to `limit` highest-scoring nonzero watermill sites in strict
    /// deterministic order `(Reverse(score), idx)`.
    pub fn top_watermill_sites(&self, limit: usize) -> Vec<WatermillSite> {
        if limit == 0 || self.width == 0 || self.height == 0 {
            return Vec::new();
        }
        let mut sites = Vec::new();
        for (idx, &score) in self.watermill_scores.iter().enumerate() {
            if score == 0 {
                continue;
            }
            let Some(&dir) = self.flow_dir.get(idx) else {
                break;
            };
            let Some(&elev_u) = self.filled_mm.get(idx) else {
                break;
            };
            let Some(&discharge_cells) = self.flow_acc.get(idx) else {
                break;
            };
            let Some(&strahler_order) = self.strahler_order.get(idx) else {
                break;
            };
            let head_drop_mm = dir
                .step_index(idx, self.width, self.height)
                .and_then(|next| self.filled_mm.get(next).copied())
                .map(|elev_v| {
                    let drop = i64::from(elev_u) - i64::from(elev_v);
                    if drop > 0 { drop as u32 } else { 0 }
                })
                .unwrap_or(0);
            sites.push(WatermillSite {
                idx,
                x: idx % self.width,
                y: idx / self.width,
                head_drop_mm,
                discharge_cells,
                strahler_order,
                score,
            });
        }
        sites.sort_unstable_by(|a, b| b.score.cmp(&a.score).then_with(|| a.idx.cmp(&b.idx)));
        sites.truncate(limit);
        sites
    }
}

/// Barnes et al. (2014) Priority-Flood depression filling with exact equal-level
/// BFS distance (`flood_dist`) and deterministic `(elev_mm, flood_dist, idx)`
/// min-heap ordering.
fn priority_flood(width: usize, height: usize, elevations_mm: &[i32]) -> (Vec<i32>, Vec<u32>) {
    let n = elevations_mm.len();
    let mut filled = elevations_mm.to_vec();
    let mut flood_dist = vec![0u32; n];
    let mut closed = vec![false; n];
    let mut seeds: Vec<Reverse<(i32, u32, usize)>> = Vec::with_capacity(n);

    // Seed only the perimeter, without visiting the interior. Every heap key is
    // unique, so heapifying the seeds pops the same order as pushing them.
    for y in 0..height {
        // The first and last rows are whole; other rows have their two ends.
        let stride = if y == 0 || y + 1 == height {
            1
        } else {
            (width - 1).max(1)
        };
        for x in (0..width).step_by(stride) {
            let idx = y * width + x;
            closed[idx] = true;
            seeds.push(Reverse((elevations_mm[idx], 0, idx)));
        }
    }
    let mut open = BinaryHeap::from(seeds);

    while let Some(Reverse((elev_c, dist_c, idx_c))) = open.pop() {
        let cx = idx_c % width;
        let cy = idx_c / width;
        for (dx, dy) in D8_OFFSETS {
            let Some(nx) = cx.checked_add_signed(dx as isize) else {
                continue;
            };
            let Some(ny) = cy.checked_add_signed(dy as isize) else {
                continue;
            };
            if nx >= width || ny >= height {
                continue;
            }
            let nb = ny * width + nx;
            if closed[nb] {
                continue;
            }
            closed[nb] = true;
            let raw_nb = elevations_mm[nb];
            if raw_nb <= elev_c {
                filled[nb] = elev_c;
                let next_dist = dist_c.saturating_add(1);
                flood_dist[nb] = next_dist;
                open.push(Reverse((elev_c, next_dist, nb)));
            } else {
                // `filled` and `flood_dist` already hold `raw_nb` and 0.
                open.push(Reverse((raw_nb, 0, nb)));
            }
        }
    }

    (filled, flood_dist)
}

/// Computes integer D8 flow directions over the Priority-Flood surface.
///
/// - Boundary cells are always [`FlowDir::Pit`].
/// - Interior cells with at least one strictly lower neighbor pick the exact
///   steepest D8 descent via `u128` squared-slope comparison (`drop^2 / len^2`,
///   with `len^2 = 1` cardinal and `len^2 = 2` diagonal), breaking exact ties
///   by canonical [`FlowDir`] index (`0..=7`).
/// - Interior cells on flats or filled depressions pick the equal-elevation
///   neighbor with strictly smaller `flood_dist`, minimizing
///   `(flood_dist, is_diagonal, dir_index)`.
fn compute_d8_flow_dirs(
    width: usize,
    height: usize,
    filled_mm: &[i32],
    flood_dist: &[u32],
) -> Vec<FlowDir> {
    let n = filled_mm.len();
    let mut dirs = vec![FlowDir::Pit; n];
    if width < 3 || height < 3 {
        return dirs;
    }

    for y in 1..(height - 1) {
        let row = y * width;
        for x in 1..(width - 1) {
            let idx = row + x;
            let elev_u = filled_mm[idx];
            let dist_u = flood_dist[idx];

            // 1. Search strictly downhill neighbors using exact integer slope^2.
            let mut best_down_dir: Option<FlowDir> = None;
            let mut best_drop_sq: u128 = 0;
            let mut best_len_sq: u128 = 1;

            // 2. Track best equal-elevation strictly-closer-to-outlet neighbor
            //    for flats and Priority-Flood depressions.
            let mut best_flat_dir: Option<FlowDir> = None;
            let mut best_flat_key: (u32, u8, u8) = (u32::MAX, u8::MAX, u8::MAX);

            for (dir_i, &dir) in FlowDir::ALL_DIRS.iter().enumerate() {
                let (dx, dy) = D8_OFFSETS[dir_i];
                let nx = (x as isize + dx as isize) as usize;
                let ny = (y as isize + dy as isize) as usize;
                let nb = ny * width + nx;
                let elev_v = filled_mm[nb];

                if elev_v < elev_u {
                    let drop = (i64::from(elev_u) - i64::from(elev_v)) as u128;
                    let drop_sq = drop * drop;
                    let len_sq: u128 = if dir.is_diagonal() { 2 } else { 1 };
                    let better = match best_down_dir {
                        None => true,
                        // Compare `drop_sq / len_sq > best_drop_sq / best_len_sq`
                        // strictly so equal slopes preserve canonical `0..=7` order.
                        Some(_) => drop_sq * best_len_sq > best_drop_sq * len_sq,
                    };
                    if better {
                        best_down_dir = Some(dir);
                        best_drop_sq = drop_sq;
                        best_len_sq = len_sq;
                    }
                } else if elev_v == elev_u && best_down_dir.is_none() {
                    let dist_v = flood_dist[nb];
                    if dist_v < dist_u {
                        let key = (dist_v, u8::from(dir.is_diagonal()), dir_i as u8);
                        if key < best_flat_key {
                            best_flat_key = key;
                            best_flat_dir = Some(dir);
                        }
                    }
                }
            }

            if let Some(dir) = best_down_dir.or(best_flat_dir) {
                dirs[idx] = dir;
            }
        }
    }

    dirs
}

/// Topological Kahn pass computing exact D8 upstream accumulation (`u32`),
/// Strahler stream order (`u8`), and visited cell count (`visited == n` iff acyclic).
fn accumulate_and_strahler(
    width: usize,
    height: usize,
    flow_dir: &[FlowDir],
    channel_threshold: u32,
) -> (Vec<u32>, Vec<u8>, usize) {
    let n = flow_dir.len();
    let mut in_degree = vec![0u8; n];
    let mut downstream = vec![usize::MAX; n];

    for (idx, &dir) in flow_dir.iter().enumerate() {
        if let Some(next) = dir.step_index(idx, width, height) {
            downstream[idx] = next;
            in_degree[next] = in_degree[next].saturating_add(1);
        }
    }

    let mut queue = VecDeque::with_capacity(n);
    for (idx, &deg) in in_degree.iter().enumerate() {
        if deg == 0 {
            queue.push_back(idx);
        }
    }

    let mut flow_acc = vec![1u32; n];
    let mut strahler_max = vec![0u8; n];
    let mut strahler_max_count = vec![0u8; n];
    let mut strahler_order = vec![0u8; n];
    let mut visited = 0usize;

    while let Some(u) = queue.pop_front() {
        visited += 1;
        let acc_u = flow_acc[u];
        let order_u = if acc_u < channel_threshold {
            0
        } else {
            let max_in = strahler_max[u];
            if max_in == 0 {
                1
            } else if strahler_max_count[u] >= 2 {
                max_in.saturating_add(1)
            } else {
                max_in
            }
        };
        strahler_order[u] = order_u;

        let v = downstream[u];
        if v < n {
            flow_acc[v] = flow_acc[v].saturating_add(acc_u);
            if order_u > 0 {
                if order_u > strahler_max[v] {
                    strahler_max[v] = order_u;
                    strahler_max_count[v] = 1;
                } else if order_u == strahler_max[v] {
                    strahler_max_count[v] = strahler_max_count[v].saturating_add(1);
                }
            }
            in_degree[v] = in_degree[v].saturating_sub(1);
            if in_degree[v] == 0 {
                queue.push_back(v);
            }
        }
    }

    (flow_acc, strahler_order, visited)
}

/// Computes pure-integer watermill power proxy `head_drop_mm * flow_acc` per cell.
fn compute_watermill_scores(
    width: usize,
    height: usize,
    filled_mm: &[i32],
    flow_dir: &[FlowDir],
    flow_acc: &[u32],
) -> Vec<u64> {
    let n = filled_mm.len();
    let mut scores = vec![0u64; n];
    for idx in 0..n {
        if let Some(next) = flow_dir[idx].step_index(idx, width, height) {
            let drop = i64::from(filled_mm[idx]) - i64::from(filled_mm[next]);
            if drop > 0 {
                scores[idx] = (drop as u64) * u64::from(flow_acc[idx]);
            }
        }
    }
    scores
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::generate;
    use elnath_core::RegionId;
    use proptest::prelude::*;

    #[test]
    fn d8_one_unit_squared_slope_margins_survive_rotation() {
        use FlowDir::Pit;

        let dist = [0_u32, 0, 0, 0, 1, 0, 0, 0, 0];
        for (cardinal_idx, diagonal_idx, a_center, b_center) in [
            (5, 8, FlowDir::East, FlowDir::SouthEast),
            (5, 2, FlowDir::East, FlowDir::NorthEast),
            (7, 8, FlowDir::South, FlowDir::SouthEast),
            (7, 6, FlowDir::South, FlowDir::SouthWest),
            (3, 6, FlowDir::West, FlowDir::SouthWest),
            (3, 0, FlowDir::West, FlowDir::NorthWest),
            (1, 0, FlowDir::North, FlowDir::NorthWest),
            (1, 2, FlowDir::North, FlowDir::NorthEast),
        ] {
            // Twice the cardinal drop squared minus the diagonal drop squared is +1, then -1.
            for (cardinal_drop, diagonal_drop, expected_center) in
                [(5_741, 8_119, a_center), (13_860, 19_601, b_center)]
            {
                let mut filled = [0_i32; 9];
                filled[cardinal_idx] = -cardinal_drop;
                filled[diagonal_idx] = -diagonal_drop;
                assert_eq!(
                    compute_d8_flow_dirs(3, 3, &filled, &dist),
                    [Pit, Pit, Pit, Pit, expected_center, Pit, Pit, Pit, Pit],
                    "cardinal {cardinal_idx}, diagonal {diagonal_idx}, drops {cardinal_drop}/{diagonal_drop}"
                );
            }
        }
    }

    fn assert_hydrology_invariants(bake: &HydrologyBake, raw: &[i32]) {
        let n = bake.width * bake.height;
        assert_eq!(bake.filled_mm.len(), n);
        assert_eq!(bake.flow_dir.len(), n);
        assert_eq!(bake.flow_acc.len(), n);
        assert_eq!(bake.strahler_order.len(), n);
        assert_eq!(bake.watermill_scores.len(), n);

        // 1. Filled surface never lowers raw elevations; boundary is unchanged.
        for idx in 0..n {
            assert!(
                bake.filled_mm[idx] >= raw[idx],
                "cell {idx} filled {} < raw {}",
                bake.filled_mm[idx],
                raw[idx]
            );
            let x = idx % bake.width;
            let y = idx / bake.width;
            if bake.is_boundary(x, y) {
                assert_eq!(bake.filled_mm[idx], raw[idx]);
                assert_eq!(bake.flow_dir[idx], FlowDir::Pit);
            } else {
                assert_ne!(
                    bake.flow_dir[idx],
                    FlowDir::Pit,
                    "interior cell ({x},{y}) must drain to boundary"
                );
                let next = bake.flow_dir[idx]
                    .step_index(idx, bake.width, bake.height)
                    .expect("interior flow step must stay in bounds");
                assert!(
                    bake.filled_mm[next] <= bake.filled_mm[idx],
                    "non-monotone step from {idx} ({}) to {next} ({})",
                    bake.filled_mm[idx],
                    bake.filled_mm[next]
                );
            }
            assert!(bake.flow_acc[idx] >= 1);
            assert!(bake.flow_acc[idx] as usize <= n);
        }

        // 2. Every cell drains cleanly to a boundary outlet without cycles.
        for idx in 0..n {
            let outlet = bake
                .trace_outlet(idx)
                .expect("every cell must reach a boundary outlet without cycling");
            let ox = outlet % bake.width;
            let oy = outlet / bake.width;
            assert!(bake.is_boundary(ox, oy));
            assert_eq!(bake.flow_dir[outlet], FlowDir::Pit);
        }

        // 3. Exact D8 mass conservation: sum of boundary outflows == total cells.
        assert_eq!(bake.total_boundary_outflow(), n as u64);
    }

    #[test]
    fn degenerate_grids_and_validation_bounds() {
        // 0x0, 0x5, 5x0
        for (w, h) in [(0, 0), (0, 5), (5, 0)] {
            let bake = HydrologyBake::bake(w, h, &[]).unwrap();
            assert_eq!(bake.cell_count(), 0);
            assert_eq!(bake.total_boundary_outflow(), 0);
            assert!(bake.top_watermill_sites(4).is_empty());
            assert_eq!(bake.trace_outlet(0), None);
        }

        // 1x1
        let one = HydrologyBake::bake(1, 1, &[42]).unwrap();
        assert_hydrology_invariants(&one, &[42]);
        assert_eq!(one.flow_dir, vec![FlowDir::Pit]);
        assert_eq!(one.flow_acc, vec![1]);
        assert_eq!(one.strahler_order, vec![1]);
        assert_eq!(one.watermill_scores, vec![0]);

        // 2x2 (all boundary)
        let two = HydrologyBake::bake(2, 2, &[10, 20, 30, 40]).unwrap();
        assert_hydrology_invariants(&two, &[10, 20, 30, 40]);
        assert_eq!(two.total_boundary_outflow(), 4);

        // Extreme i32::MIN / i32::MAX basin with no overflow
        #[rustfmt::skip]
        let extreme = [
            i32::MAX, i32::MAX, i32::MAX,
            i32::MAX, i32::MIN, i32::MIN,
            i32::MAX, i32::MAX, i32::MAX,
        ];
        let ext_bake = HydrologyBake::bake(3, 3, &extreme).unwrap();
        assert_hydrology_invariants(&ext_bake, &extreme);
        // Center drains to East boundary cell `(2,1)` at i32::MIN.
        assert_eq!(ext_bake.filled_mm[4], i32::MIN);
        assert_eq!(ext_bake.flow_dir[4], FlowDir::East);

        // Flat grid at i32::MAX (must still drain without incrementing i32::MAX)
        let flat_max = vec![i32::MAX; 25];
        let flat_max_bake = HydrologyBake::bake(5, 5, &flat_max).unwrap();
        assert_hydrology_invariants(&flat_max_bake, &flat_max);

        // Flat grid at i32::MIN
        let flat_min = vec![i32::MIN; 25];
        let flat_min_bake = HydrologyBake::bake(5, 5, &flat_min).unwrap();
        assert_hydrology_invariants(&flat_min_bake, &flat_min);

        // Overflow, over-cap, and length mismatch errors
        assert_eq!(
            HydrologyBake::bake(usize::MAX, 2, &[]),
            Err(HydrologyError::DimensionOverflow {
                width: usize::MAX,
                height: 2,
            })
        );
        assert_eq!(
            HydrologyBake::bake(257, 256, &[]),
            Err(HydrologyError::GridTooLarge {
                cells: 257 * 256,
                max: MAX_HYDROLOGY_CELLS,
            })
        );
        assert_eq!(
            HydrologyBake::bake(3, 3, &[0; 8]),
            Err(HydrologyError::LengthMismatch {
                expected: 9,
                actual: 8,
            })
        );
    }

    #[test]
    fn depression_filling_raises_closed_pit_to_lowest_spillway() {
        // 5x5 bowl surrounded by rim at 1000 mm except one spillway at (2,4) = 500 mm.
        #[rustfmt::skip]
        let dem = [
            1000, 1000, 1000, 1000, 1000,
            1000,  200,  150,  200, 1000,
            1000,  150,   50,  150, 1000,
            1000,  200,  150,  200, 1000,
            1000, 1000,  500, 1000, 1000,
        ];
        let bake = HydrologyBake::bake(5, 5, &dem).unwrap();
        assert_hydrology_invariants(&bake, &dem);

        // All 9 interior basin cells are filled up to the spillway elevation 500 mm.
        for y in 1..4 {
            for x in 1..4 {
                assert_eq!(bake.filled_mm[y * 5 + x], 500);
                assert_eq!(bake.trace_outlet(y * 5 + x), Some(4 * 5 + 2));
            }
        }
        // Spillway at (2,4) collects itself + all 9 interior cells = 10.
        assert_eq!(bake.flow_acc[4 * 5 + 2], 10);
    }

    #[test]
    fn flat_plain_tie_breaking_is_deterministic_and_cardinal_first() {
        let flat = vec![500; 25];
        let a = HydrologyBake::bake(5, 5, &flat).unwrap();
        let b = HydrologyBake::bake(5, 5, &flat).unwrap();
        assert_eq!(a, b);
        assert_hydrology_invariants(&a, &flat);

        // Center cell (2,2) has equal flood_dist=1 on all four cardinal neighbors;
        // canonical order starts with East (0).
        assert_eq!(a.flow_dir[2 * 5 + 2], FlowDir::East);
        // (3,2) is adjacent to East boundary (4,2) at flood_dist=0 -> drains East.
        assert_eq!(a.flow_dir[2 * 5 + 3], FlowDir::East);
        // (1,2) is adjacent to West boundary (0,2) -> drains West.
        assert_eq!(a.flow_dir[2 * 5 + 1], FlowDir::West);
        // (2,1) is adjacent to North boundary (2,0) -> drains North.
        assert_eq!(a.flow_dir[5 + 2], FlowDir::North);
        // (2,3) is adjacent to South boundary (2,4) -> drains South.
        assert_eq!(a.flow_dir[3 * 5 + 2], FlowDir::South);
    }

    #[test]
    fn strahler_stream_order_increments_only_on_equal_order_confluence() {
        // 7x7 valley: two 2nd-order branches converge at (3,4) -> Strahler order 3,
        // then drain south to (3,5) -> (3,6).
        //
        // Left branch sources: (1,1) & (2,1) -> meet at (2,2) [order 2]
        // Right branch sources: (4,1) & (5,1) -> meet at (4,2) [order 2]
        // Both order-2 branches flow through (2,3)/(4,3) into (3,4) [order 3].
        #[rustfmt::skip]
        let dem = [
            9000, 9000, 9000, 9000, 9000, 9000, 9000,
            9000, 5000, 5000, 8000, 5000, 5000, 9000,
            9000, 8000, 4000, 8000, 4000, 8000, 9000,
            9000, 8000, 3000, 8000, 3000, 8000, 9000,
            9000, 8000, 8000, 2000, 8000, 8000, 9000,
            9000, 8000, 8000, 1000, 8000, 8000, 9000,
            9000, 9000, 9000,  500, 9000, 9000, 9000,
        ];
        let bake = HydrologyBake::bake(7, 7, &dem).unwrap();
        assert_hydrology_invariants(&bake, &dem);

        // Headwater cells at (1,1), (2,1), (4,1), (5,1) are order 1.
        assert_eq!(bake.strahler_order[7 + 1], 1);
        assert_eq!(bake.strahler_order[7 + 2], 1);
        assert_eq!(bake.strahler_order[7 + 4], 1);
        assert_eq!(bake.strahler_order[7 + 5], 1);

        // Confluences at (2,2) and (4,2) combine >= 2 order-1 streams -> order 2.
        assert_eq!(bake.strahler_order[2 * 7 + 2], 2);
        assert_eq!(bake.strahler_order[2 * 7 + 4], 2);

        // Main confluence at (3,4) combines two order-2 branches -> order 3!
        assert_eq!(bake.strahler_order[4 * 7 + 3], 3);
        // Adding a single order-1 hillslope tributary at (3,5) keeps order 3.
        assert_eq!(bake.strahler_order[5 * 7 + 3], 3);
    }

    #[test]
    fn watermill_siting_ranks_high_head_times_discharge_deterministically() {
        // 5x5 inclined trough draining south along column x=2 with a steep waterfall
        // drop from (2,2) = 4000 mm to (2,3) = 1500 mm (head drop = 2500 mm).
        #[rustfmt::skip]
        let dem = [
            9000, 9000, 9000, 9000, 9000,
            9000, 5000, 4500, 5000, 9000,
            9000, 4600, 4000, 4600, 9000,
            9000, 4200, 1500, 4200, 9000,
            9000, 9000, 1000, 9000, 9000,
        ];
        let bake_a = HydrologyBake::bake(5, 5, &dem).unwrap();
        let bake_b = HydrologyBake::bake(5, 5, &dem).unwrap();
        assert_hydrology_invariants(&bake_a, &dem);
        assert_eq!(bake_a.top_watermill_sites(5), bake_b.top_watermill_sites(5));

        let top = bake_a.top_watermill_sites(3);
        assert!(!top.is_empty());
        // Waterfall lip at (2,2) has head_drop_mm = 2500 and high upstream discharge.
        assert_eq!((top[0].x, top[0].y), (2, 2));
        assert_eq!(top[0].head_drop_mm, 2500);
        assert_eq!(
            top[0].score,
            u64::from(top[0].head_drop_mm) * u64::from(top[0].discharge_cells)
        );
    }

    #[test]
    fn is_boundary_is_overflow_safe_for_usize_max() {
        let bake = HydrologyBake::bake(5, 5, &[100; 25]).unwrap();
        assert!(bake.is_boundary(usize::MAX, 1));
        assert!(bake.is_boundary(1, usize::MAX));
        assert!(bake.is_boundary(usize::MAX, usize::MAX));
        assert!(bake.is_boundary(0, 2));
        assert!(bake.is_boundary(4, 2));
        assert!(!bake.is_boundary(2, 2));

        let empty = HydrologyBake::bake(0, 0, &[]).unwrap();
        assert!(empty.is_boundary(usize::MAX, 1));
    }

    #[test]
    fn checked_deserialization_rejects_corrupt_hydrology_bakes() {
        #[rustfmt::skip]
        let dem = [
            9000, 9000, 9000, 9000, 9000,
            9000, 5000, 4500, 5000, 9000,
            9000, 4600, 4000, 4600, 9000,
            9000, 4200, 1500, 4200, 9000,
            9000, 9000, 1000, 9000, 9000,
        ];
        let valid = HydrologyBake::bake(5, 5, &dem).unwrap();
        let json = serde_json::to_string(&valid).unwrap();
        let decoded: HydrologyBake = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded, valid);

        // Empty 0x0 roundtrip succeeds.
        let empty = HydrologyBake::bake(0, 0, &[]).unwrap();
        let empty_json = serde_json::to_string(&empty).unwrap();
        assert_eq!(
            serde_json::from_str::<HydrologyBake>(&empty_json).unwrap(),
            empty
        );

        // Unknown field rejected (`deny_unknown_fields`).
        let mut unknown: serde_json::Value = serde_json::from_str(&json).unwrap();
        unknown["rogue_field"] = serde_json::json!(123);
        assert!(serde_json::from_value::<HydrologyBake>(unknown).is_err());

        // Unsupported schema rejected.
        let mut bad_schema: serde_json::Value = serde_json::from_str(&json).unwrap();
        bad_schema["schema"] = serde_json::json!(HYDROLOGY_SCHEMA + 1);
        assert!(serde_json::from_value::<HydrologyBake>(bad_schema).is_err());

        // Zero channel_threshold rejected.
        let mut zero_thresh: serde_json::Value = serde_json::from_str(&json).unwrap();
        zero_thresh["channel_threshold"] = serde_json::json!(0);
        assert!(serde_json::from_value::<HydrologyBake>(zero_thresh).is_err());

        // Zero width with non-empty vectors rejected (guards div-by-zero).
        let mut zero_width: serde_json::Value = serde_json::from_str(&json).unwrap();
        zero_width["width"] = serde_json::json!(0);
        assert!(serde_json::from_value::<HydrologyBake>(zero_width).is_err());

        // Dimension overflow rejected.
        let mut dim_overflow: serde_json::Value = serde_json::from_str(&empty_json).unwrap();
        dim_overflow["width"] = serde_json::json!(usize::MAX);
        dim_overflow["height"] = serde_json::json!(2);
        assert!(serde_json::from_value::<HydrologyBake>(dim_overflow).is_err());

        // Grid over MAX_HYDROLOGY_CELLS rejected.
        let mut too_large: serde_json::Value = serde_json::from_str(&empty_json).unwrap();
        too_large["width"] = serde_json::json!(257);
        too_large["height"] = serde_json::json!(256);
        assert!(serde_json::from_value::<HydrologyBake>(too_large).is_err());

        // Truncated vector length rejected for every per-cell field.
        for field in [
            "filled_mm",
            "flow_dir",
            "flow_acc",
            "strahler_order",
            "watermill_scores",
        ] {
            let mut truncated: serde_json::Value = serde_json::from_str(&json).unwrap();
            truncated[field].as_array_mut().unwrap().pop();
            assert!(
                serde_json::from_value::<HydrologyBake>(truncated).is_err(),
                "truncating `{field}` must fail deserialization"
            );
        }

        // Boundary cell with non-Pit FlowDir rejected.
        let mut bad_boundary: serde_json::Value = serde_json::from_str(&json).unwrap();
        bad_boundary["flow_dir"][0] = serde_json::json!("East");
        assert!(serde_json::from_value::<HydrologyBake>(bad_boundary).is_err());

        // Interior cell marked Pit rejected.
        let mut interior_pit: serde_json::Value = serde_json::from_str(&json).unwrap();
        interior_pit["flow_dir"][2 * 5 + 2] = serde_json::json!("Pit");
        assert!(serde_json::from_value::<HydrologyBake>(interior_pit).is_err());

        // Interior cell flowing uphill rejected.
        let mut uphill: serde_json::Value = serde_json::from_str(&json).unwrap();
        // Center (2,2) has filled_mm = 4000; North neighbor (2,1) has 4500 -> uphill.
        uphill["flow_dir"][2 * 5 + 2] = serde_json::json!("North");
        assert!(serde_json::from_value::<HydrologyBake>(uphill).is_err());

        // Cyclic interior FlowDir on a flat grid rejected.
        let flat = HydrologyBake::bake(4, 4, &[500; 16]).unwrap();
        let mut cyclic: serde_json::Value = serde_json::to_value(&flat).unwrap();
        // (1,1) -> East -> (2,1), (2,1) -> West -> (1,1) creates a 2-cycle.
        cyclic["flow_dir"][4 + 1] = serde_json::json!("East");
        cyclic["flow_dir"][4 + 2] = serde_json::json!("West");
        assert!(serde_json::from_value::<HydrologyBake>(cyclic).is_err());

        // Tampered flow_acc rejected.
        let mut bad_acc: serde_json::Value = serde_json::from_str(&json).unwrap();
        bad_acc["flow_acc"][0] = serde_json::json!(999);
        assert!(serde_json::from_value::<HydrologyBake>(bad_acc).is_err());

        // Tampered strahler_order rejected.
        let mut bad_strahler: serde_json::Value = serde_json::from_str(&json).unwrap();
        bad_strahler["strahler_order"][2 * 5 + 2] = serde_json::json!(99);
        assert!(serde_json::from_value::<HydrologyBake>(bad_strahler).is_err());

        // Tampered watermill_scores rejected.
        let mut bad_score: serde_json::Value = serde_json::from_str(&json).unwrap();
        bad_score["watermill_scores"][2 * 5 + 2] = serde_json::json!(u64::MAX);
        assert!(serde_json::from_value::<HydrologyBake>(bad_score).is_err());
    }

    /// The flood as it was before perimeter-only seeding, kept as the oracle.
    fn full_scan_flood(width: usize, height: usize, raw: &[i32]) -> (Vec<i32>, Vec<u32>) {
        let mut filled = raw.to_vec();
        let mut dist = vec![0u32; raw.len()];
        let mut closed = vec![false; raw.len()];
        let mut open = BinaryHeap::new();
        for y in 0..height {
            for x in 0..width {
                if x == 0 || y == 0 || x + 1 == width || y + 1 == height {
                    let idx = y * width + x;
                    closed[idx] = true;
                    open.push(Reverse((raw[idx], 0u32, idx)));
                }
            }
        }
        while let Some(Reverse((elev, hops, idx))) = open.pop() {
            for (dx, dy) in D8_OFFSETS {
                let x = (idx % width).checked_add_signed(dx as isize);
                let y = (idx / width).checked_add_signed(dy as isize);
                let (Some(x), Some(y)) = (x, y) else {
                    continue;
                };
                if x >= width || y >= height || closed[y * width + x] {
                    continue;
                }
                let nb = y * width + x;
                closed[nb] = true;
                let (level, next) = if raw[nb] <= elev {
                    (elev, hops.saturating_add(1))
                } else {
                    (raw[nb], 0)
                };
                filled[nb] = level;
                dist[nb] = next;
                open.push(Reverse((level, next, nb)));
            }
        }
        (filled, dist)
    }

    fn assert_matches_full_scan(width: usize, height: usize, raw: &[i32]) {
        let expected = full_scan_flood(width, height, raw);
        assert_eq!(
            priority_flood(width, height, raw),
            expected,
            "{width}x{height}"
        );
        // Every bake output derives from the flood, so these pin the basins.
        let bake = HydrologyBake::bake(width, height, raw).unwrap();
        let dirs = compute_d8_flow_dirs(width, height, &expected.0, &expected.1);
        let (acc, order, _) = accumulate_and_strahler(width, height, &dirs, 1);
        assert_eq!(
            bake.watermill_scores,
            compute_watermill_scores(width, height, &expected.0, &dirs, &acc)
        );
        assert_eq!(bake.filled_mm, expected.0);
        assert_eq!(bake.flow_dir, dirs);
        assert_eq!(bake.flow_acc, acc);
        assert_eq!(bake.strahler_order, order);
    }

    #[test]
    fn perimeter_seeding_matches_the_full_scan_on_every_small_shape() {
        let mut state = 0x9e37_79b9_7f4a_7c15_u64;
        for height in 1..=12 {
            for width in 1..=12 {
                // A narrow range makes ties and depressions common.
                for range in [1, 4, 100_000] {
                    let raw: Vec<i32> = (0..width * height)
                        .map(|_| {
                            state ^= state << 13;
                            state ^= state >> 7;
                            state ^= state << 17;
                            (state % range) as i32
                        })
                        .collect();
                    assert_matches_full_scan(width, height, &raw);
                }
            }
        }
    }

    #[test]
    fn perimeter_seeding_matches_the_full_scan_on_generated_regions() {
        for seed in [0, 1, 8, 42, u64::MAX] {
            for (x, z) in [(0, 0), (-1, 0), (3, -2), (-7, 11)] {
                let region = generate(RegionId { seed, x, z }).unwrap().region;
                let side = usize::from(region.side);
                assert_matches_full_scan(side, side, &region.heights_mm);
            }
        }
    }

    #[test]
    fn bakes_real_generated_region_without_altering_worldgen() {
        let bundle = generate(RegionId {
            seed: 42,
            x: -1,
            z: 0,
        })
        .unwrap();
        let bake = HydrologyBake::bake_region(&bundle.region).unwrap();
        assert_hydrology_invariants(&bake, &bundle.region.heights_mm);
        assert_eq!(bake.width, 65);
        assert_eq!(bake.height, 65);
        assert_eq!(bake.total_boundary_outflow(), 65 * 65);
    }

    proptest! {
        #[test]
        fn prop_priority_flood_and_d8_conservation_hold_on_arbitrary_grids(
            width in 1usize..=16,
            height in 1usize..=16,
            elevs in prop::collection::vec(-50_000i32..=50_000i32, 256),
        ) {
            let n = width * height;
            let grid = &elevs[..n];
            let bake = HydrologyBake::bake(width, height, grid).unwrap();
            assert_hydrology_invariants(&bake, grid);

            // Determinism: baking the identical grid twice yields identical output.
            let repeat = HydrologyBake::bake(width, height, grid).unwrap();
            prop_assert_eq!(&bake, &repeat);
            prop_assert_eq!(bake.top_watermill_sites(8), repeat.top_watermill_sites(8));
        }

        #[test]
        fn prop_extreme_i32_values_never_overflow_or_panic(
            width in 1usize..=10,
            height in 1usize..=10,
            elevs in prop::collection::vec(
                prop_oneof![
                    Just(i32::MIN),
                    Just(i32::MIN + 1),
                    Just(-1),
                    Just(0),
                    Just(1),
                    Just(i32::MAX - 1),
                    Just(i32::MAX),
                ],
                100,
            ),
        ) {
            let n = width * height;
            let grid = &elevs[..n];
            let bake = HydrologyBake::bake(width, height, grid).unwrap();
            assert_hydrology_invariants(&bake, grid);
        }

        #[test]
        fn prop_flat_plains_are_deterministic_and_conserve_flow(
            width in 1usize..=12,
            height in 1usize..=12,
            level in any::<i32>(),
        ) {
            let grid = vec![level; width * height];
            let a = HydrologyBake::bake(width, height, &grid).unwrap();
            let b = HydrologyBake::bake(width, height, &grid).unwrap();
            prop_assert_eq!(&a, &b);
            assert_hydrology_invariants(&a, &grid);
            // Every cell stays at the exact flat elevation (never mutates/overflows).
            prop_assert!(a.filled_mm.iter().all(|&e| e == level));
            // Zero head drop on a flat plain => all watermill scores are zero.
            prop_assert!(a.watermill_scores.iter().all(|&s| s == 0));
            prop_assert!(a.top_watermill_sites(4).is_empty());
        }
    }
}
