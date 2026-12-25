//! Derived, unsaved non-combat sanctuary coverage (`MECHANICS_LOCK.md` §4).
//!
//! Covers every settlement building, road, plaza, market stall, and (in region
//! `[0, 0]`) the flooded-road crossing footprint, plus [`SANCTUARY_MARGIN_MM`].
use super::*;

/// Safety buffer around every protected settlement footprint in millimetres (8 m).
pub const SANCTUARY_MARGIN_MM: i32 = 8_000;

/// Half-width of the flooded-road crossing corridor in region `[0, 0]` (4 m).
const FLOODED_ROAD_HALF_WIDTH_MM: i32 = 4_000;

/// Horizontal axis-aligned rectangle in integer region millimetres (`[x, z]`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SanctuaryRect {
    pub min: [i32; 2],
    pub max: [i32; 2],
}

impl SanctuaryRect {
    /// Rectangle centred at `centre` with horizontal dimensions `size_xz`.
    pub const fn from_centre_size(centre: [i32; 2], size_xz: [u32; 2]) -> Self {
        let lo_x = (size_xz[0] / 2) as i32;
        let lo_z = (size_xz[1] / 2) as i32;
        let hi_x = size_xz[0].div_ceil(2) as i32;
        let hi_z = size_xz[1].div_ceil(2) as i32;
        Self {
            min: [
                centre[0].saturating_sub(lo_x),
                centre[1].saturating_sub(lo_z),
            ],
            max: [
                centre[0].saturating_add(hi_x),
                centre[1].saturating_add(hi_z),
            ],
        }
    }

    /// Degenerate point rectangle at `at`.
    pub const fn point(at: [i32; 2]) -> Self {
        Self { min: at, max: at }
    }

    /// Bounding rectangle spanning two points, expanded by `pad_mm` on each axis.
    pub const fn spanning(a: [i32; 2], b: [i32; 2], pad_mm: i32) -> Self {
        let min_x = if a[0] < b[0] { a[0] } else { b[0] };
        let max_x = if a[0] > b[0] { a[0] } else { b[0] };
        let min_z = if a[1] < b[1] { a[1] } else { b[1] };
        let max_z = if a[1] > b[1] { a[1] } else { b[1] };
        Self {
            min: [min_x.saturating_sub(pad_mm), min_z.saturating_sub(pad_mm)],
            max: [max_x.saturating_add(pad_mm), max_z.saturating_add(pad_mm)],
        }
    }

    /// Exact integer Euclidean check: whether `at` lies inside this rectangle
    /// or within `margin_mm` of its boundary.
    pub const fn within_margin(&self, at: [i32; 2], margin_mm: i32) -> bool {
        let cx = if at[0] < self.min[0] {
            self.min[0]
        } else if at[0] > self.max[0] {
            self.max[0]
        } else {
            at[0]
        };
        let cz = if at[1] < self.min[1] {
            self.min[1]
        } else if at[1] > self.max[1] {
            self.max[1]
        } else {
            at[1]
        };
        let dx = (at[0] as i128) - (cx as i128);
        let dz = (at[1] as i128) - (cz as i128);
        let r = margin_mm as i128;
        dx * dx + dz * dz <= r * r
    }
}

/// Derived, unsaved non-combat sanctuary footprints for one region.
#[derive(Clone, Debug, Default)]
pub(crate) struct Sanctuary {
    rects: Vec<SanctuaryRect>,
    flooded_road: Option<SanctuaryRect>,
}

impl Sanctuary {
    pub(crate) fn from_region(region: &Region, stall: PositionMm) -> Self {
        let settlement = &region.settlement;
        let is_origin_region = region.id.x == 0 && region.id.z == 0;
        let cap = settlement.buildings.len()
            + settlement.roads.len()
            + usize::from(settlement.plaza.is_some())
            + 1
            + usize::from(is_origin_region);
        let mut rects = Vec::with_capacity(cap);

        for building in &settlement.buildings {
            rects.push(SanctuaryRect::from_centre_size(
                xz(building.base),
                [building.size_mm[0], building.size_mm[2]],
            ));
        }
        for road in &settlement.roads {
            rects.push(SanctuaryRect::from_centre_size(
                xz(road.centre),
                road.size_xz_mm,
            ));
        }
        if let Some(plaza) = &settlement.plaza {
            rects.push(SanctuaryRect::from_centre_size(
                xz(plaza.centre),
                plaza.size_xz_mm,
            ));
        }
        rects.push(SanctuaryRect::point(xz(stall)));

        let flooded_road = is_origin_region.then(|| {
            let rect = SanctuaryRect::spanning(
                xz(stall),
                xz(settlement.centre),
                FLOODED_ROAD_HALF_WIDTH_MM,
            );
            rects.push(rect);
            rect
        });

        Self {
            rects,
            flooded_road,
        }
    }

    pub(crate) fn contains(&self, at: [i32; 2]) -> bool {
        self.rects
            .iter()
            .any(|rect| rect.within_margin(at, SANCTUARY_MARGIN_MM))
    }

    pub(crate) fn flooded_road(&self) -> Option<SanctuaryRect> {
        self.flooded_road
    }
}

impl Simulation {
    /// Whether horizontal region coordinate `xz` (`[x, z]` in millimetres) lies
    /// inside a non-combat sanctuary: any settlement building, road, plaza,
    /// market stall, or (in region `[0, 0]`) the flooded-road bridge footprint,
    /// including the [`SANCTUARY_MARGIN_MM`] (8 m) safety margin.
    pub fn in_sanctuary(&self, xz: [i32; 2]) -> bool {
        self.sanctuary.contains(xz)
    }

    /// Derived flooded-road / bridge sanctuary footprint in region `[0, 0]`,
    /// or `None` in non-origin regions.
    pub fn flooded_road_footprint(&self) -> Option<SanctuaryRect> {
        self.sanctuary.flooded_road()
    }
}
