//! Distant region summaries against the full regions they stand for.
use elnath_core::{Biome, Region, RegionId, WorldBundle};
use elnath_worldgen::{
    DistantRegionLod, LOD_CELLS, LOD_SIDE, LOD_SPACING_MM, LOD_STRIDE, generate,
    generate_distant_lod,
};

/// Nine lots with a plaza in region `[0, 0]`.
const HOME: RegionId = RegionId {
    seed: 8,
    x: 0,
    z: 0,
};

fn assert_shared_borders(id: RegionId) {
    let home = generate_distant_lod(id);
    let east = generate_distant_lod(RegionId { x: id.x + 1, ..id });
    let south = generate_distant_lod(RegionId { z: id.z + 1, ..id });
    let last = LOD_SIDE - 1;
    for i in 0..LOD_SIDE {
        assert_eq!(home.heights_mm[i][last], east.heights_mm[i][0], "row {i}");
        assert_eq!(home.heights_mm[last][i], south.heights_mm[0][i], "col {i}");
    }
    assert_ne!(home.heights_mm, east.heights_mm);
    assert_ne!(home.heights_mm, south.heights_mm);
}

#[test]
fn neighbouring_summaries_share_their_border_vertices() {
    assert_shared_borders(HOME);
}

#[test]
fn summaries_at_extreme_coordinates_share_their_border_vertices() {
    assert_shared_borders(RegionId {
        seed: u64::MAX,
        x: i32::MIN,
        z: i32::MAX - 1,
    });
}

#[test]
fn a_summary_matches_its_region_and_is_under_a_tenth_of_its_size() {
    // Seed 42 [-1, 0] has open water and a settlement.
    for id in [
        HOME,
        RegionId {
            seed: 42,
            x: -1,
            z: 0,
        },
    ] {
        let bundle = generate(id).unwrap();
        let lod = DistantRegionLod::from_bundle(&bundle).unwrap();
        assert_eq!(generate_distant_lod(id), lod);

        let region = &bundle.region;
        let side = usize::from(region.side);
        assert_eq!((LOD_SIDE, LOD_CELLS, LOD_STRIDE), (9, 8, 8));
        assert_eq!((LOD_SIDE - 1) * LOD_STRIDE, side - 1);
        assert_eq!(LOD_SPACING_MM, region.spacing_mm * LOD_STRIDE as u32);
        for (row, heights) in lod.heights_mm.iter().enumerate() {
            for (col, &height) in heights.iter().enumerate() {
                let i = row * LOD_STRIDE * side + col * LOD_STRIDE;
                assert_eq!(height, region.heights_mm[i], "{id:?} [{col}, {row}]");
            }
        }
        assert_eq!(lod.id, id);
        assert_eq!(
            lod.water_mm,
            region.water_mm.iter().copied().flatten().max()
        );
        let plaza = region.settlement.plaza.as_ref().unwrap();
        assert_eq!(lod.plaza, Some(plaza.centre));

        let json = serde_json::to_vec(&lod).unwrap();
        let full = serde_json::to_vec(&bundle).unwrap();
        println!("{id:?}: {} of {} bytes", json.len(), full.len());
        assert!(json.len() * 10 < full.len());
        let read: DistantRegionLod = serde_json::from_slice(&json).unwrap();
        assert_eq!(read, lod);
    }
}

/// A hand-edited copy of the region with a digest that fits it.
fn edited(bundle: &WorldBundle, edit: impl Fn(&mut Region)) -> WorldBundle {
    let mut region = bundle.region.clone();
    edit(&mut region);
    WorldBundle::new(region).unwrap()
}

#[test]
fn cells_take_their_heaviest_biome_and_small_ponds_count_as_water() {
    let bundle = generate(HOME).unwrap();
    let side = usize::from(bundle.region.side);
    // Grass and dirt tie everywhere. One rock sample inside cell [2, 1] tips it.
    let inside = (LOD_STRIDE + 3) * side + 2 * LOD_STRIDE + 3;
    let plain = edited(&bundle, |region| {
        region.biome_weights.fill([1, 1, 0, 0]);
        region.biome_weights[inside] = [0, 0, u8::MAX, 0];
        region.water_mm.fill(None);
        region.settlement.plaza = None;
    });
    let lod = DistantRegionLod::from_bundle(&plain).unwrap();
    for (row, biomes) in lod.biomes.iter().enumerate() {
        for (col, &biome) in biomes.iter().enumerate() {
            let expected = if (col, row) == (2, 1) {
                Biome::Rock
            } else {
                Biome::Grass
            };
            assert_eq!(biome, expected, "[{col}, {row}]");
        }
    }
    assert_eq!((lod.water_mm, lod.plaza), (None, None));

    // The pond touches no vertex. It still gives the region a water surface.
    let surface = plain.region.heights_mm[inside] + 1;
    let pond = edited(&plain, |region| region.water_mm[inside] = Some(surface));
    let lod = DistantRegionLod::from_bundle(&pond).unwrap();
    assert_eq!(lod.water_mm, Some(surface));
}

#[test]
fn damaged_or_differently_sized_regions_have_no_summary() {
    let bundle = generate(HOME).unwrap();
    let mut tampered = bundle.clone();
    tampered.region.heights_mm[0] += 1;
    assert!(DistantRegionLod::from_bundle(&tampered).is_err());

    // Consistent bundles, but not on the 65 x 65 grid at 2 m.
    let small = edited(&bundle, |region| {
        region.side = 2;
        region.heights_mm.truncate(4);
        region.water_mm.truncate(4);
        region.biome_weights.truncate(4);
    });
    let stretched = edited(&bundle, |region| region.spacing_mm += 1);
    for other in [small, stretched] {
        assert!(other.verify());
        assert!(DistantRegionLod::from_bundle(&other).is_err());
    }
}
