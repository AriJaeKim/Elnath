//! Wire and content types shared by the renderer, offline tools and simulation.
mod character;
mod content;
pub use content::*;
mod craft;
mod dialogue;
pub use dialogue::Dialogue;
mod region;
mod stamina;
mod xr;
pub use character::*;
pub use craft::*;
pub use region::*;
pub use serde;
use serde::{Deserialize, Serialize};
pub use stamina::*;
pub use xr::*;

/// Authoritative fixed tick of the region simulation.
pub const TICKS_PER_SECOND: u32 = 60;
/// Fastest accepted movement in one region tick: 4.5 m/s.
pub const MM_PER_TICK: u32 = 75;
/// The flooded road counts 30 Hz ticks in its content, journals and receipts.
/// Changing either value changes every recorded replay digest.
pub const EXPEDITION_TICKS_PER_SECOND: u32 = 30;
/// Fastest accepted movement in one expedition tick: 4.5 m/s.
pub const EXPEDITION_MM_PER_TICK: u32 = 150;

/// Hash the compact JSON encoding. Wire types use fixed field order and no unordered maps.
pub fn digest(value: &impl Serialize) -> serde_json::Result<String> {
    Ok(blake3::hash(&serde_json::to_vec(value)?)
        .to_hex()
        .to_string())
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ValleyMap {
    schema: u32,
    rules: u32,
    revision: u32,
    seed: u32,
    ticks_per_second: u32,
    pub ridge_mm: u32,
    pub ford_mm: u32,
    pub water_mm: u32,
    pub bridge_mm: u32,
    pub period_ticks: u32,
    pub warning_tick: u32,
    pub surge_tick: u32,
}

impl ValleyMap {
    pub fn parse(source: &str) -> Result<Self, &'static str> {
        let m: Self = serde_json::from_str(source).map_err(|_| "Invalid valley format")?;
        if (m.schema, m.rules, m.revision, m.seed, m.ticks_per_second)
            != (1, 1, 1, 42, EXPEDITION_TICKS_PER_SECOND)
            || !(0 < m.water_mm
                && m.water_mm < m.ford_mm
                && m.ford_mm < m.ridge_mm
                && m.ridge_mm <= 900_000)
            || !(0 < m.bridge_mm && m.bridge_mm < m.ford_mm)
            || !(0 < m.warning_tick
                && m.warning_tick < m.surge_tick
                && m.surge_tick < m.period_ticks
                && m.period_ticks <= 900)
            || m.water_mm.div_ceil(EXPEDITION_MM_PER_TICK) > m.surge_tick
        {
            return Err("Invalid valley revision, route or tide");
        }
        Ok(m)
    }
    pub fn approach_mm(&self) -> u32 {
        (self.ford_mm - self.water_mm) / 2
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, PartialOrd, Ord)]
pub enum Actor {
    A,
    B,
}
impl Actor {
    /// The flooded-road fixture has two participants. Other seats observe.
    pub fn from_seat(slot: usize) -> Option<Self> {
        [Self::A, Self::B].get(slot).copied()
    }

    pub fn other(self) -> Self {
        match self {
            Self::A => Self::B,
            Self::B => Self::A,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Intent {
    /// One fixed tick of local displacement in millimetres, X/Y/Z.
    Move([i16; 3]),
    Join,
    Cache,
    Craft,
    Offer,
    Take,
    Cancel,
    Ridge,
    Ford,
    Wade,
    Wait(u32),
    // The original unit variants always refer to claim 1, including on replay.
    Pickup,
    PickupAt(u64),
    Release(u64),
    Home,
    Deliver,
    DeliverAt(u64),
    Cross,
    Inspect,
    Check,
    File,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Command {
    pub actor: Actor,
    pub id: u64,
    pub action: Intent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Receipt {
    pub carrier: Actor,
    pub maker: Option<Actor>,
    pub tick: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Effect {
    Progress,
    SweptBack,
    Released,
    Repaired(Receipt),
    Filed,
}
pub type Outcome = Result<Effect, &'static str>;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Place {
    #[default]
    Town,
    Bank,
    Depot,
    FarSign,
}
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Inspection {
    #[default]
    Unseen,
    Available,
    Accepted,
    Checked,
    Filed,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn movement_is_a_stable_wire_command() {
        let cmd = Command {
            actor: Actor::B,
            id: 7,
            action: Intent::Move([30, -40, 50]),
        };
        let wire = r#"{"actor":"B","id":7,"action":{"Move":[30,-40,50]}}"#;
        assert_eq!(serde_json::to_string(&cmd).unwrap(), wire);
        assert_eq!(serde_json::from_str::<Command>(wire).unwrap(), cmd);
        assert_eq!(
            digest(&cmd).unwrap(),
            blake3::hash(wire.as_bytes()).to_hex().as_str()
        );
    }
}
