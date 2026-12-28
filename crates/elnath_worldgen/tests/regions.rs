use elnath_core::{
    Biome, BuildingKind, Memory, NpcId, PositionMm, Region, RegionId, WorldBundle, digest,
};
use elnath_worldgen::generate;
use std::collections::{BTreeMap, HashSet};
use std::process::Command;

const ID: RegionId = RegionId {
    seed: 42,
    x: -1,
    z: 0,
};

#[test]
fn replay_after_neighbour_generation_keeps_the_same_digest() {
    let first = generate(ID).unwrap();
    let neighbour = generate(RegionId { x: 0, ..ID }).unwrap();
    let replay = generate(ID).unwrap();
    assert_eq!(first.blake3, replay.blake3);
    assert_ne!(first.blake3, neighbour.blake3);
    assert_ne!(first.region.heights_mm, neighbour.region.heights_mm);
    let other_ids: HashSet<_> = neighbour
        .region
        .settlement
        .buildings
        .iter()
        .map(|b| b.resident.id)
        .collect();
    assert!(!other_ids.is_empty());
    assert!(
        first
            .region
            .settlement
            .buildings
            .iter()
            .all(|b| !other_ids.contains(&b.resident.id))
    );
}

#[test]
fn water_and_scatter_follow_the_final_terrain() {
    let mut bundle = generate(ID).unwrap();
    let r = &mut bundle.region;
    assert!(r.water_mm.iter().any(Option::is_some));
    for (&height, &surface) in r.heights_mm.iter().zip(&r.water_mm) {
        assert_eq!(surface, (height < 7000).then_some(7000));
    }
    let mut visited = HashSet::new();
    assert_eq!(r.scatter.len(), 4);
    for (channel, zone) in r.scatter.iter().enumerate() {
        assert_eq!(zone.biome as usize, channel);
        assert!(!zone.foliage_sites.is_empty());
        assert!(!zone.prop_sites.is_empty());
        for &PositionMm([x, y, z]) in zone.foliage_sites.iter().chain(&zone.prop_sites) {
            assert!(visited.insert((x, z)));
            let col = x as usize / r.spacing_mm as usize;
            let row = z as usize / r.spacing_mm as usize;
            let side = usize::from(r.side);
            assert!((1..side - 1).contains(&col) && (1..side - 1).contains(&row));
            let i = row * side + col;
            assert_eq!(r.heights_mm[i], y);
            assert_eq!(r.water_mm[i], None);
            assert!(r.biome_weights[i][channel] > 0);
            for building in &r.settlement.buildings {
                let [bx, _, bz] = building.base.0;
                assert!(
                    x.abs_diff(bx) > building.size_mm[0] / 2
                        || z.abs_diff(bz) > building.size_mm[2] / 2
                );
            }
        }
    }
    r.water_mm.pop();
    assert!(!WorldBundle::new(bundle.region).unwrap().verify());
}

#[test]
fn cli_matches_library_and_tampering_changes_digest() {
    let output = Command::new(env!("CARGO_BIN_EXE_elnath_worldgen"))
        .args(["42", "-1", "0"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{:?}",
        String::from_utf8_lossy(&output.stderr)
    );
    let mut bundle: WorldBundle = serde_json::from_slice(&output.stdout).unwrap();
    assert!(bundle.verify());
    assert_eq!(bundle.blake3, digest(&bundle.region).unwrap());
    assert_eq!(bundle, generate(ID).unwrap());
    let other = generate(RegionId { seed: 43, ..ID }).unwrap();
    assert_ne!(bundle.region.heights_mm, other.region.heights_mm);
    assert_ne!(
        bundle.region.settlement.centre,
        other.region.settlement.centre
    );
    bundle.region.heights_mm[0] += 1;
    assert!(!bundle.verify());
}

#[test]
fn independent_regions_share_heights_and_biomes_on_both_axes() {
    for id in [
        ID,
        RegionId {
            seed: u64::MAX,
            x: i32::MIN,
            z: i32::MAX - 1,
        },
    ] {
        let east = generate(RegionId { x: id.x + 1, ..id }).unwrap().region;
        let south = generate(RegionId { z: id.z + 1, ..id }).unwrap().region;
        let origin = generate(id).unwrap().region;
        let n = usize::from(origin.side);
        for i in 0..n {
            for (other, a, b) in [(&east, i * n + n - 1, i * n), (&south, n * (n - 1) + i, i)] {
                assert_eq!(origin.heights_mm[a], other.heights_mm[b]);
                assert_eq!(origin.water_mm[a], other.water_mm[b]);
                assert_eq!(origin.biome_weights[a], other.biome_weights[b]);
            }
        }
    }
}

fn assert_dry_level(r: &Region, centre: PositionMm, size: [u32; 2]) {
    let [x, y, z] = centre.0;
    let samples = |mm: i32, span: u32| {
        let offset = span.div_ceil(2);
        (mm as u32 - offset) / r.spacing_mm..=(mm as u32 + offset).div_ceil(r.spacing_mm)
    };
    for row in samples(z, size[1]) {
        for col in samples(x, size[0]) {
            assert!(col < u32::from(r.side) && row < u32::from(r.side));
            let i = (row * u32::from(r.side) + col) as usize;
            assert_eq!(r.heights_mm[i], y);
            assert_eq!(r.water_mm[i], None);
        }
    }
}

#[test]
fn lots_are_grounded_populated_and_forbidden_neighbours_are_absent() {
    let mut ids = HashSet::new();
    for (seed, x, lots) in [(0, -1, 9), (42, -1, 9), (u64::MAX, -1, 4), (42, 0, 16)] {
        let r = generate(RegionId { seed, x, ..ID }).unwrap().region;
        assert!(r.biome_weights.iter().any(|v| *v != r.biome_weights[0]));
        let buildings = &r.settlement.buildings;
        let n = buildings.len().isqrt();
        assert_eq!(buildings.len(), lots);
        assert_eq!(buildings.len(), n * n);
        assert!(buildings.iter().any(|b| b.kind == BuildingKind::Forge));
        assert!(buildings.iter().any(|b| b.kind == BuildingKind::Cottage));
        let plaza = r.settlement.plaza.as_ref().unwrap();
        assert_eq!(r.settlement.centre, plaza.centre);
        assert_eq!(r.settlement.roads.len(), 2 * (n - 1));
        for paving in r.settlement.roads.iter().chain([plaza]) {
            assert_dry_level(&r, paving.centre, paving.size_xz_mm);
        }
        let mut names = HashSet::new();
        for (i, b) in buildings.iter().enumerate() {
            assert_eq!(b.id.region, r.id);
            assert_eq!(usize::from(b.id.slot), i);
            assert_eq!(b.resident.id, NpcId::Resident(b.id));
            assert_eq!(b.resident.memories, [Memory::Settled(b.id)]);
            let person = &b.resident;
            assert!(ids.insert(person.id));
            assert!(names.insert(&person.name));
            assert_eq!(person.home, b.id);
            assert!(buildings.iter().any(|other| other.id == person.workplace));
            assert_ne!(person.personality, person.secondary_trait);
            let record = serde_json::to_value(person).unwrap();
            for key in [
                "name",
                "personality",
                "secondary_trait",
                "background",
                "history",
                "motivation",
                "daily_drive",
            ] {
                assert!(!record[key].as_str().unwrap().trim().is_empty());
            }
            assert_dry_level(&r, b.base, [b.size_mm[0], b.size_mm[2]]);
            assert_eq!(
                b.layers.iter().map(|layer| layer.height_mm).sum::<u32>(),
                b.size_mm[1]
            );
            assert!(
                b.layers.last().unwrap().mesh.contains("roof")
                    || b.layers.last().unwrap().mesh.contains("gable")
            );
            let [x, y, z] = b.base.0;
            let cell = |mm: i32| mm as usize / r.spacing_mm as usize;
            assert_eq!(r.heights_mm[cell(z) * usize::from(r.side) + cell(x)], y);
            assert!(b.size_mm.iter().all(|&d| (3000..=7000).contains(&d)));
            if b.kind == BuildingKind::Forge {
                assert_eq!(b.layers[0].mesh, "smithy");
                if i % n != 0 {
                    assert_ne!(buildings[i - 1].kind, b.kind);
                }
                if i >= n {
                    assert_ne!(buildings[i - n].kind, b.kind);
                }
            }
        }
    }
}

#[test]
fn extreme_region_coordinates_repeat_and_share_their_seam() {
    for (seed, x, z) in [(0, i32::MIN, i32::MAX), (9999, i32::MAX - 1, i32::MIN)] {
        let id = RegionId { seed, x, z };
        let west = generate(id).unwrap();
        let east = generate(RegionId { x: x + 1, ..id }).unwrap();
        assert_eq!(west.blake3, generate(id).unwrap().blake3);
        assert!(west.verify() && east.verify());
        let side = usize::from(west.region.side);
        for row in 0..side {
            assert_eq!(
                west.region.heights_mm[(row + 1) * side - 1],
                east.region.heights_mm[row * side]
            );
        }
    }
}

/// `(row, col)` of a sample.
type PastureCell = (usize, usize);

/// One sample of the dry grass mask.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pasture {
    Grass,
    Other,
    /// Grass ties for the largest splat weight.
    Unknown,
}

/// Row-major sample grid. Neighbours outside it are unknown, never exposed.
struct PastureGrid {
    side: usize,
    mask: Vec<Pasture>,
    heights_mm: Vec<i32>,
    grass: Vec<u8>,
}

/// Four-connected dry grass. `cells` keeps discovery order.
struct PastureComponent {
    cells: Vec<usize>,
    /// Sides facing a known non-pasture sample.
    exposed_sides: usize,
    /// Sides facing a tie or the region boundary.
    unknown_sides: usize,
    /// Cells left after one four-neighbour erosion, all with known neighbours.
    core: Vec<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum PastureReject {
    NoDryGrass,
    /// Every cell has a known exposed side.
    NoCore,
    /// The missing edge or core cell depends on a tie or the region boundary.
    UnknownNeighbourhood,
}

/// Ordered by match quality, then lowest edge and core `(row, col)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct PasturePair {
    slope_gap_mm: u32,
    grass_gap: u8,
    edge: PastureCell,
    core: PastureCell,
}

#[derive(Debug)]
struct PastureRow {
    seed: u64,
    region: (i32, i32),
    cell: Option<PastureCell>,
    /// Erosion passes survived: 0 for the edge, 1 for the core.
    depth: Option<u8>,
    rejection_reason: Option<PastureReject>,
}

impl PastureGrid {
    fn from_region(r: &Region) -> Self {
        let side = usize::from(r.side);
        let paved: Vec<_> = r
            .settlement
            .roads
            .iter()
            .chain(&r.settlement.plaza)
            .map(|p| (p.centre.0, p.size_xz_mm))
            .chain(
                r.settlement
                    .buildings
                    .iter()
                    .map(|b| (b.base.0, [b.size_mm[0], b.size_mm[2]])),
            )
            .collect();
        let mask = (0..side * side)
            .map(|i| {
                let x = ((i % side) as u32 * r.spacing_mm) as i32;
                let z = ((i / side) as u32 * r.spacing_mm) as i32;
                // Any overlap with the sample's own spacing-sized cell excludes it.
                let settled = paved.iter().any(|&([cx, _, cz], [width, depth])| {
                    2 * x.abs_diff(cx) < width + r.spacing_mm
                        && 2 * z.abs_diff(cz) < depth + r.spacing_mm
                });
                if settled || r.water_mm[i].is_some() {
                    return Pasture::Other;
                }
                let weights = r.biome_weights[i];
                let grass = weights[Biome::Grass as usize];
                let rival = [Biome::Dirt, Biome::Rock, Biome::Snow]
                    .map(|biome| weights[biome as usize])
                    .into_iter()
                    .max()
                    .unwrap();
                match grass.cmp(&rival) {
                    std::cmp::Ordering::Greater => Pasture::Grass,
                    std::cmp::Ordering::Equal => Pasture::Unknown,
                    std::cmp::Ordering::Less => Pasture::Other,
                }
            })
            .collect();
        Self {
            side,
            mask,
            heights_mm: r.heights_mm.clone(),
            grass: r
                .biome_weights
                .iter()
                .map(|w| w[Biome::Grass as usize])
                .collect(),
        }
    }

    /// Flat, uniform grid. `#` is grass, `?` unknown and anything else other.
    fn from_rows(rows: &[&str]) -> Self {
        let side = rows.len();
        assert!(rows.iter().all(|row| row.len() == side));
        let mask: Vec<_> = rows
            .iter()
            .flat_map(|row| row.bytes())
            .map(|b| match b {
                b'#' => Pasture::Grass,
                b'?' => Pasture::Unknown,
                _ => Pasture::Other,
            })
            .collect();
        Self {
            side,
            heights_mm: vec![0; mask.len()],
            grass: vec![255; mask.len()],
            mask,
        }
    }

    /// Flat grid holding one rectangle of grass at `(row, col)`.
    fn with_rect(side: usize, (row, col): PastureCell, [rows, cols]: [usize; 2]) -> Self {
        let rect = |i: usize| {
            (row..row + rows).contains(&(i / side)) && (col..col + cols).contains(&(i % side))
        };
        Self {
            side,
            mask: (0..side * side)
                .map(|i| match rect(i) {
                    true => Pasture::Grass,
                    false => Pasture::Other,
                })
                .collect(),
            heights_mm: vec![0; side * side],
            grass: vec![255; side * side],
        }
    }

    fn at(&self, i: usize) -> PastureCell {
        (i / self.side, i % self.side)
    }

    /// North, west, east and south. None is outside the region.
    fn neighbours(&self, i: usize) -> [Option<usize>; 4] {
        let (row, col) = self.at(i);
        [
            (row > 0).then(|| i - self.side),
            (col > 0).then(|| i - 1),
            (col + 1 < self.side).then(|| i + 1),
            (row + 1 < self.side).then(|| i + self.side),
        ]
    }

    fn sides(&self, i: usize, kind: Pasture) -> usize {
        self.neighbours(i)
            .into_iter()
            .filter(|n| n.map_or(Pasture::Unknown, |n| self.mask[n]) == kind)
            .count()
    }

    /// Largest height step to a four-neighbour, in mm per sample.
    fn slope_mm(&self, i: usize) -> u32 {
        self.neighbours(i)
            .into_iter()
            .flatten()
            .map(|n| self.heights_mm[i].abs_diff(self.heights_mm[n]))
            .max()
            .unwrap()
    }

    fn components(&self, order: impl Iterator<Item = usize>) -> Vec<PastureComponent> {
        let mut seen = vec![false; self.mask.len()];
        let mut components = vec![];
        for start in order {
            if self.mask[start] != Pasture::Grass || seen[start] {
                continue;
            }
            seen[start] = true;
            let mut cells = vec![start];
            let mut next = 0;
            while let Some(&i) = cells.get(next) {
                next += 1;
                for n in self.neighbours(i).into_iter().flatten() {
                    if self.mask[n] == Pasture::Grass && !seen[n] {
                        seen[n] = true;
                        cells.push(n);
                    }
                }
            }
            let count = |kind| cells.iter().map(|&i| self.sides(i, kind)).sum();
            components.push(PastureComponent {
                exposed_sides: count(Pasture::Other),
                unknown_sides: count(Pasture::Unknown),
                core: cells
                    .iter()
                    .copied()
                    .filter(|&i| self.sides(i, Pasture::Grass) == 4)
                    .collect(),
                cells,
            });
        }
        components
    }

    fn pair(&self, component: &PastureComponent) -> Result<PasturePair, PastureReject> {
        if component.core.is_empty() {
            let undecided = |&i: &usize| self.sides(i, Pasture::Other) == 0;
            return Err(if component.cells.iter().any(undecided) {
                PastureReject::UnknownNeighbourhood
            } else {
                PastureReject::NoCore
            });
        }
        let traits = |i: usize| (self.slope_mm(i), self.grass[i], self.at(i));
        let cores: Vec<_> = component.core.iter().map(|&i| traits(i)).collect();
        component
            .cells
            .iter()
            .filter(|&&i| self.sides(i, Pasture::Other) > 0 && self.sides(i, Pasture::Unknown) == 0)
            .flat_map(|&i| {
                let (slope, grass, edge) = traits(i);
                cores
                    .iter()
                    .map(move |&(core_slope, core_grass, core)| PasturePair {
                        slope_gap_mm: slope.abs_diff(core_slope),
                        grass_gap: grass.abs_diff(core_grass),
                        edge,
                        core,
                    })
            })
            .min()
            // A finite component with no known edge is closed only by unknown sides.
            .ok_or(PastureReject::UnknownNeighbourhood)
    }

    /// Best pair of any component, or the furthest stage any component reached.
    fn best_pair(&self, components: &[PastureComponent]) -> Result<PasturePair, PastureReject> {
        let results: Vec<_> = components.iter().map(|c| self.pair(c)).collect();
        match results.iter().filter_map(|r| r.ok()).min() {
            Some(pair) => Ok(pair),
            None => Err(results
                .into_iter()
                .filter_map(Result::err)
                .max()
                .unwrap_or(PastureReject::NoDryGrass)),
        }
    }
}

fn pasture_rows(id: RegionId, result: Result<PasturePair, PastureReject>) -> Vec<PastureRow> {
    let row = |cell, depth, rejection_reason| PastureRow {
        seed: id.seed,
        region: (id.x, id.z),
        cell,
        depth,
        rejection_reason,
    };
    match result {
        Ok(pair) => vec![
            row(Some(pair.edge), Some(0), None),
            row(Some(pair.core), Some(1), None),
        ],
        Err(reason) => vec![row(None, None, Some(reason))],
    }
}

/// `[cells, exposed sides, unknown sides, core cells]` per component.
fn pasture_counts(grid: &PastureGrid) -> Vec<[usize; 4]> {
    grid.components(0..grid.mask.len())
        .iter()
        .map(|c| {
            [
                c.cells.len(),
                c.exposed_sides,
                c.unknown_sides,
                c.core.len(),
            ]
        })
        .collect()
}

fn pasture_choice(grid: &PastureGrid) -> Result<(PastureCell, PastureCell), PastureReject> {
    let components = grid.components(0..grid.mask.len());
    grid.best_pair(&components).map(|p| (p.edge, p.core))
}

#[test]
fn pasture_core_square_has_sixteen_interior_cells() {
    let grid = PastureGrid::with_rect(8, (1, 1), [6, 6]);
    assert_eq!(pasture_counts(&grid), [[36, 24, 0, 16]]);
    assert_eq!(pasture_choice(&grid), Ok(((1, 1), (2, 2))));
}

#[test]
fn pasture_core_ribbon_of_equal_area_has_none() {
    let grid = PastureGrid::with_rect(20, (1, 1), [2, 18]);
    assert_eq!(pasture_counts(&grid), [[36, 40, 0, 0]]);
    assert_eq!(pasture_choice(&grid), Err(PastureReject::NoCore));
}

#[test]
fn pasture_core_hole_exposes_its_inner_sides() {
    let mut grid = PastureGrid::with_rect(8, (1, 1), [6, 6]);
    grid.mask[3 * 8 + 3] = Pasture::Other;
    // The hole and its four neighbours, (2, 3), (3, 2), (3, 4) and (4, 3),
    // were all core cells of the solid square.
    assert_eq!(pasture_counts(&grid), [[35, 28, 0, 11]]);
    assert_eq!(pasture_choice(&grid), Ok(((1, 1), (2, 2))));
}

#[test]
fn pasture_core_diagonal_contact_does_not_join_components() {
    let grid = PastureGrid::from_rows(&[
        "........", ".###....", ".###....", ".###....", "....###.", "....###.", "....###.",
        "........",
    ]);
    assert_eq!(pasture_counts(&grid), [[9, 12, 0, 1]; 2]);
    let pairs: Vec<_> = grid
        .components(0..grid.mask.len())
        .iter()
        .map(|c| grid.pair(c).map(|p| (p.edge, p.core)))
        .collect();
    assert_eq!(pairs, [Ok(((1, 1), (2, 2))), Ok(((4, 4), (5, 5)))]);
}

#[test]
fn pasture_core_empty_mask_is_rejected() {
    let grid = PastureGrid::with_rect(8, (0, 0), [0, 0]);
    assert!(pasture_counts(&grid).is_empty());
    assert_eq!(pasture_choice(&grid), Err(PastureReject::NoDryGrass));
}

#[test]
fn pasture_core_boundary_and_ties_stay_unknown() {
    // Two clipped sides are unknown, so neither exposed nor eroded into core.
    let corner = PastureGrid::with_rect(8, (0, 0), [6, 6]);
    assert_eq!(pasture_counts(&corner), [[36, 12, 12, 16]]);
    assert_eq!(pasture_choice(&corner), Ok(((1, 5), (1, 1))));

    // No known edge exists when the pasture fills the region.
    let full = PastureGrid::with_rect(6, (0, 0), [6, 6]);
    assert_eq!(pasture_counts(&full), [[36, 0, 24, 16]]);
    assert_eq!(
        pasture_choice(&full),
        Err(PastureReject::UnknownNeighbourhood)
    );

    // The clipped middle cell might be core in the next region.
    let clipped = PastureGrid::with_rect(5, (0, 1), [2, 3]);
    assert_eq!(pasture_counts(&clipped), [[6, 7, 3, 0]]);
    assert_eq!(
        pasture_choice(&clipped),
        Err(PastureReject::UnknownNeighbourhood)
    );

    // An interior tie behaves the same way.
    let tie = PastureGrid::from_rows(&[".....", "..?..", ".###.", "..#..", "....."]);
    assert_eq!(pasture_counts(&tie), [[4, 9, 1, 0]]);
    assert_eq!(
        pasture_choice(&tie),
        Err(PastureReject::UnknownNeighbourhood)
    );
}

#[test]
fn pasture_core_mask_excludes_ties_water_and_settlement() {
    let mut r = generate(RegionId { x: 0, ..ID }).unwrap().region;
    let side = usize::from(r.side);
    r.biome_weights.fill([200, 10, 0, 0]);
    r.water_mm.fill(None);
    r.biome_weights[0] = [100, 100, 0, 0];
    r.biome_weights[1] = [90, 100, 100, 0];
    r.water_mm[2] = Some(7000);
    let grid = PastureGrid::from_region(&r);
    assert_eq!(
        grid.mask[..4],
        [
            Pasture::Unknown,
            Pasture::Other,
            Pasture::Other,
            Pasture::Grass
        ]
    );
    let sample = |PositionMm([x, _, z]): PositionMm| {
        let cell = |mm: i32| (mm as u32 / r.spacing_mm) as usize;
        grid.mask[cell(z) * side + cell(x)]
    };
    let s = &r.settlement;
    assert!(!s.buildings.is_empty() && !s.roads.is_empty());
    for centre in s
        .roads
        .iter()
        .chain(&s.plaza)
        .map(|p| p.centre)
        .chain(s.buildings.iter().map(|b| b.base))
    {
        assert_eq!(sample(centre), Pasture::Other);
    }
}

/// Square whose edge (5, 6) and core (4, 3) alone share a grass weight.
fn matched_square() -> PastureGrid {
    let mut grid = PastureGrid::with_rect(8, (1, 1), [6, 6]);
    for core in grid.components(0..64).remove(0).core {
        grid.grass[core] = 220;
    }
    grid.grass[5 * 8 + 6] = 240;
    grid.grass[4 * 8 + 3] = 240;
    grid
}

#[test]
fn pasture_core_pair_prefers_slope_then_grass_then_position() {
    let mut grid = matched_square();
    assert_eq!(pasture_choice(&grid), Ok(((5, 6), (4, 3))));
    // Steepening that edge outranks its grass match. The next smallest gap is 255 - 240.
    grid.heights_mm[5 * 8 + 7] = 500;
    assert_eq!(pasture_choice(&grid), Ok(((1, 1), (4, 3))));

    let components = grid.components(0..64);
    let rows = pasture_rows(
        RegionId {
            seed: 7,
            x: 0,
            z: 0,
        },
        grid.best_pair(&components),
    );
    let rows: Vec<_> = rows
        .iter()
        .map(|r| (r.seed, r.region, r.cell, r.depth, r.rejection_reason))
        .collect();
    assert_eq!(
        rows,
        [
            (7, (0, 0), Some((1, 1)), Some(0), None),
            (7, (0, 0), Some((4, 3)), Some(1), None),
        ]
    );
}

#[test]
fn pasture_core_choice_ignores_cell_enumeration_order() {
    let mut grids = vec![
        matched_square(),
        PastureGrid::with_rect(8, (1, 1), [6, 6]),
        PastureGrid::with_rect(8, (0, 0), [6, 6]),
        PastureGrid::from_rows(&[
            "........", ".###....", ".###....", ".###....", "....###.", "....###.", "....###.",
            "........",
        ]),
    ];
    grids.extend((0..4).map(|seed| {
        let id = RegionId { seed, x: 0, z: 0 };
        PastureGrid::from_region(&generate(id).unwrap().region)
    }));
    let mut usable = 0;
    for grid in &grids {
        let forward = grid.components(0..grid.mask.len());
        let reverse = grid.components((0..grid.mask.len()).rev());
        assert_eq!(grid.best_pair(&forward), grid.best_pair(&reverse));
        let choices = |components: &[PastureComponent]| {
            let mut choices: Vec<_> = components
                .iter()
                .map(|c| (*c.cells.iter().min().unwrap(), grid.pair(c)))
                .collect();
            choices.sort_by_key(|&(first, _)| first);
            choices
        };
        assert_eq!(choices(&forward), choices(&reverse));
        usable += usize::from(grid.best_pair(&forward).is_ok());
    }
    // The synthetic grids always pair. Generated regions may all be rejected.
    assert!(usable >= 4);
}

/// Run with `--nocapture` for coordinates to visit in visual QA.
#[test]
fn pasture_core_scan_reports_every_seed() {
    const SEEDS: u64 = 64;
    let mut scanned = 0;
    let mut usable = 0;
    let mut skipped = BTreeMap::new();
    let mut component_results = BTreeMap::new();
    println!("(seed, region, cell, depth, rejection_reason)");
    for seed in 0..SEEDS {
        let id = RegionId { seed, x: 0, z: 0 };
        let grid = PastureGrid::from_region(&generate(id).unwrap().region);
        let components = grid.components(0..grid.mask.len());
        for component in &components {
            *component_results
                .entry(grid.pair(component).err())
                .or_insert(0) += 1;
        }
        let result = grid.best_pair(&components);
        scanned += 1;
        match result {
            Ok(PasturePair { edge, core, .. }) => {
                usable += 1;
                let index = |(row, col): PastureCell| row * grid.side + col;
                let (edge, core) = (index(edge), index(core));
                assert!(
                    components
                        .iter()
                        .any(|c| c.cells.contains(&edge) && c.core.contains(&core))
                );
                assert_eq!(grid.sides(core, Pasture::Grass), 4);
                assert!(grid.sides(edge, Pasture::Other) > 0);
                assert_eq!(grid.sides(edge, Pasture::Unknown), 0);
            }
            Err(reason) => *skipped.entry(reason).or_insert(0) += 1,
        }
        for row in pasture_rows(id, result) {
            println!(
                "({}, {:?}, {:?}, {:?}, {:?})",
                row.seed, row.region, row.cell, row.depth, row.rejection_reason
            );
        }
    }
    println!("scanned={scanned} usable_pairs={usable} skipped={skipped:?}");
    println!("components by rejection reason (None is usable): {component_results:?}");
    assert_eq!(scanned, 64);
    assert_eq!(usable + skipped.values().sum::<i32>(), scanned);
}
