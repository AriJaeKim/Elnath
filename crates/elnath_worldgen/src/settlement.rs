use super::{
    NavCell, SIDE, SPACING_MM, WALKABLE_SLOPE_MM_PER_STEP, WATER_MM, nav, position,
    terrain::{HALO, HEIGHT_RANGE_MM, height_mm, heights_mm, to_mm},
};
use elnath_core::{Building, BuildingKind, BuildingLayer, LotId, Paving, RegionId, Settlement};
use ghx_proc_gen::{
    generator::{
        RngMode,
        builder::GeneratorBuilder,
        model::ModelCollection,
        rules::RulesBuilder,
        socket::{SocketCollection, SocketsCartesian2D},
    },
    ghx_grid::cartesian::{coordinates::Cartesian2D, grid::CartesianGrid},
};
use symbios_ground::{HeightMap, derive_tile_seed};
use symbios_shape::{Interpreter, Quat, Scope, Vec3, grammar::parse_statement};

const LOT_STRIDE: usize = 6;
const APRON: usize = 5;
const MAX_RELIEF_MM: i32 = 4000;
const MIN_DRY_MM: i32 = WATER_MM + 500;

#[derive(Clone, Copy)]
pub struct Site {
    x: usize,
    z: usize,
    y_mm: i32,
    lots: usize,
    radius: usize,
}

impl Site {
    fn distance(self, x: usize, z: usize) -> usize {
        self.x.abs_diff(x).max(self.z.abs_diff(z))
    }

    pub fn contains(self, x: usize, z: usize) -> bool {
        self.distance(x, z) <= self.radius + APRON
    }

    fn smooth_height(self, ground: f32, steps: usize) -> f32 {
        let t = steps as f32 / APRON as f32;
        let weight = t * t * (3. - 2. * t);
        ground * weight + self.y_mm as f32 / HEIGHT_RANGE_MM * (1. - weight)
    }

    /// A steep patch is fine if another dry route survives. Use the bake's
    /// slope flags (both ends of an interior cliff are blocked) and stop at
    /// the first reachable seam, before buildings and scatter are placed.
    fn reaches_border(self, heights: &[i32]) -> bool {
        let mut cells = [NavCell::Walkable; SIDE * SIDE];
        nav::mark_slopes(&mut cells, heights, SIDE, WALKABLE_SLOPE_MM_PER_STEP);
        let mut seen = [false; SIDE * SIDE];
        let mut stack = [0usize; SIDE * SIDE];
        stack[0] = self.z * SIDE + self.x;
        seen[stack[0]] = true;
        let mut len = 1;
        while len != 0 {
            len -= 1;
            let i = stack[len];
            if i.is_multiple_of(SIDE)
                || i % SIDE == SIDE - 1
                || i / SIDE == 0
                || i / SIDE == SIDE - 1
            {
                return true;
            }
            for j in nav::neighbours(i, SIDE) {
                if !seen[j] && cells[j] == NavCell::Walkable && heights[j] >= WATER_MM {
                    seen[j] = true;
                    stack[len] = j;
                    len += 1;
                }
            }
        }
        false
    }

    /// The first centre in row-major order with the least relief around it.
    fn find(heights_mm: &[i32], lots: usize) -> Option<Self> {
        Self::find_with(heights_mm, lots, widen)
    }

    fn find_with(
        heights_mm: &[i32],
        lots: usize,
        mut widen: impl FnMut(&mut [i32], &mut [i32], &[i32], &[i32]),
    ) -> Option<Self> {
        // Half a lot pitch on either side of each street, plus the outer
        // buildings' half-width. Never change a seam or its normal samples.
        let radius = (lots - 1) * LOT_STRIDE / 2 + 2;
        let margin = radius + APRON + 1;
        let centres = SIDE - 2 * margin;
        // No square reaches the outer apron or seam. Lane zero corresponds to
        // x = margin, and the first vertical window is centred at z = margin.
        let edge = margin - radius;
        let rows: Vec<_> = heights_mm.as_chunks::<SIDE>().0[edge..SIDE - edge]
            .iter()
            .map(|row| {
                let mut low = [0; SIDE];
                low[..centres].copy_from_slice(&row[edge..edge + centres]);
                let mut high = low;
                for offset in edge + 1..=margin + radius {
                    let samples = &row[offset..offset + centres];
                    widen(&mut low[..centres], &mut high[..centres], samples, samples);
                }
                (low, high)
            })
            .collect();
        let mut best = None;
        let mut relief = MAX_RELIEF_MM + 1;
        for (z, window) in (margin..SIDE - margin).zip(rows.windows(2 * radius + 1)) {
            let (mut low, mut high) = window[0];
            // A wet sample stays wet and relief cannot decrease. Skip this
            // centre row if every first-row bound already rules out a win.
            if !(0..centres).any(|x| low[x] >= MIN_DRY_MM && high[x] - low[x] < relief) {
                continue;
            }
            for (row_low, row_high) in &window[1..] {
                widen(
                    &mut low[..centres],
                    &mut high[..centres],
                    &row_low[..centres],
                    &row_high[..centres],
                );
            }
            for (x, (low, high)) in (margin..SIDE - margin).zip(low.into_iter().zip(high)) {
                if low < MIN_DRY_MM || high - low >= relief {
                    continue;
                }
                relief = high - low;
                best = Some(Self {
                    x,
                    z,
                    y_mm: low + relief / 2,
                    lots,
                    radius,
                });
                if relief == 0 {
                    return best;
                }
            }
        }
        best
    }
}

/// Lower `low` and raise `high` to take in another run of ranges.
fn widen(low: &mut [i32], high: &mut [i32], lows: &[i32], highs: &[i32]) {
    for (low, &other) in low.iter_mut().zip(lows) {
        *low = (*low).min(other);
    }
    for (high, &other) in high.iter_mut().zip(highs) {
        *high = (*high).max(other);
    }
}

pub(super) enum Grading {
    Legacy,
    Connected,
}

pub(super) fn grade(map: &mut HeightMap, seed: u64, grading: Grading) -> Option<Site> {
    // Try a town or village first. Downsize on rough coasts, leaving wholly
    // unsuitable regions wild instead of reclaiming water or cutting cliffs.
    let largest = if seed.is_multiple_of(3) { 4 } else { 3 };
    let mut heights = heights_mm(map);
    let site = (2..=largest)
        .rev()
        .find_map(|lots| Site::find(&heights, lots))?;
    // Unversioned saves check the entire region digest. Keep the original
    // smooth grade even when it isolates the settlement.
    if matches!(grading, Grading::Legacy) {
        let extent = site.radius + APRON;
        for z in site.z - extent..=site.z + extent {
            for x in site.x - extent..=site.x + extent {
                let steps = site.distance(x, z).saturating_sub(site.radius);
                let ground = map.get(x + HALO, z + HALO);
                map.set(x + HALO, z + HALO, site.smooth_height(ground, steps));
            }
        }
        return Some(site);
    }
    grade_connected(map, site, &mut heights)
}

fn grade_connected(map: &mut HeightMap, site: Site, heights: &mut [i32]) -> Option<Site> {
    // Stage only the changed samples. The outermost ring stays at its
    // original height, including the normal samples next to region seams.
    let extent = site.radius + APRON - 1;
    let rows = site.z - extent..=site.z + extent;
    let columns = site.x - extent..=site.x + extent;
    let mut graded = [0.; SIDE * SIDE];
    for smooth in [true, false] {
        for z in rows.clone() {
            for x in columns.clone() {
                let steps = site.distance(x, z).saturating_sub(site.radius);
                let ground = map.get(x + HALO, z + HALO);
                let i = z * SIDE + x;
                graded[i] = if smooth {
                    site.smooth_height(ground, steps)
                } else {
                    // Clamp the original terrain to a band around the
                    // plateau, widening by one walkable step per ring.
                    let rise = (steps as u32 * WALKABLE_SLOPE_MM_PER_STEP) as i32;
                    to_mm(ground).clamp(site.y_mm - rise, site.y_mm + rise) as f32 / HEIGHT_RANGE_MM
                };
                heights[i] = to_mm(graded[i]);
            }
        }
        if site.reaches_border(heights) {
            for z in rows {
                for x in columns.clone() {
                    map.set(x + HALO, z + HALO, graded[z * SIDE + x]);
                }
            }
            return Some(site);
        }
    }
    None
}

fn layout(n: usize, seed: u64) -> Result<Vec<BuildingKind>, Box<dyn std::error::Error>> {
    let mut sockets = SocketCollection::new();
    let home = sockets.create();
    let forge = sockets.create();
    sockets.add_connection(home, [home, forge]);
    let mut models = ModelCollection::<Cartesian2D>::new();
    models.create(SocketsCartesian2D::Mono(home));
    models.create(SocketsCartesian2D::Mono(forge));
    let rules = RulesBuilder::new_cartesian_2d(models, sockets).build()?;
    // Pin one smithy. Its neighbours must be homes, so both uses are present.
    let mut solver = GeneratorBuilder::new()
        .with_rules(rules)
        .with_grid(CartesianGrid::new_cartesian_2d(
            n as u32, n as u32, false, false,
        ))
        .with_initial_nodes_raw(vec![((seed % (n * n) as u64) as usize, 1)])
        .with_rng(RngMode::Seeded(seed))
        .with_max_retry_count(2)
        .build()?;
    let (_, grid) = solver.generate_grid()?;
    Ok((0..n * n)
        .map(|i| {
            if grid.get_2d((i % n) as u32, (i / n) as u32).model_index == 0 {
                BuildingKind::Cottage
            } else {
                BuildingKind::Forge
            }
        })
        .collect())
}

fn grammar() -> Result<Interpreter, Box<dyn std::error::Error>> {
    let mut shapes = Interpreter::new();
    for statement in [
        "Cottage --> Extrude(rand(4, 6)) Split(Y) { ~1: Dwelling | 1.2: Thatch }",
        "Forge --> Extrude(rand(6, 7)) Split(Y) { 3: Workshop | ~1: Dwelling | 1: Tile }",
        r#"Workshop --> I("smithy")"#,
        r#"Dwelling --> I("timber_home")"#,
        r#"Thatch --> I("thatched_gable")"#,
        r#"Tile --> I("tile_roof")"#,
    ] {
        shapes.add_statement(parse_statement(statement)?)?;
    }
    Ok(shapes)
}

pub fn place(
    id: RegionId,
    seed: u64,
    site: Option<Site>,
    map: &HeightMap,
) -> Result<Settlement, Box<dyn std::error::Error>> {
    let Some(site) = site else {
        let mid = SIDE / 2;
        return Ok(Settlement {
            centre: position(mid, height_mm(map, mid, mid), mid),
            roads: vec![],
            plaza: None,
            buildings: vec![],
        });
    };
    let n = site.lots;
    let kinds = layout(n, seed)?;
    let mut shapes = grammar()?;
    let mut buildings = Vec::new();
    let x0 = site.x - site.radius + 2;
    let z0 = site.z - site.radius + 2;
    let at = |x, z| position(x, site.y_mm, z);
    for (i, &kind) in kinds.iter().enumerate() {
        let x = i % n;
        let z = i / n;
        let lot = LotId {
            region: id,
            slot: i as u8,
        };
        let (rule, width) = match kind {
            BuildingKind::Cottage => ("Cottage", 5.),
            BuildingKind::Forge => ("Forge", 7.),
        };
        shapes.seed = derive_tile_seed(seed, x as i32, z as i32);
        let scope = Scope::new(Vec3::ZERO, Quat::IDENTITY, Vec3::new(width, 0., 6.));
        let mut model = shapes.derive(scope, rule)?;
        model
            .terminals
            .sort_by(|a, b| a.scope.position.y.total_cmp(&b.scope.position.y));
        let layers: Vec<_> = model
            .terminals
            .into_iter()
            .map(|part| BuildingLayer {
                mesh: part.mesh_id,
                height_mm: (part.scope.size.y * 1000.).round() as u32,
            })
            .collect();
        if layers.is_empty() {
            return Err("empty building grammar".into());
        }
        buildings.push(Building {
            id: lot,
            kind,
            size_mm: [
                (width * 1000.) as u32,
                layers.iter().map(|l| l.height_mm).sum(),
                6000,
            ],
            layers,
            base: at(x0 + x * LOT_STRIDE, z0 + z * LOT_STRIDE),
            resident: super::residents::seed_resident(seed, lot, &kinds),
        });
    }
    // Connect every row and column. Widen the busiest intersection into a
    // plaza, preferring the first in row-major order on equal workshop counts.
    let mut roads = vec![];
    let length = 2 * site.radius as u32 * SPACING_MM;
    let street = |i| i * LOT_STRIDE + LOT_STRIDE / 2;
    let mut centre = at(site.x, site.z);
    let mut best = 0;
    for i in 0..n - 1 {
        roads.push(Paving {
            centre: at(x0 + street(i), site.z),
            size_xz_mm: [3000, length],
        });
        roads.push(Paving {
            centre: at(site.x, z0 + street(i)),
            size_xz_mm: [length, 3000],
        });
        for j in 0..n - 1 {
            let k = i * n + j;
            let count = [k, k + 1, k + n, k + n + 1]
                .into_iter()
                .filter(|&s| kinds[s] == BuildingKind::Forge)
                .count();
            if count > best {
                centre = at(x0 + street(j), z0 + street(i));
                best = count;
            }
        }
    }
    Ok(Settlement {
        centre,
        roads,
        plaza: Some(Paving {
            centre,
            size_xz_mm: [4800; 2],
        }),
        buildings,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn home_regions() -> impl Iterator<Item = RegionId> {
        // Match the 64 home regions in tests/zero_drift.rs.
        let edges = [0, 1, 7, 8, 42, 99, u32::MAX as u64, u64::MAX - 1, u64::MAX];
        let spread = (1..).map(|i: u64| i.wrapping_mul(0x9E37_79B9_7F4A_7C15));
        edges
            .into_iter()
            .chain(spread)
            .take(64)
            .map(|seed| RegionId { seed, x: 0, z: 0 })
    }

    #[test]
    fn both_grades_keep_region_terrain_and_settlement_hashes() {
        use elnath_core::digest;
        // Both modes agreed on these homes before pruning. The dry ridge
        // tests below separately pin a case where their grades differ.
        let mut regions = Vec::new();
        let mut terrain = Vec::new();
        let mut settlements = Vec::new();
        for id in home_regions() {
            let legacy = crate::generate(id).unwrap();
            let connected = crate::generate_constrained(id).unwrap().bundle;
            assert_eq!(legacy.blake3, connected.blake3, "{id:?}");
            assert_eq!(
                legacy.region.heights_mm, connected.region.heights_mm,
                "{id:?}"
            );
            assert_eq!(
                legacy.region.settlement, connected.region.settlement,
                "{id:?}"
            );
            regions.push(legacy.blake3);
            terrain.push(digest(&legacy.region.heights_mm).unwrap());
            settlements.push(digest(&legacy.region.settlement).unwrap());
        }
        assert_eq!(regions.len(), 64);
        assert_eq!(
            digest(&regions).unwrap(),
            "7e68fd43d372fe128d9914c6d8ae8bd07918171316859222b4d532782d9da545"
        );
        assert_eq!(
            digest(&terrain).unwrap(),
            "38bdc607767aecb15e6e651cc0fa0dc9c2652d3585aa8a5576f6a2ee79e936f7"
        );
        assert_eq!(
            digest(&settlements).unwrap(),
            "e900f53713f854f36109a60cb5b30bf1c45123148f6cda76109805183c1399e9"
        );
    }

    fn extrema_count(heights: &[i32], lots: usize) -> usize {
        let mut count = 0;
        Site::find_with(heights, lots, |low, high, lows, highs| {
            // Count the two zipped loops in widen, even for unequal slices.
            count += low.len().min(lows.len()) + high.len().min(highs.len());
            widen(low, high, lows, highs);
        });
        count
    }

    #[test]
    fn relief_search_prunes_at_least_thirty_percent_of_extrema() {
        // A dry ramp is flat along x but never along z. Every row must
        // finish the vertical pass, even after the first site wins.
        let ramp: Vec<_> = (0..SIDE * SIDE)
            .map(|i| MIN_DRY_MM + (i / SIDE) as i32)
            .collect();
        let lots = [4, 3, 2];
        let worst = lots.map(|n| extrema_count(&ramp, n));
        assert_eq!(worst, [114_576, 106_560, 82_560]);
        // Before pruning: min and max across width offsets for both
        // SIDE rows of centre lanes and centre rows of SIDE lanes.
        for (after, (width, centres)) in worst.into_iter().zip([(23, 31), (17, 37), (11, 43)]) {
            let before = 2 * width * (SIDE * centres + centres * SIDE);
            assert!(after * 10 <= before * 7);
        }

        let corners = crate::CornerCache::new(0);
        let mut totals = [0; 3];
        for id in home_regions() {
            let heights = heights_mm(&crate::terrain::elevation(id, &corners));
            for (total, n) in totals.iter_mut().zip(lots) {
                *total += extrema_count(&heights, n);
            }
        }
        assert_eq!(totals, [6_495_368, 6_246_784, 5_033_580]);
    }

    #[test]
    #[ignore = "release timing of settlement search only"]
    fn profile_settlement_search() {
        use std::{hint::black_box, time::Instant};
        let corners = crate::CornerCache::new(0);
        let inputs: Vec<_> = home_regions()
            .map(|id| heights_mm(&crate::terrain::elevation(id, &corners)))
            .collect();
        for lots in [4, 3, 2] {
            let sweep = || {
                for heights in &inputs {
                    black_box(Site::find(black_box(heights), black_box(lots)));
                }
            };
            for _ in 0..10 {
                sweep();
            }
            let mut ns = [0; 101];
            for sample in &mut ns {
                let start = Instant::now();
                for _ in 0..16 {
                    sweep();
                }
                *sample = start.elapsed().as_nanos() / (16 * inputs.len() as u128);
            }
            ns.sort_unstable();
            println!(
                "{lots} lots, ns/search p10/median/p90 = {}/{}/{}",
                ns[10], ns[50], ns[90]
            );
        }
    }

    const ID: RegionId = RegionId {
        seed: 1,
        x: 0,
        z: 0,
    };

    fn dry_bundle(map: &HeightMap) -> crate::WorldBundle {
        crate::WorldBundle::new(crate::Region {
            schema: crate::REGION_SCHEMA,
            generator: crate::REGION_GENERATOR,
            id: ID,
            side: SIDE as u16,
            spacing_mm: SPACING_MM,
            heights_mm: heights_mm(map),
            water_mm: vec![None; SIDE * SIDE],
            biome_weights: vec![[255, 0, 0, 0]; SIDE * SIDE],
            scatter: vec![],
            settlement: place(ID, 1, None, map).unwrap(),
        })
        .unwrap()
    }

    fn dry_ridge() -> HeightMap {
        let side = SIDE + 2 * HALO;
        let mut map = HeightMap::new(side, side, 0.1);
        for z in 0..SIDE {
            for x in 0..SIDE {
                let r = x.abs_diff(32).max(z.abs_diff(32)) as i32;
                let mm = if r <= 5 {
                    14_000 - 800 * r
                } else {
                    7_300.max(10_000 - 450 * (r - 5))
                };
                map.set(x + HALO, z + HALO, mm as f32 / HEIGHT_RANGE_MM);
            }
        }
        map
    }

    // Exclude building footprints when counting reachable terrain samples.
    fn measure(map: &HeightMap) -> (u32, usize, bool) {
        let bundle = dry_bundle(map);
        let heights = &bundle.region.heights_mm;
        let max_step = (0..heights.len())
            .flat_map(|i| nav::neighbours(i, SIDE).map(move |j| heights[i].abs_diff(heights[j])))
            .max()
            .unwrap();
        let nav = crate::NavBake::bake(&bundle).unwrap();
        let spawn = crate::solve_dry_spawn(&bundle.region, &nav).unwrap();
        assert_eq!(spawn.cell, [32, 32]);
        let component = nav.components[32 * SIDE + 32];
        let count = nav.components.iter().filter(|&&c| c == component).count();
        (max_step, count, spawn.border_connected)
    }

    #[test]
    fn legacy_generation_preserves_the_dry_ridge_save_hash() {
        // Pinned with the original generator, substituting only the elevation.
        let legacy = crate::generate_with(ID, dry_ridge(), Grading::Legacy).unwrap();
        assert_eq!(
            elnath_core::digest(&legacy.region.heights_mm).unwrap(),
            "ac898427b2b87263356d78267ef60eb04ca268d7519a24196c7fd75f10ca2e95"
        );
        assert_eq!(
            legacy.blake3,
            "41b8d1e68c711f417d15785b30541f2767e724f5f95b9981fda5473c0084f43a"
        );
    }

    #[test]
    fn grading_a_dry_ridge_keeps_the_border_reachable() {
        let map = dry_ridge();
        assert_eq!(measure(&map), (800, SIDE * SIDE, true));
        let legacy = crate::Ground::new(ID, map.clone(), Grading::Legacy);
        assert_eq!(measure(&legacy.terrain), (1_234, 169, false));
        let connected = crate::Ground::new(ID, map.clone(), Grading::Connected);
        let site = connected.site.unwrap();
        assert_eq!((site.x, site.z, site.lots), (32, 32, 2));
        assert_eq!(
            measure(&connected.terrain),
            (WALKABLE_SLOPE_MM_PER_STEP, SIDE * SIDE, true)
        );
        let repaired = crate::generate_with(ID, map, Grading::Connected).unwrap();
        assert_eq!(
            repaired.blake3,
            "508d70901971cb44502f0895d187cbc3156629300916f3b762277767165513da"
        );
        let town = crate::constrain(repaired).unwrap();
        assert!(town.validation.is_valid());
        assert!(town.spawn.border_connected);
    }

    #[test]
    fn a_stranded_dry_spawn_cannot_pass_grading_or_validation() {
        let side = SIDE + 2 * HALO;
        let mut map = HeightMap::new(side, side, 0.1);
        // No five-step apron can bridge this plateau to the low ground.
        for z in 0..SIDE {
            for x in 0..SIDE {
                let mm = if x.abs_diff(32).max(z.abs_diff(32)) <= 5 {
                    14_000
                } else {
                    7_300
                };
                map.set(x + HALO, z + HALO, mm as f32 / HEIGHT_RANGE_MM);
            }
        }
        let original = map.clone();
        assert!(grade(&mut map, 1, Grading::Connected).is_none());
        assert_eq!(map.data(), original.data());
        let bundle = dry_bundle(&map);
        let nav = crate::NavBake::bake(&bundle).unwrap();
        let spawn = crate::solve_dry_spawn(&bundle.region, &nav).unwrap();
        assert!(!spawn.border_connected);
        assert!(
            crate::constrain(bundle)
                .unwrap_err()
                .to_string()
                .contains("BorderDisconnected")
        );
    }

    #[test]
    fn rejects_flooded_and_steep_sites_before_grading() {
        let side = SIDE + 2 * HALO;
        let mut map = HeightMap::new(side, side, 0.1);
        assert!(grade(&mut map, 0, Grading::Legacy).is_none());
        for z in 0..side {
            for x in 0..side {
                map.set(x, z, if x % 2 == 0 { 0.5 } else { 0.8 });
            }
        }
        assert!(grade(&mut map, 0, Grading::Legacy).is_none());
    }

    #[test]
    fn the_chosen_site_is_the_first_with_the_least_relief() {
        let mut found = 0;
        for seed in 0..60u64 {
            // Coarse steps tie often. Later seeds are rougher and wetter.
            let heights: Vec<_> = (0..SIDE * SIDE)
                .map(|i| {
                    let patch =
                        derive_tile_seed(seed, (i % SIDE / 5) as i32, (i / SIDE / 5) as i32);
                    MIN_DRY_MM + (patch % (seed + 8)) as i32 * 100 - seed as i32 * 8
                })
                .collect();
            for lots in 2..=4 {
                let radius = (lots - 1) * LOT_STRIDE / 2 + 2;
                let centres = radius + APRON + 1..SIDE - radius - APRON - 1;
                let expected = centres
                    .clone()
                    .flat_map(|z| centres.clone().map(move |x| (z, x)))
                    .filter_map(|(z, x)| {
                        let square = (z - radius..=z + radius)
                            .flat_map(|z| &heights[z * SIDE + x - radius..=z * SIDE + x + radius]);
                        let low = *square.clone().min().unwrap();
                        let relief = square.max().unwrap() - low;
                        (low >= MIN_DRY_MM && relief <= MAX_RELIEF_MM).then_some((
                            relief,
                            z,
                            x,
                            low + relief / 2,
                        ))
                    })
                    .min();
                let site = Site::find(&heights, lots);
                found += usize::from(site.is_some());
                assert_eq!(
                    site.map(|s| (s.z, s.x, s.y_mm)),
                    expected.map(|(_, z, x, y_mm)| (z, x, y_mm)),
                );
            }
        }
        assert!((20..160).contains(&found), "one-sided fixture: {found}");
    }
}
