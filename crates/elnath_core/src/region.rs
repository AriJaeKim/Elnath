use crate::{Receipt, digest};
use serde::{Deserialize, Serialize};
use std::{ops::Deref, sync::Arc};

/// Right-handed, Y up. Region positions are relative to the low X/Z corner.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PositionMm(pub [i32; 3]);

impl PositionMm {
    pub fn metres(self) -> [f32; 3] {
        self.0.map(|mm| mm as f32 / 1000.0)
    }
    pub fn is_origin(&self) -> bool {
        self.0 == [0; 3]
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct RegionId {
    pub seed: u64,
    pub x: i32,
    pub z: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct LotId {
    pub region: RegionId,
    pub slot: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum NpcId {
    Potter,
    Resident(LotId),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Personality {
    Patient,
    Curious,
    Cautious,
    Sociable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Background {
    RiverPotter,
    HillFarmer,
    TravellingSmith,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Motivation {
    RestoreCrossing,
    KeepCrossingSafe,
    FeedNeighbours,
    TeachAnApprentice,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Memory {
    WitnessedDelivery(Receipt),
    Settled(LotId),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Npc {
    pub id: NpcId,
    pub personality: Personality,
    pub background: Background,
    pub motivation: Motivation,
    pub memories: Vec<Memory>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum BuildingKind {
    Cottage,
    Forge,
}

/// Additional identity data for generated residents. Keep the simulation's
/// NPC record and its serialized fields common to both kinds of NPC.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Resident {
    #[serde(flatten)]
    pub npc: Npc,
    pub name: String,
    pub secondary_trait: Personality,
    pub history: String,
    pub daily_drive: String,
    pub home: LotId,
    pub workplace: LotId,
}

impl std::ops::Deref for Resident {
    type Target = Npc;

    fn deref(&self) -> &Npc {
        &self.npc
    }
}

/// Axis-aligned grammar terminals, stacked bottom to top from the base.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BuildingLayer {
    pub mesh: String,
    pub height_mm: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Building {
    pub id: LotId,
    pub kind: BuildingKind,
    pub base: PositionMm,
    pub size_mm: [u32; 3],
    pub layers: Vec<BuildingLayer>,
    pub resident: Resident,
}

/// Axis-aligned rectangle on graded ground, centred at ground level.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Paving {
    pub centre: PositionMm,
    pub size_xz_mm: [u32; 2],
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settlement {
    pub centre: PositionMm,
    pub roads: Vec<Paving>,
    /// None in wilderness regions without a viable site.
    pub plaza: Option<Paving>,
    pub buildings: Vec<Building>,
}

/// Channel order matches Region::biome_weights.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Biome {
    Grass,
    Dirt,
    Rock,
    Snow,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScatterZone {
    pub biome: Biome,
    pub foliage: String,
    pub prop: String,
    /// Disjoint lists of grounded instance anchors.
    pub foliage_sites: Vec<PositionMm>,
    pub prop_sites: Vec<PositionMm>,
}

pub const REGION_SCHEMA: u32 = 2;
pub const REGION_GENERATOR: u32 = 2;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Region {
    pub schema: u32,
    pub generator: u32,
    pub id: RegionId,
    pub side: u16,
    pub spacing_mm: u32,
    /// Row-major, increasing X first. The last samples overlap adjacent regions.
    pub heights_mm: Vec<i32>,
    /// Absolute surface elevation at submerged samples, None on dry land.
    pub water_mm: Vec<Option<i32>>,
    /// Grass, dirt, rock and snow, independently rounded to bytes.
    pub biome_weights: Vec<[u8; 4]>,
    pub scatter: Vec<ScatterZone>,
    pub settlement: Settlement,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorldBundle {
    pub region: Region,
    pub blake3: String,
}

impl WorldBundle {
    pub fn new(region: Region) -> serde_json::Result<Self> {
        Ok(Self {
            blake3: digest(&region)?,
            region,
        })
    }

    /// Check version, raster dimensions and integrity. This is not an
    /// authenticity check or gameplay validation of untrusted content.
    pub fn verify(&self) -> bool {
        let r = &self.region;
        let len = usize::from(r.side).pow(2);
        r.schema == REGION_SCHEMA
            && r.generator == REGION_GENERATOR
            && r.side >= 2
            && r.spacing_mm > 0
            && r.heights_mm.len() == len
            && r.water_mm.len() == len
            && r.water_mm
                .iter()
                .zip(&r.heights_mm)
                .all(|(surface, ground)| surface.is_none_or(|y| y > *ground))
            && r.biome_weights.len() == len
            && digest(r).is_ok_and(|hash| hash == self.blake3)
    }
}

/// A bundle that passed [`WorldBundle::verify`] and cannot change since. Whoever
/// holds one need not hash the region again, so a worker thread can pay for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedBundle(Arc<WorldBundle>);

impl VerifiedBundle {
    /// Hashes the region. `None` if it is damaged or of another version.
    pub fn new(bundle: WorldBundle) -> Option<Self> {
        bundle.verify().then(|| Self(Arc::new(bundle)))
    }
}

impl Deref for VerifiedBundle {
    type Target = WorldBundle;

    fn deref(&self) -> &WorldBundle {
        &self.0
    }
}
