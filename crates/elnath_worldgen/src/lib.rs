//! Offline generation. All random decisions are scoped to a region or lot.
mod settlement;

use elnath_core::{Region, RegionId, WorldBundle};
use noise::{NoiseFn, Perlin};
use symbios_ground::{HeightMap, SplatMapper, ThermalErosion};

const SIDE: usize = 65;
const SPACING_MM: u32 = 2000;
const HEIGHT_RANGE_M: f32 = 20.0;
const PASSES: usize = 4;
// A transfer touches two cells. Keep an extra sample for the splat normals.
const HALO: usize = PASSES * 2 + 1;
const PADDED: usize = SIDE + 2 * HALO;

fn elevation(id: RegionId) -> HeightMap {
    let broad = Perlin::new(id.seed as u32);
    let detail = Perlin::new((id.seed >> 32) as u32);
    // Use the same fixed normalization for all regions. Scale the horizontal
    // spacing too so the biome mapper still sees the terrain's real slope.
    let mut map = HeightMap::new(PADDED, PADDED, SPACING_MM as f32 / 1000.0 / HEIGHT_RANGE_M);
    let coordinate =
        |tile: i32, i: usize| (i64::from(tile) * (SIDE - 1) as i64 + i as i64 - HALO as i64) as f64;
    for z in 0..PADDED {
        for x in 0..PADDED {
            let wx = coordinate(id.x, x);
            let wz = coordinate(id.z, z);
            let h =
                10.0 + 8.0 * broad.get([wx / 48., wz / 48.]) + 2.0 * detail.get([wx / 9., wz / 9.]);
            map.set(x, z, h as f32 / HEIGHT_RANGE_M);
        }
    }
    ThermalErosion::new()
        .with_iterations(PASSES as u32)
        .with_talus_angle(0.25 / HEIGHT_RANGE_M)
        .erode(&mut map);
    map
}

pub fn generate(id: RegionId) -> Result<WorldBundle, Box<dyn std::error::Error>> {
    let map = elevation(id);
    let weights = SplatMapper::default().generate(&map);
    let mut heights_mm = Vec::with_capacity(SIDE * SIDE);
    let mut biome_weights = Vec::with_capacity(SIDE * SIDE);
    for z in HALO..HALO + SIDE {
        for x in HALO..HALO + SIDE {
            heights_mm.push((map.get(x, z) * HEIGHT_RANGE_M * 1000.).round() as i32);
            biome_weights.push(weights.data[z * PADDED + x]);
        }
    }
    let settlement = settlement::place(id, &heights_mm)?;
    Ok(WorldBundle::new(Region {
        schema: 1,
        generator: 1,
        id,
        side: SIDE as u16,
        spacing_mm: SPACING_MM,
        heights_mm,
        biome_weights,
        settlement,
    })?)
}
