//! Which persistent world a zone serves, and which of its commits. The
//! `<save>.seats` checkpoint owns both values, and `<save>.mark` holds the
//! newest generation ever committed there. Neither is a secret: the ID
//! tells worlds apart and authenticates nothing.
use crate::token::{Refusal, hex, unhex_into};
use serde::{Deserialize, Deserializer, Serialize, Serializer, de::Error};
use std::{fmt, str::FromStr};

/// Encoded size of a [`WorldInstanceId`] in the handshake and on the wire.
pub const WORLD_ID_BYTES: usize = 16;

/// Random 128-bit name of one persistent world. It survives commits, restarts
/// and solo imports, and `--restore-backup` replaces it. All zeros means "no
/// world named" and never names a real one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct WorldInstanceId([u8; WORLD_ID_BYTES]);

impl WorldInstanceId {
    /// No world. A fence holding it accepts any world.
    pub const UNBOUND: Self = Self([0; WORLD_ID_BYTES]);

    pub const fn from_bytes(bytes: [u8; WORLD_ID_BYTES]) -> Self {
        Self(bytes)
    }

    pub const fn to_bytes(self) -> [u8; WORLD_ID_BYTES] {
        self.0
    }

    pub fn is_unbound(self) -> bool {
        self == Self::UNBOUND
    }

    /// A new ID from the operating system's random source.
    pub fn fresh() -> std::io::Result<Self> {
        loop {
            let seed = lightyear::netcode::try_generate_key().map_err(std::io::Error::other)?;
            let id = Self::truncate(seed);
            if !id.is_unbound() {
                return Ok(id);
            }
        }
    }

    /// The ID every reader derives for a seat file written before IDs existed.
    pub(crate) fn derived(seat_file: &[u8]) -> Self {
        let mut hash =
            blake3::derive_key("elnath 2026-12-27 seat file schema 1 world id", seat_file);
        // Keep the one reserved value unreachable.
        if hash[..WORLD_ID_BYTES].iter().all(|&b| b == 0) {
            hash[WORLD_ID_BYTES - 1] = 1;
        }
        Self::truncate(hash)
    }

    fn truncate(bytes: [u8; 32]) -> Self {
        let mut id = [0; WORLD_ID_BYTES];
        id.copy_from_slice(&bytes[..WORLD_ID_BYTES]);
        Self(id)
    }
}

impl fmt::Display for WorldInstanceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&hex(&self.0))
    }
}

impl FromStr for WorldInstanceId {
    type Err = &'static str;

    /// Exactly the text `Display` writes: 32 lowercase hex digits, not all zero.
    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let mut id = [0; WORLD_ID_BYTES];
        let lowercase = !text.bytes().any(|b| b.is_ascii_uppercase());
        if !(lowercase && unhex_into(text, &mut id)) {
            return Err("world ID must be 32 lowercase hex digits");
        }
        if Self(id).is_unbound() {
            return Err("world ID must not be all zeros");
        }
        Ok(Self(id))
    }
}

// Hex in the JSON seat file, 16 raw bytes on the wire.
impl Serialize for WorldInstanceId {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if serializer.is_human_readable() {
            serializer.collect_str(self)
        } else {
            self.0.serialize(serializer)
        }
    }
}

impl<'de> Deserialize<'de> for WorldInstanceId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        if deserializer.is_human_readable() {
            let text = String::deserialize(deserializer)?;
            let mut id = [0; WORLD_ID_BYTES];
            if !unhex_into(&text, &mut id) {
                return Err(D::Error::custom("world ID must be 32 hex digits"));
            }
            Ok(Self(id))
        } else {
            Deserialize::deserialize(deserializer).map(Self)
        }
    }
}

/// One committed state of one world. `generation` counts the checkpoint
/// commits of `world_id`: 0 before the first, never reused after it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct WorldRevision {
    pub world_id: WorldInstanceId,
    pub generation: u64,
}

impl fmt::Display for WorldRevision {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "world {} generation {}", self.world_id, self.generation)
    }
}

/// What a client or operator expects of a zone. The two checks are
/// independent, and the default accepts every zone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct WorldFence {
    /// The world expected, or [`WorldInstanceId::UNBOUND`] for any.
    pub world_id: WorldInstanceId,
    /// The oldest generation accepted. A restored backup is older than this.
    pub min_generation: u64,
}

impl WorldFence {
    /// Accept only `revision`'s world, at its generation or a later one.
    pub fn at_least(revision: WorldRevision) -> Self {
        Self {
            world_id: revision.world_id,
            min_generation: revision.generation,
        }
    }

    pub fn check(self, held: WorldRevision) -> Result<(), Refusal> {
        if !self.world_id.is_unbound() && self.world_id != held.world_id {
            return Err(Refusal::WrongWorld);
        }
        if held.generation < self.min_generation {
            return Err(Refusal::StaleWorld);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HELD: WorldRevision = WorldRevision {
        world_id: WorldInstanceId([7; WORLD_ID_BYTES]),
        generation: 5,
    };

    #[test]
    fn fresh_ids_are_named_and_distinct() {
        let (a, b) = (
            WorldInstanceId::fresh().unwrap(),
            WorldInstanceId::fresh().unwrap(),
        );
        assert!(!a.is_unbound() && !b.is_unbound());
        assert_ne!(a, b);
    }

    #[test]
    fn text_and_both_encodings_round_trip() {
        use bevy_replicon::postcard;
        let id = HELD.world_id;
        assert_eq!(id.to_string(), "07".repeat(16));
        assert_eq!(id.to_string().parse(), Ok(id));
        for bad in [
            "",
            "07",
            &"AB".repeat(16),
            &"0".repeat(32),
            &"0g".repeat(16),
        ] {
            assert!(bad.parse::<WorldInstanceId>().is_err(), "{bad}");
        }
        let json = serde_json::to_string(&id).unwrap();
        assert_eq!(json, format!("\"{id}\""));
        assert_eq!(serde_json::from_str::<WorldInstanceId>(&json).unwrap(), id);
        let mut buffer = [0; 32];
        let wire = postcard::to_slice(&id, &mut buffer).unwrap();
        assert_eq!(wire, [7; WORLD_ID_BYTES]);
        assert_eq!(postcard::from_bytes::<WorldInstanceId>(wire).unwrap(), id);
    }

    #[test]
    fn a_fence_refuses_other_worlds_and_older_generations() {
        assert_eq!(WorldFence::default().check(HELD), Ok(()));
        assert_eq!(WorldFence::default().check(Default::default()), Ok(()));
        assert_eq!(WorldFence::at_least(HELD).check(HELD), Ok(()));
        let later = WorldRevision {
            generation: 6,
            ..HELD
        };
        assert_eq!(WorldFence::at_least(HELD).check(later), Ok(()));
        assert_eq!(
            WorldFence::at_least(later).check(HELD),
            Err(Refusal::StaleWorld)
        );
        let other = WorldRevision {
            world_id: WorldInstanceId([8; WORLD_ID_BYTES]),
            ..later
        };
        assert_eq!(
            WorldFence::at_least(HELD).check(other),
            Err(Refusal::WrongWorld)
        );
        // A generation without a world still fences.
        let any_world = WorldFence {
            min_generation: 6,
            ..Default::default()
        };
        assert_eq!(any_world.check(HELD), Err(Refusal::StaleWorld));
        assert_eq!(any_world.check(other), Ok(()));
    }
}
