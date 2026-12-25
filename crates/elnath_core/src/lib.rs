//! Wire and content types shared by the renderer, offline tools and simulation.
pub mod agronomy;
mod character;
pub mod chronicle;
mod content;
pub use content::*;
mod craft;
pub mod craft_session;
mod dialogue;
pub use dialogue::Dialogue;
pub mod notice;
mod region;
mod registry;
pub mod skill_forge;
pub mod specialization;
mod stamina;
mod xr;
pub use character::*;
pub use craft::*;
pub use region::*;
pub use registry::*;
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
/// The encoding streams through one bounded buffer, whatever its length.
pub fn digest(value: &impl Serialize) -> serde_json::Result<String> {
    let mut sink = HashSink {
        hasher: blake3::Hasher::new(),
        block: Vec::with_capacity(SMALL_JSON_BYTES),
    };
    serde_json::to_writer(&mut sink, value)?;
    sink.hasher.update(&sink.block);
    Ok(sink.hasher.finalize().to_hex().to_string())
}

/// The compact JSON of `(digest(value), value)` and that digest, encoding
/// `value` once. `capacity` is a size hint in bytes.
pub fn seal(value: &impl Serialize, capacity: usize) -> serde_json::Result<(String, Vec<u8>)> {
    const HASH: std::ops::Range<usize> = 2..2 + 2 * blake3::OUT_LEN;
    const PAYLOAD: usize = HASH.end + 2;
    let mut bytes = Vec::with_capacity(capacity.max(PAYLOAD));
    bytes.extend_from_slice(b"[\"");
    bytes.resize(HASH.end, b'0');
    bytes.extend_from_slice(b"\",");
    serde_json::to_writer(&mut bytes, value)?;
    let hash = blake3::hash(&bytes[PAYLOAD..]).to_hex();
    bytes[HASH].copy_from_slice(hash.as_bytes());
    bytes.push(b']');
    Ok((hash.to_string(), bytes))
}

/// BLAKE3 hashes 1 KiB chunks side by side. Whole blocks of this size keep
/// every update aligned and wide enough for the widest SIMD path (16 chunks).
const HASH_BLOCK_BYTES: usize = 16 * 1024;
/// Most digests cover one receipt or item, so the block starts at this size.
const SMALL_JSON_BYTES: usize = 1024;

struct HashSink {
    hasher: blake3::Hasher,
    /// Never full between writes.
    block: Vec<u8>,
}

impl HashSink {
    /// Complete the block, hash the whole blocks that follow in place, and
    /// keep the rest.
    #[cold]
    #[inline(never)]
    fn fill(&mut self, bytes: &[u8]) {
        let (head, rest) = bytes.split_at(HASH_BLOCK_BYTES - self.block.len());
        self.block.extend_from_slice(head);
        self.hasher.update(&self.block);
        let (whole, tail) = rest.split_at(rest.len() - rest.len() % HASH_BLOCK_BYTES);
        self.hasher.update(whole);
        self.block.clear();
        self.block.extend_from_slice(tail);
    }
}

impl std::io::Write for HashSink {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.write_all(bytes)?;
        Ok(bytes.len())
    }

    // JSON arrives as many short pieces, often of constant length. Keep this
    // path small enough to inline, so that those copies need no call.
    #[inline(always)]
    fn write_all(&mut self, bytes: &[u8]) -> std::io::Result<()> {
        if bytes.len() < HASH_BLOCK_BYTES - self.block.len() {
            self.block.extend_from_slice(bytes);
        } else {
            self.fill(bytes);
        }
        Ok(())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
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

    /// The streamed hash and the sealed envelope against one whole encoding.
    fn check(value: &impl Serialize) {
        let json = serde_json::to_vec(value).unwrap();
        let hash = blake3::hash(&json).to_hex().to_string();
        assert_eq!(digest(value).unwrap(), hash, "{} bytes", json.len());
        let envelope = serde_json::to_vec(&(&hash, value)).unwrap();
        for capacity in [0, envelope.len(), 2 * envelope.len()] {
            assert_eq!(
                seal(value, capacity).unwrap(),
                (hash.clone(), envelope.clone())
            );
        }
    }

    #[test]
    fn streamed_digests_match_the_whole_encoding_around_block_edges() {
        const QUOTES: usize = 2;
        for edge in [SMALL_JSON_BYTES, HASH_BLOCK_BYTES, 3 * HASH_BLOCK_BYTES] {
            for len in edge - 3..=edge + 3 {
                // One long write, then the same length with an offset start.
                check(&"x".repeat(len - QUOTES));
                check(&(7, "y".repeat(len - QUOTES), [0_u8; 3]));
            }
        }
        // Many short writes that cross several blocks at uneven offsets.
        check(&(0..20_000_u32).collect::<Vec<_>>());
        check(&());
        check(&"");
    }

    #[test]
    fn an_encoding_error_yields_no_digest() {
        let unkeyable = std::collections::BTreeMap::from([([1, 2], 3)]);
        assert!(digest(&unkeyable).is_err());
        assert!(seal(&unkeyable, 0).is_err());
    }
}
