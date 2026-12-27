//! A region seen from far away: a few hundred numbers instead of a bundle.
use super::{CornerCache, Grading, Ground, SIDE, SPACING_MM, settlement, terrain};
use elnath_core::{
    Biome, PositionMm, RegionId, WorldBundle,
    serde::{Deserialize, Serialize},
};

/// Region samples between two neighbouring LOD vertices.
pub const LOD_STRIDE: usize = 8;
/// Coarse cells along one region edge.
pub const LOD_CELLS: usize = (SIDE - 1) / LOD_STRIDE;
/// Height vertices along one region edge, both borders included.
pub const LOD_SIDE: usize = LOD_CELLS + 1;
/// Distance between two neighbouring LOD vertices.
pub const LOD_SPACING_MM: u32 = SPACING_MM * LOD_STRIDE as u32;

/// Channel order of [`elnath_core::Region::biome_weights`].
const BIOMES: [Biome; 4] = [Biome::Grass, Biome::Dirt, Biome::Rock, Biome::Snow];

/// Distant summary of one region. Rasters are indexed `[z][x]`. Vertices are
/// copied from the region, never averaged, so neighbours share their border
/// vertices exactly.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(crate = "elnath_core::serde", deny_unknown_fields)]
pub struct DistantRegionLod {
    pub id: RegionId,
    /// Ground at region samples 0, 8, 16 and so on up to 64.
    pub heights_mm: [[i32; LOD_SIDE]; LOD_SIDE],
    /// The biome with the most weight over each cell's samples, borders
    /// included. A tie goes to the earlier channel.
    pub biomes: [[Biome; LOD_CELLS]; LOD_CELLS],
    /// Highest water surface anywhere in the region, including ponds that fall
    /// between vertices. None if the region is dry.
    pub water_mm: Option<i32>,
    /// Plaza centre in region coordinates, as a landmark. None in wilderness.
    pub plaza: Option<PositionMm>,
}

impl DistantRegionLod {
    /// Summarize a generated region. Refuses a damaged bundle or another raster size.
    pub fn from_bundle(bundle: &WorldBundle) -> Result<Self, &'static str> {
        let region = &bundle.region;
        if !bundle.verify() || usize::from(region.side) != SIDE || region.spacing_mm != SPACING_MM {
            return Err("Invalid region for a distant summary");
        }
        Ok(Self::sample(
            region.id,
            &region.heights_mm,
            &region.water_mm,
            &region.biome_weights,
            region.settlement.plaza.as_ref().map(|plaza| plaza.centre),
        ))
    }

    /// Every raster holds `SIDE * SIDE` samples.
    fn sample(
        id: RegionId,
        heights_mm: &[i32],
        water_mm: &[Option<i32>],
        biome_weights: &[[u8; 4]],
        plaza: Option<PositionMm>,
    ) -> Self {
        let vertex = |z, x| heights_mm[(z * SIDE + x) * LOD_STRIDE];
        let biome = |cell_z, cell_x| {
            let mut totals = [0u32; BIOMES.len()];
            for z in cell_z * LOD_STRIDE..=(cell_z + 1) * LOD_STRIDE {
                for x in cell_x * LOD_STRIDE..=(cell_x + 1) * LOD_STRIDE {
                    for (total, weight) in totals.iter_mut().zip(biome_weights[z * SIDE + x]) {
                        *total += u32::from(weight);
                    }
                }
            }
            let mut best = 0;
            for channel in 1..totals.len() {
                if totals[channel] > totals[best] {
                    best = channel;
                }
            }
            BIOMES[best]
        };
        Self {
            id,
            heights_mm: std::array::from_fn(|z| std::array::from_fn(|x| vertex(z, x))),
            biomes: std::array::from_fn(|z| std::array::from_fn(|x| biome(z, x))),
            water_mm: water_mm.iter().copied().flatten().max(),
            plaza,
        }
    }
}

/// The summary [`DistantRegionLod::from_bundle`] gives for `generate(id)`,
/// without scatter or a bundle digest. Terrain erosion still runs in full. A
/// region whose settlement cannot be built has no bundle and shows no plaza.
pub fn generate_distant_lod(id: RegionId) -> DistantRegionLod {
    let ground = Ground::new(
        id,
        terrain::elevation(id, &CornerCache::new(0)),
        Grading::Legacy,
    );
    let settlement = settlement::place(id, ground.seed, ground.site, &ground.terrain);
    let plaza = settlement.ok().and_then(|settlement| settlement.plaza);
    DistantRegionLod::sample(
        id,
        &ground.heights_mm,
        &ground.water_mm,
        &ground.biome_weights,
        plaza.map(|plaza| plaza.centre),
    )
}
