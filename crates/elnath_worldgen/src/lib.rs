//! Independent 128 m regions with a shared world-space height and water field.
mod lod;
mod nav;
mod prefetch;
mod residents;
mod settlement;
mod terrain;
pub use lod::{
    DistantRegionLod, LOD_CELLS, LOD_SIDE, LOD_SPACING_MM, LOD_STRIDE, generate_distant_lod,
};
pub use nav::{
    LotReachability, MAX_CLEARANCE_MM, NAV_SCHEMA, NavBake, NavCell, ReachabilityReport,
};
pub use prefetch::{CLIENT_PREFETCH_WORKERS, Prefetcher, SERVER_PREFETCH_WORKERS};

use elnath_core::{
    Biome, PositionMm, REGION_GENERATOR, REGION_SCHEMA, Region, RegionId, ScatterZone, WorldBundle,
};
use symbios_ground::{HeightMap, SplatMapper, SplatRule, derive_tile_seed};
use terrain::CornerCache;

const SIDE: usize = 65;
const SPACING_MM: u32 = 2000;
const WATER_MM: i32 = 7000;
/// Corner windows kept by a [`RegionGenerator`], about 38 kB each.
pub const CORNER_CACHE_MAX: usize = 64;

fn position(x: usize, y_mm: i32, z: usize) -> PositionMm {
    PositionMm([
        (x as u32 * SPACING_MM) as i32,
        y_mm,
        (z as u32 * SPACING_MM) as i32,
    ])
}

/// A region's graded terrain and its rasters, before buildings and scatter.
struct Ground {
    terrain: HeightMap,
    seed: u64,
    site: Option<settlement::Site>,
    heights_mm: Vec<i32>,
    water_mm: Vec<Option<i32>>,
    biome_weights: Vec<[u8; 4]>,
}

impl Ground {
    fn new(id: RegionId, corners: &CornerCache) -> Self {
        let mut terrain = terrain::elevation(id, corners);
        let seed = derive_tile_seed(id.seed, id.x, id.z);
        let site = settlement::grade(&mut terrain, seed);
        // Grading precedes all derived rasters, including the normals used for splatting.
        let mut mapper = SplatMapper::default();
        // The default rock threshold is rarely reached on eroded hills.
        // A slope of 1 - cos(16 degrees) gives full rock weight here.
        mapper.rules[Biome::Rock as usize] = SplatRule::new((0., 1.), (0.039, 1.), 18.);
        let weights = mapper.generate(&terrain);
        let mut heights_mm = Vec::with_capacity(SIDE * SIDE);
        let mut water_mm = Vec::with_capacity(SIDE * SIDE);
        let mut biome_weights = Vec::with_capacity(SIDE * SIDE);
        for z in 0..SIDE {
            for x in 0..SIDE {
                let height = terrain::height_mm(&terrain, x, z);
                heights_mm.push(height);
                water_mm.push((height < WATER_MM).then_some(WATER_MM));
                biome_weights
                    .push(weights.data[(z + terrain::HALO) * weights.width + x + terrain::HALO]);
            }
        }
        Self {
            terrain,
            seed,
            site,
            heights_mm,
            water_mm,
            biome_weights,
        }
    }
}

/// Generates any region from its ID alone.
pub fn generate(id: RegionId) -> Result<WorldBundle, Box<dyn std::error::Error>> {
    generate_with(id, &CornerCache::new(0))
}

/// [`generate`] with a memory of recent erosion. Side by side, two regions share
/// two of their four corner windows. Output is bit-identical. Threads can share one.
pub struct RegionGenerator {
    corners: CornerCache,
}

impl RegionGenerator {
    /// Keeps up to `corners` eroded windows. 0 keeps none.
    pub fn new(corners: usize) -> Self {
        Self {
            corners: CornerCache::new(corners),
        }
    }

    pub fn generate(&self, id: RegionId) -> Result<WorldBundle, Box<dyn std::error::Error>> {
        generate_with(id, &self.corners)
    }
}

impl Default for RegionGenerator {
    fn default() -> Self {
        Self::new(CORNER_CACHE_MAX)
    }
}

fn generate_with(
    id: RegionId,
    corners: &CornerCache,
) -> Result<WorldBundle, Box<dyn std::error::Error>> {
    let Ground {
        terrain,
        seed,
        site,
        heights_mm,
        water_mm,
        biome_weights,
    } = Ground::new(id, corners);
    let settlement = settlement::place(id, seed, site, &terrain)?;
    let mut scatter: Vec<_> = [
        (Biome::Grass, "meadow_grass", "fallen_log"),
        (Biome::Dirt, "sage", "pebbles"),
        (Biome::Rock, "lichen", "boulder"),
        (Biome::Snow, "fir", "ice_crystal"),
    ]
    .into_iter()
    .map(|(biome, foliage, prop)| ScatterZone {
        biome,
        foliage: foliage.into(),
        prop: prop.into(),
        foliage_sites: vec![],
        prop_sites: vec![],
    })
    .collect();
    for z in 0..SIDE {
        for x in 0..SIDE {
            let height = heights_mm[z * SIDE + x];
            let pixel = biome_weights[z * SIDE + x];
            // Skip the shared samples and the entire settlement apron.
            if height <= WATER_MM
                || x == 0
                || z == 0
                || x == SIDE - 1
                || z == SIDE - 1
                || site.is_some_and(|s| s.contains(x, z))
            {
                continue;
            }
            // Sample all splat channels proportionally, preserving mixed biomes.
            let roll = derive_tile_seed(seed, x as i32, z as i32);
            let mut choice = (roll >> 8) % pixel.iter().map(|&v| u64::from(v)).sum::<u64>();
            for (zone, weight) in scatter.iter_mut().zip(pixel) {
                if choice < u64::from(weight) {
                    match roll % 24 {
                        0 => zone.prop_sites.push(position(x, height, z)),
                        1..=4 => zone.foliage_sites.push(position(x, height, z)),
                        _ => {}
                    }
                    break;
                }
                choice -= u64::from(weight);
            }
        }
    }
    Ok(WorldBundle::new(Region {
        schema: REGION_SCHEMA,
        generator: REGION_GENERATOR,
        id,
        side: SIDE as u16,
        spacing_mm: SPACING_MM,
        heights_mm,
        water_mm,
        biome_weights,
        scatter,
        settlement,
    })?)
}
