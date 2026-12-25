//! Deterministic multi-biome classification and parameter profiles derived from
//! `(world_seed, region_x, region_z)`.
//!
//! Pure integer arithmetic guarantees identical classification and parameter
//! envelopes on every platform without altering pinned `Region` v2 digests.
use super::WATER_MM;
use elnath_core::{
    Region, RegionId,
    serde::{Deserialize, Serialize},
};
use symbios_ground::derive_tile_seed;

/// Domain separation salt for biome classification hashes.
const BIOME_DOMAIN_SALT: u64 = 0x517C_C1B7_2722_0A95;
/// Secondary mixing salt for per-region parameter variation within a biome.
const PROFILE_VARIATION_SALT: u64 = 0x9E37_79B9_7F4A_7C15;

/// Fixed-point denominator for permille ratios (`1_000` == 100.0%).
pub const PERMILLE_SCALE: u16 = 1_000;
/// Half-range cutoff separating low/high elevation and moisture bands (50.0%).
const BAND_SPLIT_MILLI: u16 = 500;
/// Offline walkable slope limit: 1,000 mm vertical rise per 2,000 mm step (0.5 grade).
pub const WALKABLE_SLOPE_MM_PER_STEP: u32 = super::SPACING_MM / 2;
/// Minimum standing clearance around buildings (matches `NavBake` / `elnath_sim`).
pub const LANDMARK_AGENT_CLEARANCE_MM: u32 = 450;
/// Maximum raw relief allowed across a settlement pad before grading.
const MAX_SETTLEMENT_RELIEF_MM: i32 = 4_000;

/// Four deterministic region-level biome archetypes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(crate = "elnath_core::serde")]
pub enum BiomeKind {
    MeadowValley,
    HighlandPine,
    RiversideStone,
    CoastalMist,
}

impl BiomeKind {
    /// Every biome variant in canonical order.
    pub const ALL: [Self; 4] = [
        Self::MeadowValley,
        Self::HighlandPine,
        Self::RiversideStone,
        Self::CoastalMist,
    ];

    /// Stable lowercase identifier for reports and diagnostics.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::MeadowValley => "meadow_valley",
            Self::HighlandPine => "highland_pine",
            Self::RiversideStone => "riverside_stone",
            Self::CoastalMist => "coastal_mist",
        }
    }
}

impl std::fmt::Display for BiomeKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Elevation envelope for a region's biome, in integer millimetres.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(crate = "elnath_core::serde", deny_unknown_fields)]
pub struct ElevationProfile {
    /// Target baseline ground height in millimetres.
    pub baseline_mm: i32,
    /// Minimum dry ground elevation for settlement pads in millimetres.
    pub min_dry_mm: i32,
    /// Maximum vertical relief across a settlement site before grading, in mm.
    pub max_relief_mm: i32,
    /// Regional water surface elevation in millimetres.
    pub water_level_mm: i32,
}

/// Moisture and atmospheric humidity envelope, in permille (`0..=1_000`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(crate = "elnath_core::serde", deny_unknown_fields)]
pub struct MoistureProfile {
    /// Regional soil/climate moisture in permille (`0..=1_000`).
    pub moisture_milli: u16,
    /// Ambient mist/fog affinity in permille (`0..=1_000`).
    pub mist_density_milli: u16,
    /// Expected water coverage affinity in permille (`0..=1_000`).
    pub water_affinity_milli: u16,
}

/// Slope bounds for landmarks, road approaches and rock splatting.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(crate = "elnath_core::serde", deny_unknown_fields)]
pub struct SlopeProfile {
    /// Walkable slope limit per 2,000 mm grid step (matches `NavBake`).
    pub max_walkable_slope_mm_per_step: u32,
    /// Maximum allowed height step under plazas, cottages and forges, in mm.
    pub max_landmark_slope_mm_per_step: u32,
    /// Maximum allowed height step along road approaches and aprons, in mm.
    pub max_approach_slope_mm_per_step: u32,
    /// Slope threshold in permille (`1 - cos(theta)`) where rock splats dominate.
    pub rock_slope_threshold_milli: u16,
}

/// Foliage and prop scatter density targets and upper budgets per 128 m region.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(crate = "elnath_core::serde", deny_unknown_fields)]
pub struct ScatterBudget {
    /// Target foliage density per 1,000 eligible dry samples.
    pub foliage_density_milli: u16,
    /// Target prop density per 1,000 eligible dry samples.
    pub prop_density_milli: u16,
    /// Hard cap on foliage anchors in one 65×65 region.
    pub max_foliage_sites: usize,
    /// Hard cap on prop anchors in one 65×65 region.
    pub max_prop_sites: usize,
    /// Minimum horizontal clearance between scatter and building walls, in mm.
    pub min_landmark_clearance_mm: u32,
}

/// Deterministic biome classification and authored parameters for one region.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(crate = "elnath_core::serde", deny_unknown_fields)]
pub struct BiomeProfile {
    pub id: RegionId,
    pub kind: BiomeKind,
    pub elevation: ElevationProfile,
    pub moisture: MoistureProfile,
    pub slope: SlopeProfile,
    pub scatter: ScatterBudget,
}

/// Measured terrain and scatter summary of a generated `Region` against its [`BiomeProfile`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(crate = "elnath_core::serde", deny_unknown_fields)]
pub struct RegionBiomeMetrics {
    pub profile: BiomeProfile,
    pub min_height_mm: i32,
    pub max_height_mm: i32,
    pub mean_height_mm: i32,
    pub dry_samples: usize,
    pub wet_samples: usize,
    pub steep_edges: usize,
    pub foliage_sites: usize,
    pub prop_sites: usize,
    pub within_scatter_budget: bool,
}

/// SplitMix64 avalanche finalizer for uniform, platform-independent bit mixing.
const fn mix64(mut z: u64) -> u64 {
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// Scale a 16-bit uniform value into `[min, max]` inclusive without floats.
const fn lerp_u16(raw: u16, min: u16, max: u16) -> u16 {
    debug_assert!(min <= max);
    let span = (max - min) as u32 + 1;
    min + ((raw as u32 * span) >> 16) as u16
}

/// Scale a 16-bit uniform value into `[min, max]` inclusive in millimetres.
const fn lerp_i32(raw: u16, min: i32, max: i32) -> i32 {
    debug_assert!(min <= max);
    let span = (max as i64 - min as i64) + 1;
    (min as i64 + ((raw as i64 * span) >> 16)) as i32
}

fn biome_hashes(world_seed: u64, region_x: i32, region_z: i32) -> (u64, u64) {
    let base = derive_tile_seed(world_seed ^ BIOME_DOMAIN_SALT, region_x, region_z);
    let primary = mix64(base ^ BIOME_DOMAIN_SALT);
    let secondary = mix64(primary.wrapping_add(PROFILE_VARIATION_SALT));
    (primary, secondary)
}

/// Classifies a region deterministically into one of four [`BiomeKind`] variants
/// from `(world_seed, region_x, region_z)` using a 2×2 elevation/moisture split.
pub fn classify_biome(world_seed: u64, region_x: i32, region_z: i32) -> BiomeKind {
    let (primary, _) = biome_hashes(world_seed, region_x, region_z);
    let elev_milli = lerp_u16(primary as u16, 0, PERMILLE_SCALE - 1);
    let moist_milli = lerp_u16((primary >> 16) as u16, 0, PERMILLE_SCALE - 1);
    match (
        elev_milli >= BAND_SPLIT_MILLI,
        moist_milli >= BAND_SPLIT_MILLI,
    ) {
        (false, false) => BiomeKind::MeadowValley,
        (true, false) => BiomeKind::HighlandPine,
        (true, true) => BiomeKind::RiversideStone,
        (false, true) => BiomeKind::CoastalMist,
    }
}

/// Builds the full deterministic [`BiomeProfile`] for `(world_seed, region_x, region_z)`.
pub fn biome_profile(world_seed: u64, region_x: i32, region_z: i32) -> BiomeProfile {
    let id = RegionId {
        seed: world_seed,
        x: region_x,
        z: region_z,
    };
    let (primary, secondary) = biome_hashes(world_seed, region_x, region_z);
    let kind = classify_biome(world_seed, region_x, region_z);

    let r0 = (primary >> 32) as u16;
    let r1 = (primary >> 48) as u16;
    let r2 = secondary as u16;
    let r3 = (secondary >> 16) as u16;
    let r4 = (secondary >> 32) as u16;
    let r5 = (secondary >> 48) as u16;

    let (elevation, moisture, slope, scatter) = match kind {
        BiomeKind::MeadowValley => (
            ElevationProfile {
                baseline_mm: lerp_i32(r0, 8_500, 12_500),
                min_dry_mm: WATER_MM + 500,
                max_relief_mm: MAX_SETTLEMENT_RELIEF_MM,
                water_level_mm: WATER_MM,
            },
            MoistureProfile {
                moisture_milli: lerp_u16(r1, 320, 520),
                mist_density_milli: lerp_u16(r2, 120, 280),
                water_affinity_milli: lerp_u16(r3, 180, 340),
            },
            SlopeProfile {
                max_walkable_slope_mm_per_step: WALKABLE_SLOPE_MM_PER_STEP,
                max_landmark_slope_mm_per_step: 250,
                max_approach_slope_mm_per_step: 1_000,
                rock_slope_threshold_milli: 39,
            },
            ScatterBudget {
                foliage_density_milli: lerp_u16(r4, 165, 225),
                prop_density_milli: lerp_u16(r5, 35, 55),
                max_foliage_sites: 900,
                max_prop_sites: 260,
                min_landmark_clearance_mm: LANDMARK_AGENT_CLEARANCE_MM,
            },
        ),
        BiomeKind::HighlandPine => (
            ElevationProfile {
                baseline_mm: lerp_i32(r0, 12_500, 17_500),
                min_dry_mm: WATER_MM + 500,
                max_relief_mm: MAX_SETTLEMENT_RELIEF_MM,
                water_level_mm: WATER_MM,
            },
            MoistureProfile {
                moisture_milli: lerp_u16(r1, 200, 420),
                mist_density_milli: lerp_u16(r2, 180, 360),
                water_affinity_milli: lerp_u16(r3, 80, 220),
            },
            SlopeProfile {
                max_walkable_slope_mm_per_step: WALKABLE_SLOPE_MM_PER_STEP,
                max_landmark_slope_mm_per_step: 350,
                max_approach_slope_mm_per_step: 1_000,
                rock_slope_threshold_milli: 32,
            },
            ScatterBudget {
                foliage_density_milli: lerp_u16(r4, 150, 210),
                prop_density_milli: lerp_u16(r5, 45, 70),
                max_foliage_sites: 900,
                max_prop_sites: 260,
                min_landmark_clearance_mm: LANDMARK_AGENT_CLEARANCE_MM,
            },
        ),
        BiomeKind::RiversideStone => (
            ElevationProfile {
                baseline_mm: lerp_i32(r0, 7_800, 11_800),
                min_dry_mm: WATER_MM + 500,
                max_relief_mm: MAX_SETTLEMENT_RELIEF_MM,
                water_level_mm: WATER_MM,
            },
            MoistureProfile {
                moisture_milli: lerp_u16(r1, 560, 780),
                mist_density_milli: lerp_u16(r2, 300, 520),
                water_affinity_milli: lerp_u16(r3, 380, 620),
            },
            SlopeProfile {
                max_walkable_slope_mm_per_step: WALKABLE_SLOPE_MM_PER_STEP,
                max_landmark_slope_mm_per_step: 300,
                max_approach_slope_mm_per_step: 1_000,
                rock_slope_threshold_milli: 35,
            },
            ScatterBudget {
                foliage_density_milli: lerp_u16(r4, 130, 185),
                prop_density_milli: lerp_u16(r5, 55, 85),
                max_foliage_sites: 900,
                max_prop_sites: 260,
                min_landmark_clearance_mm: LANDMARK_AGENT_CLEARANCE_MM,
            },
        ),
        BiomeKind::CoastalMist => (
            ElevationProfile {
                baseline_mm: lerp_i32(r0, 7_200, 10_200),
                min_dry_mm: WATER_MM + 500,
                max_relief_mm: MAX_SETTLEMENT_RELIEF_MM,
                water_level_mm: WATER_MM,
            },
            MoistureProfile {
                moisture_milli: lerp_u16(r1, 740, 960),
                mist_density_milli: lerp_u16(r2, 620, 920),
                water_affinity_milli: lerp_u16(r3, 520, 820),
            },
            SlopeProfile {
                max_walkable_slope_mm_per_step: WALKABLE_SLOPE_MM_PER_STEP,
                max_landmark_slope_mm_per_step: 250,
                max_approach_slope_mm_per_step: 1_000,
                rock_slope_threshold_milli: 42,
            },
            ScatterBudget {
                foliage_density_milli: lerp_u16(r4, 100, 160),
                prop_density_milli: lerp_u16(r5, 40, 65),
                max_foliage_sites: 900,
                max_prop_sites: 260,
                min_landmark_clearance_mm: LANDMARK_AGENT_CLEARANCE_MM,
            },
        ),
    };

    BiomeProfile {
        id,
        kind,
        elevation,
        moisture,
        slope,
        scatter,
    }
}

impl BiomeProfile {
    /// Deterministic biome profile for a [`RegionId`].
    pub fn for_region(id: RegionId) -> Self {
        biome_profile(id.seed, id.x, id.z)
    }
}

/// Measures elevation, wetness, steepness and scatter counts of a generated
/// [`Region`] against its deterministic [`BiomeProfile`], with zero heap allocations.
pub fn measure_region_biome(region: &Region) -> RegionBiomeMetrics {
    let profile = BiomeProfile::for_region(region.id);
    let side = usize::from(region.side);
    let mut min_height_mm = i32::MAX;
    let mut max_height_mm = i32::MIN;
    let mut sum_height: i64 = 0;
    for &h in &region.heights_mm {
        min_height_mm = min_height_mm.min(h);
        max_height_mm = max_height_mm.max(h);
        sum_height += i64::from(h);
    }
    let count = region.heights_mm.len();
    let mean_height_mm = if count == 0 {
        min_height_mm = 0;
        max_height_mm = 0;
        0
    } else {
        (sum_height / count as i64) as i32
    };

    let wet_samples = region.water_mm.iter().filter(|w| w.is_some()).count();
    let dry_samples = region.water_mm.len().saturating_sub(wet_samples);

    let max_step = profile.slope.max_walkable_slope_mm_per_step;
    let mut steep_edges = 0usize;
    if side >= 2 && region.heights_mm.len() == side * side {
        for z in 0..side {
            let row = z * side;
            for x in 0..side {
                let h = region.heights_mm[row + x];
                if x + 1 < side && h.abs_diff(region.heights_mm[row + x + 1]) > max_step {
                    steep_edges += 1;
                }
                if z + 1 < side && h.abs_diff(region.heights_mm[row + x + side]) > max_step {
                    steep_edges += 1;
                }
            }
        }
    }

    let mut foliage_sites = 0usize;
    let mut prop_sites = 0usize;
    for zone in &region.scatter {
        foliage_sites += zone.foliage_sites.len();
        prop_sites += zone.prop_sites.len();
    }
    let within_scatter_budget = foliage_sites <= profile.scatter.max_foliage_sites
        && prop_sites <= profile.scatter.max_prop_sites;

    RegionBiomeMetrics {
        profile,
        min_height_mm,
        max_height_mm,
        mean_height_mm,
        dry_samples,
        wet_samples,
        steep_edges,
        foliage_sites,
        prop_sites,
        within_scatter_budget,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn biome_classification_is_deterministic_and_covers_all_four_kinds() {
        let mut counts = [0usize; 4];
        for seed in 0..64u64 {
            let kind = classify_biome(seed, 0, 0);
            assert_eq!(kind, classify_biome(seed, 0, 0));
            let profile = biome_profile(seed, 0, 0);
            assert_eq!(profile.kind, kind);
            assert_eq!(
                profile,
                BiomeProfile::for_region(RegionId { seed, x: 0, z: 0 })
            );
            assert!(profile.elevation.min_dry_mm > profile.elevation.water_level_mm);
            assert!(profile.moisture.moisture_milli <= PERMILLE_SCALE);
            assert!(
                profile.slope.max_landmark_slope_mm_per_step
                    <= profile.slope.max_approach_slope_mm_per_step
            );
            assert!(
                profile.slope.max_approach_slope_mm_per_step
                    <= profile.slope.max_walkable_slope_mm_per_step
            );
            let idx = BiomeKind::ALL.iter().position(|&k| k == kind).unwrap();
            counts[idx] += 1;
        }
        for (kind, count) in BiomeKind::ALL.into_iter().zip(counts) {
            assert!(
                count >= 6,
                "{kind:?} underrepresented in 64 seeds: {counts:?}"
            );
        }
    }

    #[test]
    fn extreme_coordinates_and_seeds_never_overflow() {
        for (seed, x, z) in [
            (0, i32::MIN, i32::MAX),
            (u64::MAX, i32::MAX, i32::MIN),
            (u64::MAX - 1, -1, 1),
            (42, 0, 0),
        ] {
            let first = biome_profile(seed, x, z);
            let again = biome_profile(seed, x, z);
            assert_eq!(first, again);
            assert!(!first.kind.as_str().is_empty());
        }
    }
}
