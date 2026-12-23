//! Where the ground of one region lies under water, in integer millimetres.
//! An arriving actor is stood on the nearest dry ground instead.
use crate::Region;
use std::{cmp::Reverse, collections::BinaryHeap};

/// Dry ground is looked for on a lattice at least this fine.
const LATTICE_MM: i32 = 500;

pub(crate) struct Shore {
    side: usize,
    spacing_mm: i32,
    heights_mm: Vec<i32>,
    water_mm: Vec<Option<i32>>,
}

impl Shore {
    /// `region` has passed `WorldBundle::verify` and the terrain size limits.
    pub fn new(region: &Region) -> Self {
        Self {
            side: usize::from(region.side),
            spacing_mm: region.spacing_mm as i32,
            heights_mm: region.heights_mm.clone(),
            water_mm: region.water_mm.clone(),
        }
    }

    /// Whether the ground at `[x, z]` is below the water drawn over its cell.
    /// A cell holds water when any corner does, up to where the bank rises
    /// through the surface.
    pub fn submerged(&self, at: [i32; 2]) -> bool {
        let spacing = self.spacing_mm;
        let cell = at.map(|v| (v / spacing).clamp(0, self.side as i32 - 2));
        let [fx, fz] = [0, 1].map(|k| i64::from((at[k] - cell[k] * spacing).clamp(0, spacing)));
        let near = cell[1] as usize * self.side + cell[0] as usize;
        let corners = [near, near + 1, near + self.side, near + self.side + 1];
        let Some(level) = corners.iter().filter_map(|&k| self.water_mm[k]).max() else {
            return false;
        };
        // The physics heightfield splits each cell between its +X and +Z
        // corners. Scaled by the spacing, the height on it stays exact.
        let [h00, h10, h01, h11] = corners.map(|k| i64::from(self.heights_mm[k]));
        let s = i64::from(spacing);
        let ground = if fx + fz <= s {
            h00 * s + (h10 - h00) * fx + (h01 - h00) * fz
        } else {
            h11 * s + (h01 - h11) * (s - fx) + (h10 - h11) * (s - fz)
        };
        ground < i64::from(level) * s
    }

    /// Dry points at least `margin_mm` from every edge, nearest to `from`
    /// first. Equal distances go to the lower X, then the lower Z. The lattice
    /// holds every terrain sample, and its outermost lines are moved in to the
    /// margin, so the walk along an edge is searched too.
    pub fn dry_near(&self, from: [i32; 2], margin_mm: i32) -> impl Iterator<Item = [i32; 2]> {
        let cells = self.side as i32 - 1;
        let width = cells * self.spacing_mm;
        let parts = (self.spacing_mm + LATTICE_MM - 1) / LATTICE_MM;
        let line = move |i: i32| {
            let at = i / parts * self.spacing_mm + i % parts * self.spacing_mm / parts;
            at.max(margin_mm).min(width - margin_mm)
        };
        let lines = 0..=cells * parts;
        let mut dry: BinaryHeap<_> = lines
            .clone()
            .flat_map(|z| lines.clone().map(move |x| [x, z].map(line)))
            .filter(|&at| !self.submerged(at))
            .map(|at| {
                let [dx, dz] = [0, 1].map(|k| i64::from(at[k] - from[k]));
                Reverse((dx * dx + dz * dz, at))
            })
            .collect();
        std::iter::from_fn(move || dry.pop().map(|Reverse((_, at))| at))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two by two cells of one metre. The middle sample is a flooded pit.
    fn pit() -> Shore {
        let mut shore = Shore {
            side: 3,
            spacing_mm: 1_000,
            heights_mm: vec![1_000; 9],
            water_mm: vec![None; 9],
        };
        shore.heights_mm[4] = 0;
        shore.water_mm[4] = Some(500);
        shore
    }

    #[test]
    fn the_waterline_follows_the_physics_triangles() {
        let shore = pit();
        assert!(shore.submerged([1_000, 1_000]));
        // Halfway up the bank the ground meets the surface and counts as dry.
        assert!(shore.submerged([1_000, 501]));
        assert!(!shore.submerged([1_000, 500]));
        // The pit is the far corner of the first cell, whose near triangle is
        // flat, and the near corner of the last.
        assert!(!shore.submerged([500, 500]));
        assert!(shore.submerged([751, 751]) && !shore.submerged([750, 750]));
        assert!(shore.submerged([1_249, 1_249]) && !shore.submerged([1_250, 1_250]));
        // In the other two cells the diagonal runs through the pit.
        assert!(shore.submerged([501, 1_000]) && !shore.submerged([500, 1_499]));
        assert!([0, 2_000].iter().all(|&v| !shore.submerged([v, v])));
    }

    #[test]
    fn dry_points_come_nearest_first_then_by_x_and_z() {
        let shore = pit();
        let points: Vec<_> = shore.dry_near([1_000, 1_000], 100).collect();
        assert_eq!(
            points[..4],
            [[500, 1_000], [1_000, 500], [1_000, 1_500], [1_500, 1_000]]
        );
        // Every lattice point but the pit, with the outer lines on the margin.
        assert_eq!(points.len(), 24);
        assert!(points.iter().flatten().all(|v| (100..=1_900).contains(v)));
        assert!(points.contains(&[100, 1_900]));
    }

    #[test]
    fn a_region_under_water_has_no_dry_points() {
        let mut shore = pit();
        shore.water_mm.fill(Some(1_001));
        assert_eq!(shore.dry_near([400, 400], 100).next(), None);
    }
}
