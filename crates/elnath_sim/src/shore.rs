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

    /// Water depth in positive integer millimetres at `[x, z]`, or `0` on dry
    /// ground and right on the waterline.
    ///
    /// Guarantees 100% parity with [`Shore::submerged`]:
    /// `self.water_depth_mm(at) > 0` if and only if `self.submerged(at)`.
    /// Uses widened integer arithmetic (`i64`/`i128`) so extreme coordinates,
    /// elevations, and water levels never overflow.
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "no production caller reads a depth")
    )]
    pub fn water_depth_mm(&self, at: [i32; 2]) -> i64 {
        let Some((scaled, spacing)) = self.scaled_depth(at) else {
            return 0;
        };
        // Ceiling division preserves strict `> 0` parity even for
        // sub-millimetre depths along shallow shorelines.
        ((scaled + spacing - 1) / spacing).min(i64::MAX as i128) as i64
    }

    /// The unrounded depth of submerged ground at `[x, z]`, in millimetres
    /// times the spacing, with that spacing. `None` on dry ground.
    fn scaled_depth(&self, at: [i32; 2]) -> Option<(i128, i128)> {
        if self.side < 2 || self.spacing_mm <= 0 {
            return None;
        }
        let s = i64::from(self.spacing_mm);
        let max_cell = (self.side - 2) as i64;
        let cell = at.map(|v| (i64::from(v) / s).clamp(0, max_cell));
        let [fx, fz] = [0, 1].map(|k| i128::from((i64::from(at[k]) - cell[k] * s).clamp(0, s)));
        let near = cell[1] as usize * self.side + cell[0] as usize;
        let corners = [near, near + 1, near + self.side, near + self.side + 1];
        let level = corners.iter().filter_map(|&k| self.water_mm[k]).max()?;
        // The physics heightfield splits each cell between its +X and +Z
        // corners. Scaled by the spacing in i128, the height on it stays exact
        // and overflow-free across the entire i32 range.
        let [h00, h10, h01, h11] = corners.map(|k| i128::from(self.heights_mm[k]));
        let s128 = i128::from(s);
        let ground = if fx + fz <= s128 {
            h00 * s128 + (h10 - h00) * fx + (h01 - h00) * fz
        } else {
            h11 * s128 + (h01 - h11) * (s128 - fx) + (h10 - h11) * (s128 - fz)
        };
        let diff_scaled = i128::from(level) * s128 - ground;
        (diff_scaled > 0).then_some((diff_scaled, s128))
    }

    /// Whether the ground at `[x, z]` is below the water drawn over its cell.
    /// A cell holds water when any corner does, up to where the bank rises
    /// through the surface. Classified on the unrounded depth, so it never
    /// pays for the division that rounds a depth to millimetres.
    pub fn submerged(&self, at: [i32; 2]) -> bool {
        self.scaled_depth(at).is_some()
    }

    /// Dry points at least `margin_mm` from every edge, nearest to `from`
    /// first. Equal distances go to the lower X, then the lower Z. The lattice
    /// holds every terrain sample, and its outermost lines are moved in to the
    /// margin, so the walk along an edge is searched too.
    ///
    /// Works outward from `from` one lattice ring at a time, so a caller that
    /// stops early never pays for the rest of the region.
    pub fn dry_near(&self, from: [i32; 2], margin_mm: i32) -> impl Iterator<Item = [i32; 2]> {
        let cells = self.side as i32 - 1;
        let width = cells * self.spacing_mm;
        let parts = (self.spacing_mm + LATTICE_MM - 1) / LATTICE_MM;
        let last = cells * parts;
        let line = move |i: i32| {
            let at = i / parts * self.spacing_mm + i % parts * self.spacing_mm / parts;
            at.max(margin_mm).min(width - margin_mm)
        };
        // The last line at or before `from` on each axis. Lines never decrease,
        // so every line outside ring `r` is at least as far as the next one out.
        let centre = from.map(|v| {
            let (mut low, mut high) = (0, last);
            while low < high {
                let middle = (low + high + 1) / 2;
                if line(middle) <= v {
                    low = middle;
                } else {
                    high = middle - 1;
                }
            }
            low
        });
        let mut dry = BinaryHeap::new();
        let mut ring = 0;
        // Squared distance that no point outside the visited rings is within.
        let mut reach = Some(0);
        std::iter::from_fn(move || {
            loop {
                let ready = dry.peek().is_some_and(|&Reverse((distance, _))| {
                    reach.is_none_or(|reach: i64| distance < reach)
                });
                if ready || reach.is_none() {
                    return dry.pop().map(|Reverse((_, at))| at);
                }
                let [cx, cz] = centre;
                for z in (cz - ring).max(0)..=(cz + ring).min(last) {
                    // Whole rows at the ring's two Z edges, else its two X edges.
                    let step = if (z - cz).abs() == ring { 1 } else { 2 * ring };
                    for x in (cx - ring..=cx + ring).step_by(step as usize) {
                        if !(0..=last).contains(&x) {
                            continue;
                        }
                        let at = [x, z].map(line);
                        if !self.submerged(at) {
                            let [dx, dz] = [0, 1].map(|k| i64::from(at[k] - from[k]));
                            dry.push(Reverse((dx * dx + dz * dz, at)));
                        }
                    }
                }
                ring += 1;
                reach = [0, 1]
                    .into_iter()
                    .flat_map(|k| [(k, centre[k] - ring), (k, centre[k] + ring)])
                    .filter(|(_, i)| (0..=last).contains(i))
                    .map(|(k, i)| i64::from(line(i) - from[k]).pow(2))
                    .min();
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn shore_seams_select_the_positive_cell_before_taking_maximum() {
        for (center, rows) in [
            (
                None,
                [
                    [(30, true), (20, true), (20, true)],
                    [(10, true), (0, false), (0, false)],
                    [(10, true), (0, false), (0, false)],
                ],
            ),
            (
                Some(115),
                [
                    [(30, true), (20, true), (20, true)],
                    [(15, true), (15, true), (15, true)],
                    [(15, true), (15, true), (15, true)],
                ],
            ),
        ] {
            let mut water_mm = vec![None; 9];
            water_mm[0] = Some(130);
            water_mm[2] = Some(120);
            water_mm[4] = center;
            water_mm[6] = Some(110);
            let shore = Shore {
                side: 3,
                spacing_mm: 10,
                heights_mm: vec![100; 9],
                water_mm,
            };
            for (z, row) in (9..=11).zip(rows) {
                for (x, expected) in (9..=11).zip(row) {
                    let at = [x, z];
                    assert_eq!(
                        (shore.water_depth_mm(at), shore.submerged(at)),
                        expected,
                        "center={center:?}, at={at:?}"
                    );
                }
            }
        }
    }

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

    /// Reference implementation of the original `Shore::submerged` inequality
    /// using `i128` so tests cross-check `water_depth_mm` independently.
    fn reference_submerged(shore: &Shore, at: [i32; 2]) -> bool {
        let s = i64::from(shore.spacing_mm);
        let cell = at.map(|v| (i64::from(v) / s).clamp(0, (shore.side - 2) as i64));
        let [fx, fz] = [0, 1].map(|k| i128::from((i64::from(at[k]) - cell[k] * s).clamp(0, s)));
        let near = cell[1] as usize * shore.side + cell[0] as usize;
        let corners = [near, near + 1, near + shore.side, near + shore.side + 1];
        let Some(level) = corners.iter().filter_map(|&k| shore.water_mm[k]).max() else {
            return false;
        };
        let [h00, h10, h01, h11] = corners.map(|k| i128::from(shore.heights_mm[k]));
        let s128 = i128::from(s);
        let ground = if fx + fz <= s128 {
            h00 * s128 + (h10 - h00) * fx + (h01 - h00) * fz
        } else {
            h11 * s128 + (h01 - h11) * (s128 - fx) + (h10 - h11) * (s128 - fz)
        };
        ground < i128::from(level) * s128
    }

    #[test]
    fn the_waterline_follows_the_physics_triangles() {
        let shore = pit();
        assert!(shore.submerged([1_000, 1_000]));
        assert_eq!(shore.water_depth_mm([1_000, 1_000]), 500);
        // Halfway up the bank the ground meets the surface and counts as dry.
        assert!(shore.submerged([1_000, 501]));
        assert_eq!(shore.water_depth_mm([1_000, 501]), 1);
        assert!(!shore.submerged([1_000, 500]));
        assert_eq!(shore.water_depth_mm([1_000, 500]), 0);
        // The pit is the far corner of the first cell, whose near triangle is
        // flat, and the near corner of the last.
        assert!(!shore.submerged([500, 500]));
        assert_eq!(shore.water_depth_mm([500, 500]), 0);
        assert!(shore.submerged([751, 751]) && !shore.submerged([750, 750]));
        assert!(shore.submerged([1_249, 1_249]) && !shore.submerged([1_250, 1_250]));
        // In the other two cells the diagonal runs through the pit.
        assert!(shore.submerged([501, 1_000]) && !shore.submerged([500, 1_499]));
        assert!([0, 2_000].iter().all(|&v| !shore.submerged([v, v])));
    }

    #[test]
    fn water_depth_matches_submerged_across_dense_10k_grid_and_shallow_slope() {
        let shore = pit();
        // 101 x 101 = 10,201 grid samples spanning dry land, shoreline, and pit.
        let mut checked = 0usize;
        for iz in 0..=100 {
            for ix in 0..=100 {
                let at = [ix * 20, iz * 20];
                let depth = shore.water_depth_mm(at);
                let sub = shore.submerged(at);
                let ref_sub = reference_submerged(&shore, at);
                assert_eq!(sub, ref_sub, "at {at:?}");
                assert_eq!(depth > 0, sub, "parity mismatch at {at:?}: depth={depth}");
                assert!(depth >= 0);
                checked += 1;
            }
        }
        assert_eq!(checked, 10_201);

        // Shallow sub-millimetre submerged cell: 1 mm rise over 2,000 mm spacing.
        let shallow = Shore {
            side: 2,
            spacing_mm: 2_000,
            heights_mm: vec![99, 100, 100, 100],
            water_mm: vec![Some(100), None, None, None],
        };
        // At [1_999, 0], ground is 99 + 1999/2000 < 100, so sub-mm submerged => depth must be 1 > 0.
        assert!(shallow.submerged([1_999, 0]));
        assert_eq!(shallow.water_depth_mm([1_999, 0]), 1);
        assert!(!shallow.submerged([2_000, 0]));
        assert_eq!(shallow.water_depth_mm([2_000, 0]), 0);
    }

    #[test]
    fn submerged_ground_is_classified_before_the_depth_is_rounded() {
        // Water 100 mm over ground that rises 1 mm across the cell.
        let shore = Shore {
            side: 2,
            spacing_mm: 2_000,
            heights_mm: vec![99, 100, 99, 100],
            water_mm: vec![Some(100), None, None, None],
        };
        for (x, scaled, depth) in [
            (0, Some(2_000), 1),
            (1, Some(1_999), 1),
            (1_999, Some(1), 1),
            (2_000, None, 0),
        ] {
            let at = [x, 0];
            assert_eq!(shore.scaled_depth(at).map(|(d, _)| d), scaled, "{at:?}");
            assert_eq!(shore.submerged(at), scaled.is_some(), "{at:?}");
            assert_eq!(shore.water_depth_mm(at), depth, "{at:?}");
            assert_eq!(shore.submerged(at), reference_submerged(&shore, at));
        }
    }

    #[test]
    fn extreme_coordinates_and_elevations_never_overflow() {
        let extreme = Shore {
            side: 2,
            spacing_mm: i32::MAX,
            heights_mm: vec![i32::MIN, i32::MAX, i32::MAX, i32::MIN],
            water_mm: vec![Some(i32::MAX), Some(i32::MIN), None, Some(0)],
        };
        for at in [
            [i32::MIN, i32::MIN],
            [i32::MAX, i32::MAX],
            [i32::MIN, i32::MAX],
            [i32::MAX, i32::MIN],
            [0, 0],
            [1, 1],
        ] {
            let depth = extreme.water_depth_mm(at);
            let sub = extreme.submerged(at);
            assert_eq!(depth > 0, sub);
            assert_eq!(sub, reference_submerged(&extreme, at));
            assert!(depth >= 0);
        }
        // At [0, 0], ground = i32::MIN, water = i32::MAX => depth = 2^32 - 1.
        assert_eq!(
            extreme.water_depth_mm([0, 0]),
            i64::from(i32::MAX) - i64::from(i32::MIN)
        );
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

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(512))]

        #[test]
        fn dry_points_match_a_full_sort_of_the_lattice(
            side in 2usize..=6,
            spacing_mm in 1i32..=2_600,
            margin_part in 0i32..=100,
            from in prop::array::uniform2(-3_000i32..=16_000),
            cells in prop::collection::vec((0i32..=1_000, prop::option::of(0i32..=1_000)), 36),
        ) {
            let shore = Shore {
                side,
                spacing_mm,
                heights_mm: cells[..side * side].iter().map(|c| c.0).collect(),
                water_mm: cells[..side * side].iter().map(|c| c.1).collect(),
            };
            let cells = side as i32 - 1;
            let width = cells * spacing_mm;
            let margin_mm = width / 2 * margin_part / 100;
            let parts = (spacing_mm + LATTICE_MM - 1) / LATTICE_MM;
            let line = |i: i32| {
                let at = i / parts * spacing_mm + i % parts * spacing_mm / parts;
                at.max(margin_mm).min(width - margin_mm)
            };
            let mut all: Vec<_> = (0..=cells * parts)
                .flat_map(|z| (0..=cells * parts).map(move |x| [x, z].map(line)))
                .filter(|&at| !shore.submerged(at))
                .map(|at| {
                    let [dx, dz] = [0, 1].map(|k| i64::from(at[k] - from[k]));
                    (dx * dx + dz * dz, at)
                })
                .collect();
            all.sort();
            let expected: Vec<_> = all.into_iter().map(|(_, at)| at).collect();
            prop_assert_eq!(shore.dry_near(from, margin_mm).collect::<Vec<_>>(), expected);
        }

        #[test]
        fn water_depth_parity_on_random_cells_and_extreme_coords(
            spacing_mm in 1i32..=10_000,
            h00 in -50_000i32..=50_000,
            h10 in -50_000i32..=50_000,
            h01 in -50_000i32..=50_000,
            h11 in -50_000i32..=50_000,
            w00 in prop::option::of(-50_000i32..=50_000),
            w10 in prop::option::of(-50_000i32..=50_000),
            w01 in prop::option::of(-50_000i32..=50_000),
            w11 in prop::option::of(-50_000i32..=50_000),
            x in prop_oneof![-1_000i32..=11_000, Just(i32::MIN), Just(i32::MAX)],
            z in prop_oneof![-1_000i32..=11_000, Just(i32::MIN), Just(i32::MAX)],
        ) {
            let shore = Shore {
                side: 2,
                spacing_mm,
                heights_mm: vec![h00, h10, h01, h11],
                water_mm: vec![w00, w10, w01, w11],
            };
            let at = [x, z];
            let depth = shore.water_depth_mm(at);
            let sub = shore.submerged(at);
            let ref_sub = reference_submerged(&shore, at);
            prop_assert!(depth >= 0);
            prop_assert_eq!(sub, ref_sub);
            prop_assert_eq!(depth > 0, sub);
        }
    }
}
