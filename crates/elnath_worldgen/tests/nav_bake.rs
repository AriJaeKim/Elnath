use elnath_core::{BuildingKind, PositionMm, Region, RegionId, WorldBundle, digest};
use elnath_worldgen::{NAV_SCHEMA, NavBake, NavCell, Portal, RegionGenerator, generate, seam};
use std::process::Command;

const ID: RegionId = RegionId {
    seed: 42,
    x: 0,
    z: 0,
};

#[test]
fn deterministic_artifact_rejects_corruption() {
    let mut bundle = generate(ID).unwrap();
    let nav = NavBake::bake(&bundle).unwrap();
    let replay = NavBake::bake(&generate(ID).unwrap()).unwrap();
    assert_eq!(nav.schema, NAV_SCHEMA);
    assert_eq!(nav.region_digest, bundle.blake3);
    assert_eq!(nav.digest, replay.digest);
    assert_eq!(
        serde_json::to_vec(&nav).unwrap(),
        serde_json::to_vec(&replay).unwrap()
    );
    nav.verify().unwrap();
    let mut changed = nav.clone();
    changed.digest.clear();
    assert_eq!(digest(&changed).unwrap(), nav.digest);
    changed.digest = "0".repeat(64);
    assert!(changed.verify().is_err());
    // Even a new checksum cannot make malformed geometry or labels valid.
    let reject = |mut bad: NavBake| {
        assert!(bad.verify().is_err());
        bad.digest.clear();
        bad.digest = digest(&bad).unwrap();
        assert!(bad.verify().is_err());
    };
    let open = nav
        .cells
        .iter()
        .position(|&c| c == NavCell::Walkable)
        .unwrap();
    let mut bad = nav.clone();
    bad.cells[open] = NavCell::Water;
    reject(bad);
    let mut bad = nav.clone();
    bad.components[open] += 1;
    reject(bad);
    let mut bad = nav.clone();
    bad.blocked_building_count -= 1;
    bad.blocked_water_count += 1;
    reject(bad);
    let mut bad = nav.clone();
    bad.cells.pop();
    reject(bad);
    let mut bad = nav.clone();
    bad.components.pop();
    reject(bad);
    let mut bad = nav.clone();
    bad.side = usize::MAX;
    reject(bad);
    let mut bad = nav.clone();
    bad.schema = NavBake::TERRAIN_CLEARANCE_SCHEMA;
    reject(bad);
    bundle.region.heights_mm[0] += 1;
    assert!(NavBake::bake(&bundle).is_err());
    assert!(NavBake::bake_with_terrain_clearance(&bundle, 650).is_err());
    assert!(nav.reachability_report(&bundle.region).is_err());
}

fn check_path(nav: &NavBake, region: &Region, from: [usize; 2], to: [usize; 2]) {
    let path = nav.find_path(from, to).unwrap();
    assert_eq!(path.first(), Some(&from));
    assert_eq!(path.last(), Some(&to));
    let height = |[x, z]: [usize; 2]| region.heights_mm[z * nav.side + x];
    for &[x, z] in &path {
        assert_eq!(nav.cells[z * nav.side + x], NavCell::Walkable);
    }
    for pair in path.windows(2) {
        let [x, z] = pair[0];
        let [nx, nz] = pair[1];
        assert_eq!(x.abs_diff(nx) + z.abs_diff(nz), 1);
        assert!(height(pair[0]).abs_diff(height(pair[1])) <= nav.max_slope_mm_per_step);
    }
}

fn check_region(id: RegionId) -> NavBake {
    let bundle = generate(id).unwrap();
    let region = &bundle.region;
    let nav = NavBake::bake(&bundle).unwrap();
    let report = nav.reachability_report(region).unwrap();
    let side = nav.side;
    assert_eq!(nav.agent_clearance_mm, 450);
    for (i, &cell) in nav.cells.iter().enumerate() {
        assert_eq!(cell == NavCell::Water, region.water_mm[i].is_some());
        assert_eq!(cell == NavCell::Walkable, nav.components[i] != 0);
        let x = (i % side) as i32 * nav.spacing_mm as i32;
        let z = (i / side) as i32 * nav.spacing_mm as i32;
        for lot in &region.settlement.buildings {
            let [bx, _, bz] = lot.base.0;
            if x.abs_diff(bx) < lot.size_mm[0] / 2 + 450
                && z.abs_diff(bz) < lot.size_mm[2] / 2 + 450
            {
                assert_ne!(cell, NavCell::Walkable, "{id:?} sample {i}");
            }
        }
    }
    let town = &region.settlement;
    let plaza = town.plaza.as_ref().expect("fixture requires a settlement");
    assert!(
        town.buildings
            .iter()
            .any(|lot| lot.kind == BuildingKind::Forge)
    );
    assert_eq!(report.buildings.len(), town.buildings.len());
    let grid = |PositionMm([x, _, z])| [x, z].map(|mm| mm as usize / nav.spacing_mm as usize);
    assert_eq!(report.origin, grid(plaza.centre));
    for (target, lot) in report.buildings.iter().zip(&town.buildings) {
        assert_eq!(target.lot, lot.id);
        let [x, z] = grid(lot.base);
        // Both generated kinds have a door and a bench two grid steps from centre.
        assert_eq!(target.door, [x, z + 2]);
        assert_eq!(target.bench, [x + 2, z]);
        assert!(
            target.door_reachable && target.bench_reachable,
            "{id:?} {target:?}"
        );
        check_path(&nav, region, report.origin, target.door);
        check_path(&nav, region, report.origin, target.bench);
    }
    assert!(
        report.north || report.south || report.east || report.west,
        "{id:?}"
    );
    let last = side - 1;
    let borders = [report.north, report.south, report.east, report.west];
    for (edge, reachable) in borders.into_iter().enumerate() {
        let goal = (0..side)
            .map(|i| [[i, 0], [i, last], [last, i], [0, i]][edge])
            .find(|&at| nav.find_path(report.origin, at).is_some());
        assert_eq!(reachable, goal.is_some(), "{id:?} edge {edge}");
        if let Some(at) = goal {
            check_path(&nav, region, report.origin, at);
        }
    }
    nav
}

#[test]
fn ten_seeds_reach_every_lot_and_match_both_seams() {
    let mut water = 0;
    for seed in [0, 1, 2, 3, 4, 5, 6, 7, 8, 42] {
        let id = RegionId { seed, ..ID };
        let centre = check_region(id);
        let east = check_region(RegionId { x: 1, ..id });
        let south = check_region(RegionId { z: 1, ..id });
        water += centre.blocked_water_count + east.blocked_water_count + south.blocked_water_count;
        let side = centre.side;
        for i in 0..side {
            assert_eq!(
                centre.cells[i * side + side - 1],
                east.cells[i * side],
                "seed {seed} east {i}"
            );
            assert_eq!(
                centre.cells[(side - 1) * side + i],
                south.cells[i],
                "seed {seed} south {i}"
            );
        }
    }
    assert!(water > 0);
}

fn flat_region() -> Region {
    Region {
        schema: elnath_core::REGION_SCHEMA,
        generator: elnath_core::REGION_GENERATOR,
        id: ID,
        side: 5,
        spacing_mm: 2000,
        heights_mm: vec![0; 25],
        water_mm: vec![None; 25],
        biome_weights: vec![[255, 0, 0, 0]; 25],
        scatter: vec![],
        settlement: elnath_core::Settlement {
            centre: PositionMm([4000, 0, 4000]),
            roads: vec![],
            plaza: None,
            buildings: vec![],
        },
    }
}

fn bake(region: Region) -> NavBake {
    NavBake::bake(&WorldBundle::new(region).unwrap()).unwrap()
}

#[test]
fn terrain_clearance_preserves_standing_bytes_and_closes_a_narrow_bridge() {
    let mut region = flat_region();
    for x in [0, 1, 3, 4] {
        region.water_mm[10 + x] = Some(1);
    }
    let bundle = WorldBundle::new(region).unwrap();
    let from = [2, 0];
    let to = [2, 4];
    for mm in [1, 450] {
        let legacy = NavBake::bake_with_clearance(&bundle, mm).unwrap();
        let nav = NavBake::bake_with_terrain_clearance(&bundle, mm).unwrap();
        assert_eq!(
            serde_json::to_vec(&nav).unwrap(),
            serde_json::to_vec(&legacy).unwrap()
        );
        assert_eq!(nav.find_path(from, to).unwrap().len(), 5);
    }
    for mm in [451, 650, 900, 1_999] {
        let nav = NavBake::bake_with_terrain_clearance(&bundle, mm).unwrap();
        nav.verify().unwrap();
        assert_eq!(nav.blocked_water_count, 15);
        assert_eq!(nav.cells[12], NavCell::Water);
        assert_eq!(nav.components[12], 0);
        assert_ne!(nav.components[2], nav.components[22]);
        assert_eq!(nav.find_path(from, to), None);
        assert_eq!(nav.find_path_mm(from, to, usize::MAX), None);
        assert_eq!(nav.find_path_mm([2, 1], [2, 1], 0), None);
    }
}

#[test]
fn wide_shoreline_detour_includes_diagonals_without_wrapping_at_borders() {
    let mut region = flat_region();
    region.water_mm[10] = Some(1);
    let bundle = WorldBundle::new(region).unwrap();
    for mm in [650, 900] {
        let nav = NavBake::bake_with_terrain_clearance(&bundle, mm).unwrap();
        assert_eq!(
            nav,
            NavBake::bake_with_terrain_clearance(&bundle, mm).unwrap()
        );
        assert_eq!(nav.blocked_water_count, 6);
        for z in 1..=3 {
            assert_eq!(nav.cells[z * 5 + 1], NavCell::Water);
            assert_eq!(nav.cells[z * 5 + 4], NavCell::Walkable);
        }
        let route = nav.find_path_mm([0, 0], [0, 4], 25).unwrap();
        assert_eq!(route.len(), 9);
        for [x, z] in route {
            assert!(x >= 4_000 || z == 0 || z == 8_000);
        }
    }
}

#[test]
fn wide_actors_stand_back_from_both_sides_of_a_steep_step() {
    let step = |rise_mm| {
        let mut region = flat_region();
        for row in region.heights_mm.as_chunks_mut::<5>().0 {
            row[3..].fill(rise_mm);
        }
        WorldBundle::new(region).unwrap()
    };
    let level = step(1_000);
    let cliff = step(1_001);
    for mm in [650, 900] {
        let gentle = NavBake::bake_with_terrain_clearance(&level, mm).unwrap();
        assert!(gentle.find_path([0, 2], [4, 2]).is_some());
        let nav = NavBake::bake_with_terrain_clearance(&cliff, mm).unwrap();
        nav.verify().unwrap();
        assert_eq!(nav.blocked_slope_count, 20);
        assert_eq!(nav.find_path([0, 0], [1, 2]), None);
        assert_eq!(nav.find_path_mm([4, 2], [4, 2], 0), None);
        assert_eq!(nav.find_path([0, 0], [0, 4]).unwrap().len(), 5);
    }
}

#[test]
fn terrain_margin_rounds_up_on_fine_grids_and_water_wins_over_slope() {
    let mut region = flat_region();
    region.spacing_mm = 650;
    region.water_mm[0] = Some(1);
    region.heights_mm[7] = -326;
    let bundle = WorldBundle::new(region).unwrap();
    for (mm, water) in [(650, 4), (651, 9), (1_999, 25)] {
        let nav = NavBake::bake_with_terrain_clearance(&bundle, mm).unwrap();
        nav.verify().unwrap();
        assert_eq!(nav.blocked_water_count, water);
        assert_eq!(nav.cells[6], NavCell::Water);
        assert_eq!(nav.find_path([2, 0], [2, 0]), None);
    }
}

#[test]
fn grids_need_an_interior_sample() {
    let square = |side: u16| {
        let len = usize::from(side).pow(2);
        let mut region = flat_region();
        region.side = side;
        region.heights_mm.truncate(len);
        region.water_mm.truncate(len);
        region.biome_weights.truncate(len);
        WorldBundle::new(region).unwrap()
    };
    let smallest = NavBake::bake(&square(3)).unwrap();
    smallest.verify().unwrap();
    assert!(smallest.find_path([0, 0], [2, 2]).is_some());

    // Two samples per side is a valid bundle, so navigation must reject it.
    let bundle = square(2);
    assert!(bundle.verify());
    assert_eq!(
        NavBake::bake(&bundle).unwrap_err(),
        "Unsupported navigation grid"
    );
    for side in 0..3 {
        // Keep every other field consistent so only the side can be at fault.
        let mut bad = smallest.clone();
        bad.side = side;
        bad.cells.truncate(side * side);
        bad.components.truncate(side * side);
        bad.walkable_count = side * side;
        bad.digest.clear();
        bad.digest = digest(&bad).unwrap();
        assert_eq!(
            bad.verify(),
            Err("Invalid navigation header or dimensions"),
            "side {side}"
        );
        assert_eq!(bad.find_path([0, 0], [0, 0]), None, "side {side}");
    }
}

#[test]
fn deterministic_ties_blocked_corners_and_disconnected_islands() {
    let mut region = flat_region();
    let nav = bake(region.clone());
    let expected = vec![[0, 0], [1, 0], [2, 0], [2, 1], [2, 2]];
    for _ in 0..2 {
        assert_eq!(nav.find_path([0, 0], [2, 2]).unwrap(), expected);
    }
    assert_eq!(nav.find_path([2, 2], [2, 2]), Some(vec![[2, 2]]));
    assert_eq!(nav.find_path([usize::MAX, 0], [2, 2]), None);
    assert_eq!(nav.find_path([0, 0], [5, 0]), None);
    region.water_mm[1] = Some(1);
    region.water_mm[5] = Some(1);
    let nav = bake(region.clone());
    nav.verify().unwrap();
    assert_eq!((nav.components[0], nav.components[6]), (1, 2));
    assert_eq!(nav.find_path([0, 0], [1, 1]), None);
    assert_eq!(nav.find_path([1, 0], [1, 0]), None);
    assert_eq!(nav.find_path([1, 1], [0, 1]), None);
    region.water_mm[12] = Some(1);
    let report = bake(region.clone()).reachability_report(&region).unwrap();
    assert_eq!(report.origin, [2, 2]);
    assert!(!(report.north || report.south || report.east || report.west));
}

#[test]
fn standing_clearance_and_thin_off_grid_walls() {
    let mut region = flat_region();
    let mut lot = generate(ID).unwrap().region.settlement.buildings.remove(0);
    lot.base = PositionMm([4000, 0, 4000]);
    // The sample at X=6000 is exactly 450 mm from the +X wall.
    lot.size_mm = [3100, 3000, 3100];
    region.settlement.buildings.push(lot);
    assert_eq!(bake(region.clone()).cells[13], NavCell::Walkable);
    region.settlement.buildings[0].base.0[0] += 1;
    assert_eq!(bake(region.clone()).cells[13], NavCell::Building);

    let wall = &mut region.settlement.buildings[0];
    wall.base.0[0] = 5000;
    wall.size_mm = [100, 3000, 8000];
    assert_eq!(bake(region).find_path([0, 2], [4, 2]), None);
}

#[test]
fn steep_edges_are_blocked_without_using_inland_samples_on_the_seam() {
    let mut region = flat_region();
    region.heights_mm[7] = 1000;
    assert_eq!(bake(region.clone()).blocked_slope_count, 0);
    region.heights_mm[7] += 1;
    let nav = bake(region.clone());
    assert_eq!(nav.cells[2], NavCell::Walkable);
    assert_eq!(nav.cells[7], NavCell::Slope);
    assert_eq!(nav.blocked_slope_count, 4);
    region.heights_mm[1] = -1001;
    assert_eq!(bake(region).cells[2], NavCell::Slope);
}

const EAST: RegionId = RegionId { x: 1, ..ID };
const NO_EDGE: Result<Vec<Portal>, &str> = Err("Regions do not share an edge");

fn portal(run: std::ops::Range<usize>, a: u32, b: u32) -> Portal {
    Portal { run, a, b }
}

fn swapped(portals: &[Portal]) -> Vec<Portal> {
    let swap = |p: &Portal| portal(p.run.clone(), p.b, p.a);
    portals.iter().map(swap).collect()
}

/// A flat region at `id` with one box: centre [x, z] and size [w, d].
fn walled(id: RegionId, [x, z]: [i32; 2], [w, d]: [u32; 2]) -> NavBake {
    let mut lot = generate(ID).unwrap().region.settlement.buildings.remove(0);
    lot.base = PositionMm([x, 0, z]);
    lot.size_mm = [w, 3000, d];
    let mut region = flat_region();
    region.id = id;
    region.settlement.buildings.push(lot);
    bake(region)
}

fn flat(id: RegionId) -> NavBake {
    bake(Region {
        id,
        ..flat_region()
    })
}

#[test]
fn seams_mirror_and_match_a_sample_scan_on_all_four_edges() {
    let generator = RegionGenerator::default();
    let bake = |id| NavBake::bake(&generator.generate(id).unwrap()).unwrap();
    let mut open = [0; 4];
    let mut closed = 0;
    for seed in [0, 1, 2, 7, 42] {
        let home = bake(RegionId { seed, ..ID });
        let side = home.side;
        let last = side - 1;
        for (edge, [dx, dz]) in [[0, -1], [0, 1], [1, 0], [-1, 0]].into_iter().enumerate() {
            let other = bake(RegionId { seed, x: dx, z: dz });
            let mut expected: Vec<Portal> = Vec::new();
            for i in 0..side {
                let [[ax, az], [bx, bz]] = [
                    [[i, 0], [i, last]],
                    [[i, last], [i, 0]],
                    [[last, i], [0, i]],
                    [[0, i], [last, i]],
                ][edge];
                let (at_a, at_b) = (az * side + ax, bz * side + bx);
                if home.cells[at_a] != NavCell::Walkable || other.cells[at_b] != NavCell::Walkable {
                    closed += 1;
                    continue;
                }
                let (a, b) = (home.components[at_a], other.components[at_b]);
                match expected.last_mut() {
                    Some(p) if p.run.end == i && (p.a, p.b) == (a, b) => p.run.end += 1,
                    _ => expected.push(portal(i..i + 1, a, b)),
                }
            }
            let portals = seam(&home, &other).unwrap();
            assert_eq!(portals, expected, "seed {seed} edge {edge}");
            assert_eq!(seam(&other, &home).unwrap(), swapped(&portals));
            open[edge] += portals.len();
        }
    }
    assert!(open.iter().all(|&count| count > 0) && closed > 0);
}

#[test]
fn seams_split_where_the_island_changes_on_either_side() {
    let north_wall = walled(ID, [4000, 2000], [10_000, 100]);
    let south_wall = walled(EAST, [4000, 6000], [10_000, 100]);
    let ids = |nav: &NavBake, x: usize| {
        (0..5)
            .map(|z: usize| nav.components[z * 5 + x])
            .collect::<Vec<_>>()
    };
    assert_eq!(ids(&north_wall, 4), [1, 0, 2, 2, 2]);
    assert_eq!(ids(&south_wall, 0), [1, 1, 1, 0, 2]);

    let one_side = seam(&flat(ID), &south_wall).unwrap();
    assert_eq!(one_side, [portal(0..3, 1, 1), portal(4..5, 1, 2)]);
    let both = seam(&north_wall, &south_wall).unwrap();
    let expected = [portal(0..1, 1, 1), portal(2..3, 2, 1), portal(4..5, 2, 2)];
    assert_eq!(both, expected);
    assert_eq!(seam(&south_wall, &north_wall).unwrap(), swapped(&both));
}

#[test]
fn seams_close_samples_blocked_on_one_side() {
    // A post on the shared edge blocks one sample of the eastern bake only.
    let post = walled(EAST, [0, 4000], [100, 100]);
    assert_eq!(post.cells[10], NavCell::Building);
    assert_eq!(post.blocked_building_count, 1);
    let home = flat(ID);
    assert_eq!(home.cells[14], NavCell::Walkable);
    let split = [portal(0..2, 1, 1), portal(3..5, 1, 1)];
    assert_eq!(seam(&home, &post).unwrap(), split);
    assert_eq!(seam(&post, &home).unwrap(), split);
    assert_eq!(seam(&home, &flat(EAST)).unwrap(), [portal(0..5, 1, 1)]);

    let sealed = walled(EAST, [0, 4000], [100, 10_000]);
    assert_eq!(seam(&home, &sealed), Ok(vec![]));
}

#[test]
fn shared_corners_never_open_a_diagonal_portal() {
    let home = flat(ID);
    for (x, z) in [(-1, -1), (-1, 1), (1, -1), (1, 1)] {
        let diagonal = flat(RegionId { x, z, ..ID });
        assert_eq!(seam(&home, &diagonal), NO_EDGE);
        assert_eq!(seam(&diagonal, &home), NO_EDGE);
    }
    // With the rest of the edge under water, the corner belongs to this seam
    // alone. The region diagonally across it stays closed.
    let shore = |id, x: usize| {
        let mut region = flat_region();
        region.id = id;
        for z in 0..4 {
            region.water_mm[z * 5 + x] = Some(1);
        }
        bake(region)
    };
    let (home, east) = (shore(ID, 4), shore(EAST, 0));
    assert_eq!(seam(&home, &east).unwrap(), [portal(4..5, 1, 1)]);
    assert_eq!(seam(&home, &flat(RegionId { z: 1, ..EAST })), NO_EDGE);
}

#[test]
fn seams_reject_distant_regions_and_mismatched_bakes() {
    let home = flat(ID);
    for (x, z) in [(0, 0), (2, 0), (-2, 0), (0, 2), (0, -2), (1, 2)] {
        assert_eq!(seam(&home, &flat(RegionId { x, z, ..ID })), NO_EDGE);
    }
    let east = flat(EAST);
    let reject = |change: &dyn Fn(&mut NavBake), reason| {
        let mut bad = east.clone();
        change(&mut bad);
        assert_eq!(seam(&home, &bad), Err(reason));
        assert_eq!(seam(&bad, &home), Err(reason));
    };
    reject(
        &|nav| nav.region_id.seed += 1,
        "Regions are from different worlds",
    );
    let policy = "Navigation grids or policies differ";
    reject(&|nav| nav.spacing_mm += 1, policy);
    reject(&|nav| nav.max_slope_mm_per_step += 1, policy);
    reject(&|nav| nav.agent_clearance_mm += 1, policy);
    reject(
        &|nav| nav.schema = NavBake::TERRAIN_CLEARANCE_SCHEMA,
        policy,
    );
    reject(
        &|nav| {
            nav.side = 3;
            nav.cells.truncate(9);
            nav.components.truncate(9);
        },
        policy,
    );
    let dimensions = "Invalid navigation header or dimensions";
    reject(&|nav| nav.side = usize::MAX, dimensions);
    reject(&|nav| nav.spacing_mm = 0, dimensions);
    reject(&|nav| nav.cells.truncate(24), dimensions);
    reject(&|nav| nav.components.truncate(24), dimensions);
}

#[test]
fn seams_need_equal_water_except_under_terrain_margins() {
    let mut region = flat_region();
    region.id = EAST;
    region.water_mm[10] = Some(1);
    let pond = bake(region.clone());
    let wet = Err("Shared edge water differs");
    assert_eq!(seam(&flat(ID), &pond), wet);
    assert_eq!(seam(&pond, &flat(ID)), wet);

    // A wide margin around inland water reaches the edge on its own side only.
    region.water_mm[10] = None;
    region.water_mm[11] = Some(1);
    let wide = |region| {
        let bundle = WorldBundle::new(region).unwrap();
        NavBake::bake_with_terrain_clearance(&bundle, 900).unwrap()
    };
    let (home, pond) = (wide(flat_region()), wide(region));
    assert_eq!(pond.cells[10], NavCell::Water);
    let open = [portal(0..1, 1, 1), portal(4..5, 1, 1)];
    assert_eq!(seam(&home, &pond).unwrap(), open);
    assert_eq!(seam(&pond, &home).unwrap(), open);
}

#[test]
fn seams_at_the_coordinate_limits_neither_overflow_nor_wrap() {
    const LIMITS: [[i32; 2]; 2] = [[i32::MIN, i32::MIN + 1], [i32::MAX - 1, i32::MAX]];
    let whole = [portal(0..5, 1, 1)];
    for fixed in [i32::MIN, 0, i32::MAX] {
        let on_x = |x| flat(RegionId { x, z: fixed, ..ID });
        let on_z = |z| flat(RegionId { x: fixed, z, ..ID });
        for [low, high] in LIMITS {
            for [a, b] in [[on_x(low), on_x(high)], [on_z(low), on_z(high)]] {
                assert_eq!(seam(&a, &b).unwrap(), whole);
                assert_eq!(seam(&b, &a).unwrap(), whole);
            }
        }
        for far in [[i32::MIN, i32::MAX], [i32::MIN, 0], [-1, i32::MAX]] {
            for [a, b] in [far.map(on_x), far.map(on_z)] {
                assert_eq!(seam(&a, &b), NO_EDGE);
                assert_eq!(seam(&b, &a), NO_EDGE);
            }
        }
    }
    let corner = |at| flat(RegionId { x: at, z: at, ..ID });
    assert_eq!(seam(&corner(i32::MIN), &corner(i32::MAX)), NO_EDGE);
    assert_eq!(seam(&corner(i32::MAX), &corner(i32::MIN)), NO_EDGE);
}

#[test]
fn nav_cli_emits_only_the_verified_artifact() {
    let output = Command::new(env!("CARGO_BIN_EXE_elnath_worldgen"))
        .args(["--nav", "42", "0", "0"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let nav: NavBake = serde_json::from_slice(&output.stdout).unwrap();
    nav.verify().unwrap();
    let mut expected = serde_json::to_vec(&bake(generate(ID).unwrap().region)).unwrap();
    expected.push(b'\n');
    assert_eq!(output.stdout, expected);
}
