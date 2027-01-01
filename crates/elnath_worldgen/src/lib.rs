//! Independent 128 m regions with a shared world-space height and water field.
mod biome;
mod constraints;
pub mod hydrology;
mod lod;
mod nav;
mod prefetch;
mod residents;
mod settlement;
mod terrain;
pub use biome::{
    BiomeKind, BiomeProfile, ElevationProfile, LANDMARK_AGENT_CLEARANCE_MM, MoistureProfile,
    PERMILLE_SCALE, RegionBiomeMetrics, ScatterBudget, SlopeProfile, WALKABLE_SLOPE_MM_PER_STEP,
    biome_profile, classify_biome, measure_region_biome,
};
pub use constraints::{
    ApproachCut, ConstrainedRegion, ConstraintRepairSummary, ConstraintViolation,
    DEFAULT_APRON_RELAX_PASSES, DEFAULT_MAX_APPROACH_SLOPE_MM, DEFAULT_MAX_LANDMARK_SLOPE_MM,
    DEFAULT_MIN_BUILDING_CLEARANCE_MM, DEFAULT_MIN_DRY_CLEARANCE_MM, LandmarkConstraints,
    LandmarkReport, RoadApproach, SpawnResolution, audit_fragile_approaches, solve_dry_spawn,
    solve_landmark_constraints, solve_road_approaches, validate_landmarks,
    validate_landmarks_verified,
};
pub use lod::{
    DistantRegionLod, LOD_CELLS, LOD_SIDE, LOD_SPACING_MM, LOD_STRIDE, generate_distant_lod,
};
pub use nav::{
    BorderRuns, LotReachability, MAX_CLEARANCE_MM, NAV_SCHEMA, NavBake, NavCell, Portal,
    ReachabilityReport, SearchScratch, seam,
};
pub use prefetch::{CLIENT_PREFETCH_WORKERS, Prefetcher, SERVER_PREFETCH_WORKERS};

use elnath_core::{
    Biome, PositionMm, REGION_GENERATOR, REGION_SCHEMA, Region, RegionId, ScatterZone,
    VerifiedBundle, WorldBundle,
};
use settlement::Grading;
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
    fn new(id: RegionId, mut terrain: HeightMap, grading: Grading) -> Self {
        let seed = derive_tile_seed(id.seed, id.x, id.z);
        let site = settlement::grade(&mut terrain, seed, grading);
        // Grading precedes all derived rasters, including the normals used for splatting.
        let mut mapper = SplatMapper::default();
        // The default rock threshold is rarely reached on eroded hills.
        // A slope of 1 - cos(16 degrees) gives full rock weight here.
        mapper.rules[Biome::Rock as usize] = SplatRule::new((0., 1.), (0.039, 1.), 18.);
        let weights = mapper.generate(&terrain::with_normal_border(&terrain));
        let heights_mm = terrain::heights_mm(&terrain);
        let water_mm = heights_mm
            .iter()
            .map(|&height| (height < WATER_MM).then_some(WATER_MM))
            .collect();
        let mut biome_weights = Vec::with_capacity(SIDE * SIDE);
        for row in weights.data.chunks_exact(weights.width).skip(1).take(SIDE) {
            biome_weights.extend_from_slice(&row[1..=SIDE]);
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
    RegionGenerator::new(0).generate(id)
}

/// Opt in to reachable reed, clay and ore on distinct interior samples.
/// Returns the original bundle when complete. It is an error if steep ground or
/// water cuts off the actor's spawn, or if the walkable component it reaches
/// has fewer than three interior samples. Repaired bundles have a new digest.
/// Keep using [`generate`] to replay worlds created with the original generator.
pub fn generate_reachable(id: RegionId) -> Result<WorldBundle, Box<dyn std::error::Error>> {
    constraints::repair_resources(generate(id)?)
}

/// Generates a verified region paired with its navigation bake, deterministic
/// [`BiomeProfile`], dry [`SpawnResolution`] and [`LandmarkReport`].
///
/// Opts in to retrying a disconnected settlement apron. A repair or rejected
/// site can change the region digest. Use [`generate`] for existing saves.
/// Returns an error if any landmark constraint fails, including border access.
pub fn generate_constrained(id: RegionId) -> Result<ConstrainedRegion, Box<dyn std::error::Error>> {
    RegionGenerator::new(0).generate_constrained(id)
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
        generate_with(id, terrain::elevation(id, &self.corners), Grading::Legacy)
    }

    /// [`generate_reachable`] reusing this generator's eroded corner cache.
    pub fn generate_reachable(
        &self,
        id: RegionId,
    ) -> Result<WorldBundle, Box<dyn std::error::Error>> {
        constraints::repair_resources(self.generate(id)?)
    }

    /// [`generate_constrained`] reusing this generator's eroded corner cache.
    pub fn generate_constrained(
        &self,
        id: RegionId,
    ) -> Result<ConstrainedRegion, Box<dyn std::error::Error>> {
        constrain(generate_with(
            id,
            terrain::elevation(id, &self.corners),
            Grading::Connected,
        )?)
    }
}

fn constrain(raw: WorldBundle) -> Result<ConstrainedRegion, Box<dyn std::error::Error>> {
    let bundle = VerifiedBundle::new(raw).ok_or("Generated region failed verification")?;
    let nav = NavBake::bake_verified(&bundle)?;
    let biome = BiomeProfile::for_region(bundle.region.id);
    let constraints = LandmarkConstraints::for_biome(&biome);
    let validation = validate_landmarks_verified(&bundle, &nav, &constraints);
    let spawn = validation
        .spawn
        .ok_or("No dry walkable spawn available in generated region")?;
    if !validation.is_valid() {
        return Err(format!(
            "Generated region failed landmark validation: {:?}",
            validation.violations
        )
        .into());
    }
    Ok(ConstrainedRegion {
        bundle,
        nav,
        biome,
        spawn,
        validation,
    })
}

impl Default for RegionGenerator {
    fn default() -> Self {
        Self::new(CORNER_CACHE_MAX)
    }
}

fn generate_with(
    id: RegionId,
    terrain: HeightMap,
    grading: Grading,
) -> Result<WorldBundle, Box<dyn std::error::Error>> {
    Ok(WorldBundle::new(generate_region(id, terrain, grading)?)?)
}

fn generate_region(
    id: RegionId,
    terrain: HeightMap,
    grading: Grading,
) -> Result<Region, Box<dyn std::error::Error>> {
    let Ground {
        terrain,
        seed,
        site,
        heights_mm,
        water_mm,
        biome_weights,
    } = Ground::new(id, terrain, grading);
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
    Ok(Region {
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
    })
}
