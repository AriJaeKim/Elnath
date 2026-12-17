use crate::{Receipt, digest};
use serde::{Deserialize, Serialize};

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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BuildingKind {
    Cottage,
    Forge,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Building {
    pub id: LotId,
    pub kind: BuildingKind,
    pub base: PositionMm,
    pub size_mm: [u32; 3],
    pub resident: Npc,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settlement {
    pub centre: PositionMm,
    pub buildings: Vec<Building>,
}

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
    /// Grass, dirt, rock and snow, independently rounded to bytes.
    pub biome_weights: Vec<[u8; 4]>,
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
        r.schema == 1
            && r.generator == 1
            && r.side >= 2
            && r.spacing_mm > 0
            && r.heights_mm.len() == len
            && r.biome_weights.len() == len
            && digest(r).is_ok_and(|hash| hash == self.blake3)
    }
}
