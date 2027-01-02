//! One authoritative zone over Lightyear netcode. The server owns the only
//! `Atlas` and steps it at 60 Hz. Clients submit `RegionIntent`s and read
//! back replicated poses, filtered by area-of-interest cell.
mod client;
mod drain;
mod login;
mod login_service;
mod metrics;
mod movement;
mod persistence;
mod revocations;
mod server;
mod token;
mod world_id;
pub use drain::{
    DRAIN_BUDGET_TICKS, DrainConfig, DrainController, DrainOutcome, DrainPhase, DrainStatus,
};
pub use login::{
    IssuedConnectToken, LoginIssuer, decode_connect_token_hex, encode_connect_token_hex,
    load_caller_key_file, load_connect_token_file, load_netcode_key_file, load_seat_key_file,
    loopback_connect_addr, parse_netcode_key,
};
pub use login_service::{
    CallerKey, Channel, LOGIN_PATH, LoginError, LoginGrant, LoginRequest, LoginService,
    MAX_ISSUES_PER_CLIENT, MAX_LOGIN_BODY_BYTES, MAX_TRACKED_CLIENTS, RATE_WINDOW_SECS,
    serve_login,
};
pub use metrics::{ServerMetrics, TrafficPeaks};
pub use movement::{Prediction, RemotePoses};
pub use persistence::{
    ZoneSave, commit_worker, enable_saves, enable_zone_saves, load_atlas, load_zone,
    load_zone_with_fence, open_pg_world, pg_store, repair_commits::CommitStats, tx_store,
};

pub use client::{Owner, ZoneView, client, join_local, join_udp, leave, resend, submit};
pub use revocations::{enable_revocation_reload, load_revocations, update_revocations};
pub use server::{
    Closure, Frames, GracefulShutdownSignal, MAX_RECORDED_FRAMES, OPEN_SEAT_HOLD_TICKS, ZoneServer,
    commit_repairs, enable_graceful_shutdown, prefetch_regions, replay, server,
};
pub use token::{
    DEFAULT_TOKEN_TTL_SECS, HANDSHAKE_RULES_DIGEST_BYTES, ISSUE_SKEW_SECS, LOOPBACK_SEAT_KEY,
    MAX_ACCEPTED_SEAT_KEYS, MAX_REVOCATION_ENTRIES, NETCODE_TOKEN_EXPIRE_SECS, Refusal,
    RevocationList, SEAT_TOKEN_BYTES, SeatKey, SeatKeyRing, SeatToken, credentials,
    credentials_with_fence, credentials_with_rules, loopback_token, parse_seat_key, unix_now,
};
pub use world_id::{WORLD_ID_BYTES, WorldFence, WorldInstanceId, WorldRevision};

use bevy_app::App;
use bevy_ecs::component::Component;
use elnath_core::{
    Disciplines, INVENTORY_SLOTS, Inventory, Item, ItemKind, PositionMm, RegionId, RulesDigest,
    Skills, TICKS_PER_SECOND,
};
use elnath_sim::{
    ActorAction, MAX_REGION_PLOTS, OwnerMastery, PlotSiteView, RegionBoard, RegionIntent, Task,
};
use lightyear::prelude::*;
use serde::de::{self, SeqAccess, Unexpected, Visitor};
use serde::{Deserialize, Deserializer, Serialize};
use std::fmt;
use std::time::Duration;

pub use lightyear::netcode::{ConnectToken, Key};
pub use lightyear::prelude::{Authentication, PeerId};

/// One authoritative simulation tick. Both sides run Lightyear on this step.
pub const TICK: Duration = Duration::from_nanos(1_000_000_000 / TICKS_PER_SECOND as u64);
/// Version 15 shows other players' fights and the land. Player bodies carry an
/// [`ActorAction`], `WildsView` ends in the region's harvest pressure, and
/// `OwnerState` and `OwnerLedgerDelta` carry the region's plot sites, the latter
/// with `REGION`. The tick ack, the channels and the handshake layout are those
/// of version 14.
/// Version 14 runs the 60 Hz combat windows. The tick ack packs six-bit regen
/// delay and dodge counts and drops the invulnerability flag, which the dodge
/// count implies. A body's footing byte carries its coyote ticks, and `Fighter`
/// carries `hitstop_ticks` and `spirit_hitstop_ticks`.
/// Version 13 names the persistent world. The handshake appends the expected
/// `WorldInstanceId` and minimum generation to its user data, `ZoneStamp` and
/// `OwnerState` carry the zone's own, and `ItemKind::TeaLeaf` joins the item
/// encoding at discriminant 7.
/// Version 12 added the living-world views `mastery` and `board` to `OwnerState`
/// and `OwnerLedgerDelta` (dirty bits 14 and 15), and `Who::Wildlife`. The tick
/// ack, the channels and the handshake layout are those of version 11.
/// Version 11 split 60 Hz owner egress into the compact `<= 24 B`
/// `OwnerTickAck` on `UnreliableTick` (`ChannelMode::SequencedUnreliable`) and
/// dirty-bit `OwnerLedgerDelta` on `Ordered`, keeping `OwnerState` for initial
/// link sync and keeping the 66-byte `SeatToken` + 32-byte `rules_digest`
/// handshake layout unchanged.
/// Version 10 froze the Gate 0B contract: carried the 32-byte BLAKE3
/// `rules_digest` in the netcode handshake user data and `ZoneStamp`, refused
/// mismatched digests before seating, added `disciplines` to `OwnerState`,
/// added `purity` and optional `craft_stamp` to `Item`, added the six frozen
/// one-shot `RegionIntent` variants, and clamped every one-shot submission to
/// one tick per sequence.
/// Version 9 paid for a market piece with three slots instead of one.
/// Version 8 numbered submissions per seat instead of per link.
pub const PROTOCOL_ID: u64 = 0x454C_4E41_5448_000F;

// Submission numbers wrap. Half the range is ambiguous and never newer.
fn newer(seq: u32, previous: u32) -> bool {
    matches!(seq.wrapping_sub(previous), 1..=0x7fff_ffff)
}

// Low 16-bit simulation ticks wrap every ~18.2 min at 60 Hz (half-range ~9.1 min,
// >> 3 s netcode timeout). Half the range is ambiguous and never newer.
pub(crate) fn newer_tick(tick: u16, previous: u16) -> bool {
    matches!(tick.wrapping_sub(previous), 1..=0x7fff)
}

/// Public fixture for local development only. Never use for public servers.
pub const LOOPBACK_KEY: Key = [0; 32];
/// Side of one area-of-interest cell.
pub const AOI_CELL_MM: i32 = 8_000;
/// A client sees its own cell and this many cells around it.
pub const AOI_RADIUS_CELLS: i32 = 1;
/// Longest hold one submission may ask for. A silent client stops after it.
pub const MAX_HOLD_TICKS: u16 = 10 * TICKS_PER_SECOND as u16;
/// Longest [`ZoneStamp::digest`] a client decodes: a BLAKE3 hash in hex.
pub const MAX_ZONE_DIGEST_BYTES: usize = 64;
/// Longest [`Rejection::reason`] a client decodes, in UTF-8 bytes.
pub const MAX_REJECTION_REASON_BYTES: usize = 256;
/// Most residents of one region a client decodes, in `commissions` and `met`.
/// Each resident has its own lot and `LotId::slot` is a `u8`. Generated regions
/// have at most 16.
pub const MAX_WIRE_RESIDENTS: usize = 256;

/// The cell a position falls in.
pub fn cell(at: PositionMm) -> [i32; 2] {
    [
        at.0[0].div_euclid(AOI_CELL_MM),
        at.0[2].div_euclid(AOI_CELL_MM),
    ]
}

/// Whether a viewer in cell `from` receives an entity in cell `to`.
pub fn in_interest(from: [i32; 2], to: [i32; 2]) -> bool {
    from[0].abs_diff(to[0]) <= AOI_RADIUS_CELLS as u32
        && from[1].abs_diff(to[1]) <= AOI_RADIUS_CELLS as u32
}

/// Which body a replicated entity is: a player slot, a resident index or a
/// wildlife slot. All three are replicated with a [`Pose`].
#[derive(
    Component, Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
pub enum Who {
    Actor(u16),
    Resident(u16),
    /// `WildlifeView::slot` in the region of its `Pose`.
    Wildlife(u16),
}

/// Local position and region after the stamped tick.
#[derive(Component, Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pose(pub PositionMm, pub elnath_sim::RegionCoord);

/// Current public state. Protocol 15 has one tick, also used for movement pacing.
#[derive(Component, Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ZoneStamp {
    /// The same public board for every admitted seat, even outside pose AOI.
    pub bridge: elnath_sim::BridgeState,
    pub tick: u64,
    /// Whole-atlas BLAKE3 after this exact tick. Empty between digest samples.
    /// At most [`MAX_ZONE_DIGEST_BYTES`].
    #[serde(deserialize_with = "read_text::<_, MAX_ZONE_DIGEST_BYTES>")]
    pub digest: String,
    /// Canonical BLAKE3 digest of the zone's active rules registry.
    pub rules_digest: RulesDigest,
    /// The persistent world this zone serves.
    pub world_id: WorldInstanceId,
    /// Its last committed checkpoint, or 0 before the first.
    pub world_generation: u64,
}

impl ZoneStamp {
    /// What a client gives [`WorldFence::at_least`] to refuse an older copy.
    pub fn revision(&self) -> WorldRevision {
        WorldRevision {
            world_id: self.world_id,
            generation: self.world_generation,
        }
    }
}

/// Apply `intent` on each of the next `ticks` server ticks. A later submission
/// replaces an earlier one, so releasing a key is a zero-tick submission.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Submit {
    /// Counts up per seat, across reconnects and restarts of a server that
    /// saves its zone, and wraps through zero. A new
    /// link continues from the first `OwnerState::seq` it receives. The server
    /// echoes the newest accepted number and ignores old or repeated numbers,
    /// so resending one that already ran cannot run it twice.
    pub seq: u32,
    pub intent: RegionIntent,
    pub ticks: u16,
}

/// Why the server dropped a submission, and on which tick.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rejection {
    pub seq: u32,
    pub tick: u64,
    /// At most [`MAX_REJECTION_REASON_BYTES`].
    #[serde(deserialize_with = "read_text::<_, MAX_REJECTION_REASON_BYTES>")]
    pub reason: String,
}

/// State only the owning client receives.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OwnerState {
    pub slot: u16,
    /// Movement after this acknowledgement. Independent pose replication can lag.
    pub body: elnath_sim::Body,
    /// Last acknowledged submission (including a replacement or rejection).
    pub seq: u32,
    /// Ticks of that submission still to run.
    pub remaining: u16,
    /// Present on generated zones hosted by the dedicated server.
    pub region: Option<RegionId>,
    /// At most [`INVENTORY_SLOTS`] items.
    #[serde(deserialize_with = "read_inventory")]
    pub inventory: Inventory,
    /// Only participants have an expedition pack.
    pub expedition: Option<elnath_sim::ExpeditionPack>,
    pub skills: Skills,
    /// Bounded per-character discipline XP map (always serialized in binary).
    pub disciplines: Disciplines,
    pub boosts: elnath_sim::Boosts,
    /// Public orders in resident slot order. None once filled today. At most
    /// [`MAX_WIRE_RESIDENTS`].
    #[serde(deserialize_with = "elnath_core::bounded::<_, _, MAX_WIRE_RESIDENTS>")]
    pub commissions: Vec<Option<elnath_sim::Commission>>,
    pub material: ItemKind,
    /// Gather and craft durations in server ticks.
    pub work_ticks: [u16; 2],
    /// At most [`MAX_WIRE_RESIDENTS`].
    #[serde(deserialize_with = "elnath_core::bounded::<_, _, MAX_WIRE_RESIDENTS>")]
    pub met: Vec<u16>,
    pub task: Option<(Task, u16)>,
    pub rejected: Option<Rejection>,
    /// The owner's session, class, fighter and techniques. A counter that runs
    /// every tick may trail the server by up to `MASTERY_INTERVAL_TICKS - 1`.
    pub mastery: OwnerMastery,
    /// Public living-world state of the owner's region.
    pub board: RegionBoard,
    /// The persistent world and its committed generation when this snapshot was
    /// built. `OwnerLedgerDelta` leaves both alone, and `ZoneStamp` stays current.
    pub world_id: WorldInstanceId,
    pub world_generation: u64,
    /// Every plot site of `region`, at most [`MAX_REGION_PLOTS`]. The
    /// index is the slot. Empty in a world without the living rules. A longer
    /// list fails to decode.
    #[serde(deserialize_with = "elnath_core::bounded::<_, _, MAX_REGION_PLOTS>")]
    pub plot_sites: Vec<PlotSiteView>,
    /// Only for a completed Help with this sequence. Lightyear
    /// messages are individually framed. A postcard reader without it consumes
    /// just the prefix, and a sender without it omits this trailer.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "read_help"
    )]
    pub help: Option<HelpReply>,
}

/// [`OwnerState::help`]. A message may end before this trailer, which reads as
/// `None`. A trailer that is there but truncated or malformed is an error.
fn read_help<'de, D: Deserializer<'de>>(d: D) -> Result<Option<HelpReply>, D::Error> {
    struct Trailer;
    impl<'de> Visitor<'de> for Trailer {
        type Value = Option<HelpReply>;

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("a help reply, or the end of the message")
        }

        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
            // Any byte is a valid `u8`, so this read fails only at the end.
            match seq.next_element::<u8>() {
                Err(_) | Ok(None | Some(0)) => Ok(None),
                Ok(Some(1)) => match seq.next_element()? {
                    Some(reply) => Ok(Some(reply)),
                    None => Err(de::Error::invalid_length(1, &self)),
                },
                Ok(Some(tag)) => Err(de::Error::invalid_value(
                    Unexpected::Unsigned(tag.into()),
                    &self,
                )),
            }
        }
    }
    if d.is_human_readable() {
        return Option::deserialize(d);
    }
    // Postcard writes an option as a tag byte and then its value, and a tuple as
    // its bare members. Reading the tag alone tells the end from a bad reply.
    d.deserialize_tuple(2, Trailer)
}

/// A string of at most `LIMIT` bytes, checked before it is copied.
fn read_text<'de, D: Deserializer<'de>, const LIMIT: usize>(d: D) -> Result<String, D::Error> {
    struct Text<const LIMIT: usize>;
    impl<const LIMIT: usize> Visitor<'_> for Text<LIMIT> {
        type Value = String;

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            write!(f, "at most {LIMIT} bytes of text")
        }

        fn visit_str<E: de::Error>(self, text: &str) -> Result<String, E> {
            if text.len() > LIMIT {
                return Err(E::invalid_length(text.len(), &self));
            }
            Ok(text.to_owned())
        }
    }
    d.deserialize_str(Text::<LIMIT>)
}

/// [`elnath_core::bounded`] for an optional list.
fn read_some_rows<'de, D, T, const LIMIT: usize>(d: D) -> Result<Option<Vec<T>>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    #[derive(Deserialize)]
    #[serde(bound = "T: Deserialize<'de>")]
    struct Rows<T, const LIMIT: usize>(
        #[serde(deserialize_with = "elnath_core::bounded::<_, _, LIMIT>")] Vec<T>,
    );
    Ok(Option::<Rows<T, LIMIT>>::deserialize(d)?.map(|Rows(rows)| rows))
}

/// [`Inventory`] as it is on the wire, refused past [`INVENTORY_SLOTS`].
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WireInventory {
    #[serde(deserialize_with = "elnath_core::bounded::<_, _, INVENTORY_SLOTS>")]
    items: Vec<Item>,
}

impl WireInventory {
    fn unpack<E: de::Error>(self) -> Result<Inventory, E> {
        let mut inventory = Inventory::default();
        for item in self.items {
            inventory.add(item).map_err(E::custom)?;
        }
        Ok(inventory)
    }
}

fn read_inventory<'de, D: Deserializer<'de>>(d: D) -> Result<Inventory, D::Error> {
    WireInventory::deserialize(d)?.unpack()
}

fn read_some_inventory<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Inventory>, D::Error> {
    Option::<WireInventory>::deserialize(d)?
        .map(WireInventory::unpack)
        .transpose()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct HelpReply {
    pub resident: u16,
    pub line: HelpLine,
}

/// Only the selected reply leaves the server. Witness slots refer to this
/// region's generated profiles, never to an arbitrary name sent over the link.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum HelpLine {
    Favours(u32),
    Offer(elnath_sim::Commission),
    NewsCraft {
        witness: u16,
        maker: usize,
        quality: u8,
    },
    NewsHelp(u16),
    NewsStorm(u16),
    NewsSupplies(u16),
    NewsSpace(u16),
}

/// Maximum serialized postcard wire size in bytes for a steady-state walking
/// [`OwnerTickAck`], including worst-case max field values.
pub const MAX_OWNER_TICK_ACK_BYTES: usize = 24;

/// Dirty-bit flags for [`OwnerLedgerDelta`]. Each bit marks one slow-changing
/// owner field carried on the reliable `Ordered` channel (plus `COMBAT` for
/// reliable terminal stamina/dodge state transitions).
///
/// Note: [`OwnerState`] does not yet carry `OrderBook` market coins (market coin
/// replication is deferred to a later wave per `docs/BACKLOG.md`), so these
/// flags cover every slow-path field present in [`OwnerState`].
pub mod ledger_dirty {
    /// `region` and its `plot_sites`, which are fixed for as long as an owner
    /// stays there.
    pub const REGION: u16 = 1 << 0;
    pub const INVENTORY: u16 = 1 << 1;
    pub const EXPEDITION: u16 = 1 << 2;
    pub const SKILLS: u16 = 1 << 3;
    pub const DISCIPLINES: u16 = 1 << 4;
    pub const BOOSTS: u16 = 1 << 5;
    pub const COMMISSIONS: u16 = 1 << 6;
    pub const MATERIAL: u16 = 1 << 7;
    pub const WORK_TICKS: u16 = 1 << 8;
    pub const MET: u16 = 1 << 9;
    pub const TASK: u16 = 1 << 10;
    pub const REJECTED: u16 = 1 << 11;
    pub const HELP: u16 = 1 << 12;
    /// Reliable terminal stamina/combat transition (e.g., stamina reaching full
    /// or zero, regen delay start/end, dodge start/end, invulnerability window).
    /// Payload rides in `OwnerLedgerDelta::ack`.
    pub const COMBAT: u16 = 1 << 13;
    pub const MASTERY: u16 = 1 << 14;
    pub const BOARD: u16 = 1 << 15;
}

/// Compact `<= 24 B` unreliable per-tick acknowledgement sent during walking
/// and combat instead of re-sending the entire [`OwnerState`].
///
/// Steady-state walking (full stamina, idle dodge, home region, `remaining < 128`,
/// `seq < 128`) packs header + combat into just 4 wire bytes (`tick_le` 2 B +
/// `seq` 1 B + `packed` 1 B), achieving `>= 85%` S->C walking egress reduction.
/// Worst-case max values (`tick = u32::MAX`, `seq = u32::MAX`,
/// `remaining = MAX_HOLD_TICKS`, all combat bits active, max region coordinates
/// `[1_000_000, 50_000, 1_000_000]` airborne at terminal velocity) serialize to
/// `<= 24 B` in postcard (`2 + 5 + 5 + 12 = 24 B`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct OwnerTickAck {
    /// Fixed 2-byte little-endian low 16 bits of the authoritative zone tick
    /// (wrapping monotonic; 32,767-tick half-range = 9.1 min >> 3 s netcode timeout).
    tick_le: [u8; 2],
    /// Last acknowledged submission sequence number (1 B steady-state, 5 B max).
    seq: u32,
    /// Varint-friendly 35-bit packed hold & combat bitfield (1 B when idle at
    /// full stamina with `remaining < 128`, 5 B worst-case):
    /// - bits 0..10: remaining hold ticks (`0..=600`, fits in 10 bits `0..=1023`)
    /// - bits 10..13: 3-bit region crossing epoch (`0..8`)
    /// - bits 13..23: missing stamina `MAX_STAMINA - stamina` (`0` at full stamina!)
    /// - bits 23..29: stamina regen delay ticks (`0..=60`)
    /// - bits 29..35: remaining dodge ticks (`0..=43`), which also tell whether
    ///   the dodge is invulnerable
    packed: u64,
    /// Authoritative capsule state after this tick.
    pub body: elnath_sim::Body,
}

impl OwnerTickAck {
    /// Pack a tick acknowledgement from authoritative simulation state.
    pub fn new(
        tick: u32,
        seq: u32,
        remaining: u16,
        body: elnath_sim::Body,
        stamina: Option<elnath_sim::Stamina>,
        dodge: Option<elnath_sim::Dodge>,
        region_epoch: u8,
    ) -> Self {
        let rem = u64::from(remaining.min(0x3ff));
        let epoch = u64::from(region_epoch & 0x07);
        let stamina_current = stamina
            .map_or(0, |s| s.current())
            .min(elnath_core::MAX_STAMINA);
        let stamina_missing = u64::from(elnath_core::MAX_STAMINA.saturating_sub(stamina_current));
        let stamina_delay = u64::from(stamina.map_or(0, |s| s.regen_delay()).min(0x3f));
        let dodge_remaining = u64::from(dodge.map_or(0, |d| d.remaining_ticks()).min(0x3f));
        let packed = rem
            | (epoch << 10)
            | (stamina_missing << 13)
            | (stamina_delay << 23)
            | (dodge_remaining << 29);
        Self {
            tick_le: (tick as u16).to_le_bytes(),
            seq,
            packed,
            body,
        }
    }

    /// Low 16 bits of the authoritative zone tick (wrapping monotonic).
    pub fn tick(&self) -> u16 {
        u16::from_le_bytes(self.tick_le)
    }

    /// Last acknowledged submission sequence number.
    pub fn seq(&self) -> u32 {
        self.seq
    }

    /// Ticks of that submission still to run (`0..=MAX_HOLD_TICKS`).
    pub fn remaining(&self) -> u16 {
        (self.packed & 0x3ff) as u16
    }

    /// Packed 25-bit combat + region-epoch word for change comparison.
    pub fn combat_bits(&self) -> u32 {
        ((self.packed >> 10) & 0x01ff_ffff) as u32
    }

    /// Current stamina points (`0..=600`).
    pub fn stamina(&self) -> u16 {
        let missing = ((self.packed >> 13) & 0x3ff) as u16;
        elnath_core::MAX_STAMINA.saturating_sub(missing)
    }

    /// Remaining stamina regen delay ticks (`0..=60`).
    pub fn stamina_regen_delay(&self) -> u8 {
        ((self.packed >> 23) & 0x3f) as u8
    }

    /// Remaining ticks until the actor may dodge or act again (`0` when idle).
    pub fn dodge_remaining_ticks(&self) -> u8 {
        ((self.packed >> 29) & 0x3f) as u8
    }

    /// True while the actor is inside the dodge invulnerability window.
    pub fn dodge_invulnerable(&self) -> bool {
        elnath_sim::Dodge::invulnerable_with(self.dodge_remaining_ticks()) > 0
    }

    /// 3-bit wrapping region crossing epoch (`0..8`).
    pub fn region_epoch(&self) -> u8 {
        ((self.packed >> 10) & 0x07) as u8
    }

    /// Apply fast-path locomotion/sequence fields onto a client's cached `OwnerState`
    /// without advancing `Skills::stride_mm` (used after an authoritative `SKILLS`
    /// or `REGION` ledger delta).
    pub fn apply_without_stride(&self, state: &mut OwnerState) {
        state.body = self.body;
        state.seq = self.seq();
        state.remaining = self.remaining();
    }

    /// Apply fast-path locomotion/sequence fields onto a client's cached `OwnerState`
    /// and mirror the deterministic sub-XP walking stride (`Skills::stride_mm`)
    /// without ever granting an unconfirmed Athletics XP point. Authoritative
    /// `Skills` (including exact `stride_mm` across dropped/reordered reversals)
    /// is reconciled via reliable `OwnerLedgerDelta` on movement settlement.
    pub fn apply(&self, state: &mut OwnerState) {
        let from = state.body.position;
        let to = self.body.position;
        // The largest i32 span squared twice overflows i64.
        let dx = u128::from(to.0[0].abs_diff(from.0[0]));
        let dz = u128::from(to.0[2].abs_diff(from.0[2]));
        let covered = u32::try_from((dx * dx + dz * dz).isqrt()).unwrap_or(u32::MAX);
        if covered > 0 {
            let mut next_skills = state.skills;
            next_skills.travel(covered);
            if next_skills.xp(elnath_core::Skill::Athletics)
                == state.skills.xp(elnath_core::Skill::Athletics)
            {
                state.skills = next_skills;
            }
        }
        self.apply_without_stride(state);
    }
}

/// Dirty-bit reliable delta for slow-changing owner ledger fields. Sent on
/// `Ordered` only when at least one non-locomotion field (or a terminal
/// stamina/combat transition) changes.
///
/// Covers every field present in [`OwnerState`]; `OrderBook` market coins are
/// not yet part of [`OwnerState`] (deferred to a later wave per `docs/BACKLOG.md`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OwnerLedgerDelta {
    /// Bitmask of `ledger_dirty::*` fields populated in this delta.
    pub dirty: u16,
    /// Co-located tick acknowledgement so body/seq reconcile atomically with ledger changes.
    pub ack: OwnerTickAck,
    pub region: Option<Option<RegionId>>,
    #[serde(deserialize_with = "read_some_inventory")]
    pub inventory: Option<Inventory>,
    pub expedition: Option<Option<elnath_sim::ExpeditionPack>>,
    pub skills: Option<Skills>,
    pub disciplines: Option<Disciplines>,
    pub boosts: Option<elnath_sim::Boosts>,
    #[serde(deserialize_with = "read_some_rows::<_, _, MAX_WIRE_RESIDENTS>")]
    pub commissions: Option<Vec<Option<elnath_sim::Commission>>>,
    pub material: Option<ItemKind>,
    pub work_ticks: Option<[u16; 2]>,
    #[serde(deserialize_with = "read_some_rows::<_, _, MAX_WIRE_RESIDENTS>")]
    pub met: Option<Vec<u16>>,
    pub task: Option<Option<(Task, u16)>>,
    pub rejected: Option<Option<Rejection>>,
    pub help: Option<Option<HelpReply>>,
    pub mastery: Option<OwnerMastery>,
    pub board: Option<RegionBoard>,
    /// Sent with `region`, and neither applies without the other. A list longer
    /// than [`MAX_REGION_PLOTS`] fails to decode.
    #[serde(deserialize_with = "read_some_rows::<_, _, MAX_REGION_PLOTS>")]
    pub plot_sites: Option<Vec<PlotSiteView>>,
}

impl OwnerLedgerDelta {
    /// Apply all dirty slow-path fields onto a client's cached `OwnerState`.
    pub fn apply_ledger(&self, state: &mut OwnerState) {
        use ledger_dirty::*;
        if (self.dirty & REGION) != 0
            && let (Some(region), Some(plot_sites)) = (self.region, &self.plot_sites)
        {
            state.region = region;
            state.plot_sites.clone_from(plot_sites);
        }
        if (self.dirty & INVENTORY) != 0
            && let Some(inventory) = &self.inventory
        {
            state.inventory.clone_from(inventory);
        }
        if (self.dirty & EXPEDITION) != 0
            && let Some(expedition) = self.expedition
        {
            state.expedition = expedition;
        }
        if (self.dirty & SKILLS) != 0
            && let Some(skills) = self.skills
        {
            state.skills = skills;
        }
        if (self.dirty & DISCIPLINES) != 0
            && let Some(disciplines) = &self.disciplines
        {
            state.disciplines.clone_from(disciplines);
        }
        if (self.dirty & BOOSTS) != 0
            && let Some(boosts) = self.boosts
        {
            state.boosts = boosts;
        }
        if (self.dirty & COMMISSIONS) != 0
            && let Some(commissions) = &self.commissions
        {
            state.commissions.clone_from(commissions);
        }
        if (self.dirty & MATERIAL) != 0
            && let Some(material) = self.material
        {
            state.material = material;
        }
        if (self.dirty & WORK_TICKS) != 0
            && let Some(work_ticks) = self.work_ticks
        {
            state.work_ticks = work_ticks;
        }
        if (self.dirty & MET) != 0
            && let Some(met) = &self.met
        {
            state.met.clone_from(met);
        }
        if (self.dirty & TASK) != 0
            && let Some(task) = self.task
        {
            state.task = task;
        }
        if (self.dirty & REJECTED) != 0
            && let Some(rejected) = &self.rejected
        {
            state.rejected.clone_from(rejected);
        }
        if (self.dirty & HELP) != 0
            && let Some(help) = self.help
        {
            state.help = help;
        }
        if (self.dirty & MASTERY) != 0
            && let Some(mastery) = &self.mastery
        {
            state.mastery.clone_from(mastery);
        }
        if (self.dirty & BOARD) != 0
            && let Some(board) = &self.board
        {
            state.board.clone_from(board);
        }
    }
}

/// Intents and owner ledger state: reliable and ordered.
struct Ordered;

/// High-frequency locomotion/combat tick acks: sequenced and unreliable.
struct UnreliableTick;

/// Registered identically on both sides. Lightyear's `ProtocolCheckPlugin`
/// hashes the exact channel, component, and message sets on connect, so
/// `PROTOCOL_ID` (Version 15) cleanly separates builds with [`ActorAction`],
/// harvest pressure and plot sites from Protocol 14.
fn protocol(app: &mut App) {
    app.component::<Who>().replicate();
    app.component::<Pose>().replicate();
    app.component::<ActorAction>().replicate();
    app.component::<ZoneStamp>().replicate();
    app.add_channel::<Ordered>(ChannelSettings {
        mode: ChannelMode::OrderedReliable(ReliableSettings::default()),
        ..Default::default()
    })
    .add_direction(NetworkDirection::Bidirectional);
    app.add_channel::<UnreliableTick>(ChannelSettings {
        mode: ChannelMode::SequencedUnreliable,
        ..Default::default()
    })
    .add_direction(NetworkDirection::ServerToClient);
    app.register_message::<Submit>()
        .add_direction(NetworkDirection::ClientToServer);
    app.register_message::<OwnerState>()
        .add_direction(NetworkDirection::ServerToClient);
    app.register_message::<OwnerTickAck>()
        .add_direction(NetworkDirection::ServerToClient);
    app.register_message::<OwnerLedgerDelta>()
        .add_direction(NetworkDirection::ServerToClient);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extreme_cells_are_never_neighbours() {
        assert!(!in_interest([i32::MIN, 0], [i32::MAX, 0]));
        assert!(!in_interest([0, 0], [0, i32::MIN]));
    }

    #[test]
    fn interest_is_the_cell_and_its_eight_neighbours() {
        assert_eq!(cell(PositionMm([7_999, 900, 8_000])), [0, 1]);
        // Cells west and north of the origin floor, not truncate.
        assert_eq!(cell(PositionMm([-1, 0, -8_001])), [-1, -2]);
        assert!(in_interest([1, 1], [2, 0]));
        assert!(!in_interest([1, 1], [3, 1]));
        assert!(!in_interest([1, 1], [1, -1]));
    }

    #[test]
    fn owner_tick_ack_across_the_whole_i32_range_does_not_panic() {
        let body = |x: i32, z: i32| -> elnath_sim::Body {
            serde_json::from_value(serde_json::json!({
                "position": [x, 0, z], "vertical_qmm": 0, "grounded": true,
            }))
            .unwrap()
        };
        let mut owner = owner_state(body(i32::MAX, i32::MAX));
        for (x, z) in [
            (i32::MIN, i32::MIN),
            (i32::MAX, i32::MIN),
            (0, 0),
            (i32::MIN, i32::MIN),
        ] {
            let before = owner.skills;
            let ack = OwnerTickAck::new(1, 1, 0, body(x, z), None, None, 0);
            ack.apply(&mut owner);
            assert_eq!(owner.body, ack.body);
            // Such a jump would grant experience, which only the server may do.
            assert_eq!(owner.skills, before);
        }
        // An ordinary step still advances the stride.
        let before = owner.skills;
        let ack = OwnerTickAck::new(2, 1, 0, body(i32::MIN + 3, i32::MIN + 4), None, None, 0);
        ack.apply(&mut owner);
        let mut walked = before;
        walked.travel(5);
        assert_eq!(owner.skills, walked);
        assert_ne!(owner.skills, before);
    }

    fn owner_state(body: elnath_sim::Body) -> OwnerState {
        OwnerState {
            slot: 0,
            body,
            seq: 0,
            remaining: 0,
            region: None,
            inventory: Default::default(),
            expedition: None,
            skills: Default::default(),
            disciplines: Default::default(),
            boosts: Default::default(),
            commissions: vec![],
            material: ItemKind::Clay,
            work_ticks: [60, 120],
            met: vec![],
            task: None,
            rejected: None,
            mastery: Default::default(),
            board: Default::default(),
            world_id: Default::default(),
            world_generation: 0,
            plot_sites: vec![],
            help: None,
        }
    }

    #[test]
    fn owner_tick_ack_worst_case_max_values_fit_within_24_bytes() {
        use bevy_replicon::postcard;
        // Build a worst-case airborne Body at max region coordinates (1,000,000 mm)
        // and max terminal vertical velocity (-1600 qmm/tick) via JSON round-trip.
        let worst_body: elnath_sim::Body = serde_json::from_str(
            r#"{"position":[1000000,50000,1000000],"vertical_qmm":-1600,"grounded":false}"#,
        )
        .unwrap();
        let walking_body: elnath_sim::Body = serde_json::from_str(
            r#"{"position":[10000,850,10000],"vertical_qmm":0,"grounded":true}"#,
        )
        .unwrap();
        let mut stamina = elnath_sim::Stamina::default();
        stamina.spend(180).unwrap();
        let mut atlas = elnath_sim::Atlas::new(42, 1, elnath_worldgen::generate).unwrap();
        atlas.step(&[RegionIntent::Dodge([1, 0])]).unwrap();
        let dodge = atlas.region([0, 0]).unwrap().dodge(0);

        for (label, body) in [("walking", walking_body), ("worst_airborne", worst_body)] {
            let ack = OwnerTickAck::new(
                u32::MAX,
                u32::MAX,
                MAX_HOLD_TICKS,
                body,
                Some(stamina),
                dodge,
                7,
            );
            let mut buf = [0u8; 64];
            let bytes = postcard::to_slice(&ack, &mut buf).unwrap();
            assert!(
                bytes.len() <= MAX_OWNER_TICK_ACK_BYTES,
                "{label}: OwnerTickAck serialized to {} B (> {MAX_OWNER_TICK_ACK_BYTES} B)",
                bytes.len()
            );
            let decoded: OwnerTickAck = postcard::from_bytes(bytes).unwrap();
            assert_eq!(decoded, ack);
            assert_eq!(decoded.tick(), u16::MAX);
            assert_eq!(decoded.seq(), u32::MAX);
            assert_eq!(decoded.remaining(), MAX_HOLD_TICKS);
            assert_eq!(decoded.stamina(), stamina.current());
            assert_eq!(decoded.stamina_regen_delay(), stamina.regen_delay());
            assert_eq!(decoded.region_epoch(), 7);
        }
    }

    #[test]
    fn what_protocol_15_added_stays_small() {
        use bevy_replicon::postcard;
        use elnath_sim::ecology::{CAPACITY_BP, HarvestPressure};
        use elnath_sim::{ActionContact, ActionKind};

        fn size<T: Serialize>(value: &T) -> usize {
            let mut buf = [0u8; 64];
            postcard::to_slice(value, &mut buf).unwrap().len()
        }
        let pressure = |bp| HarvestPressure {
            flora_bp: bp,
            prey_bp: bp,
            predator_bp: bp,
        };
        assert_eq!(size(&pressure(0)), 3);
        assert_eq!(size(&pressure(CAPACITY_BP)), 6);

        // Sites on the far corner, with every cell of the region upstream.
        let region = elnath_worldgen::generate(RegionId {
            seed: 42,
            x: 0,
            z: 0,
        })
        .unwrap()
        .region;
        let far = (i32::from(region.side) - 1) * region.spacing_mm as i32;
        let site = PlotSiteView {
            xz_mm: [far; 2],
            flow: region.heights_mm.len() as u32,
        };
        let sites = vec![site; MAX_REGION_PLOTS];
        assert_eq!(size(&sites), 33);

        let action = ActorAction {
            kind: ActionKind::GuardBroken,
            seq: u8::MAX,
            contact: ActionContact::Struck,
            contacts: u8::MAX,
        };
        assert_eq!(size(&action), 4);
    }

    #[test]
    fn the_ack_carries_every_tick_of_a_dodge_and_its_regen_delay() {
        let mut atlas = elnath_sim::Atlas::new(42, 1, elnath_worldgen::generate).unwrap();
        atlas.step(&[RegionIntent::Dodge([1, 0])]).unwrap();
        let (mut busy, mut protected, mut longest) = (0, 0, 0);
        let mut previous = None;
        loop {
            let sim = atlas.region([0, 0]).unwrap();
            let (body, stamina, dodge) = (sim.actor_body(0), sim.stamina(0), sim.dodge(0));
            let ack = OwnerTickAck::new(1, 1, 0, body.unwrap(), stamina, dodge, 7);
            let left = dodge.map_or(0, |dodge| dodge.remaining_ticks());
            let safe = dodge.is_some_and(|dodge| dodge.invulnerable_ticks() > 0);
            let delay = stamina.unwrap().regen_delay();
            assert_eq!(ack.dodge_remaining_ticks(), left);
            assert_eq!(ack.dodge_invulnerable(), safe, "{left} left");
            assert_eq!(ack.stamina_regen_delay(), delay);
            assert_eq!((ack.region_epoch(), ack.remaining()), (7, 0));
            // Every step of either count reads as a change.
            let bits = (delay > 0).then(|| ack.combat_bits());
            assert!(bits.is_none() || bits != previous);
            previous = bits;
            longest = longest.max(delay);
            busy += u8::from(dodge.is_some());
            protected += u8::from(safe);
            if delay == 0 {
                break;
            }
            atlas.step(&[RegionIntent::Move([0; 3])]).unwrap();
        }
        assert_eq!((busy, protected), (43, 12));
        assert_eq!(longest, 60);
    }

    #[test]
    fn a_body_keeps_its_coyote_ticks_on_the_wire_in_one_footing_byte() {
        use bevy_replicon::postcard;
        let body = |footing: &str| -> elnath_sim::Body {
            serde_json::from_str(&format!(
                r#"{{"position":[1,2,3],"vertical_qmm":0,{footing}}}"#
            ))
            .unwrap()
        };
        let mut buf = [0u8; 16];
        for (footing, byte) in [
            (r#""grounded":false"#, 0),
            (r#""grounded":true"#, 1),
            (r#""grounded":false,"coyote_ticks":1"#, 2),
            (r#""grounded":false,"coyote_ticks":6"#, 7),
        ] {
            let body = body(footing);
            let bytes = postcard::to_slice(&body, &mut buf).unwrap();
            assert_eq!(bytes.last(), Some(&byte), "{footing}");
            assert_eq!(
                postcard::from_bytes::<elnath_sim::Body>(bytes).unwrap(),
                body
            );
            *bytes.last_mut().unwrap() = 8;
            assert!(postcard::from_bytes::<elnath_sim::Body>(bytes).is_err());
        }
    }

    /// Whether `value` decodes again from its postcard bytes.
    fn survives<T>(value: &T) -> bool
    where
        T: Serialize + serde::de::DeserializeOwned + PartialEq + std::fmt::Debug,
    {
        use bevy_replicon::postcard;
        let mut buf = [0u8; 8192];
        let bytes = postcard::to_slice(value, &mut buf).unwrap();
        match postcard::from_bytes::<T>(bytes) {
            Ok(decoded) => {
                assert_eq!(&decoded, value);
                true
            }
            Err(_) => false,
        }
    }

    fn still_owner() -> OwnerState {
        let body = serde_json::json!({
            "position": [0, 0, 0], "vertical_qmm": 0, "grounded": true,
        });
        owner_state(serde_json::from_value(body).unwrap())
    }

    fn empty_delta() -> OwnerLedgerDelta {
        OwnerLedgerDelta {
            dirty: 0,
            ack: OwnerTickAck::new(1, 1, 0, still_owner().body, None, None, 0),
            region: None,
            inventory: None,
            expedition: None,
            skills: None,
            disciplines: None,
            boosts: None,
            commissions: None,
            material: None,
            work_ticks: None,
            met: None,
            task: None,
            rejected: None,
            help: None,
            mastery: None,
            board: None,
            plot_sites: None,
        }
    }

    #[test]
    fn text_past_its_limit_in_bytes_is_refused() {
        let atlas = elnath_sim::Atlas::new(42, 1, elnath_worldgen::generate).unwrap();
        let stamp = |digest: String| ZoneStamp {
            bridge: atlas.bridge(),
            tick: 1,
            digest,
            rules_digest: elnath_core::builtin_rules_digest(),
            world_id: Default::default(),
            world_generation: 0,
        };
        assert!(survives(&stamp(String::new())));
        assert!(survives(&stamp("f".repeat(MAX_ZONE_DIGEST_BYTES))));
        assert!(!survives(&stamp("f".repeat(MAX_ZONE_DIGEST_BYTES + 1))));

        let rejection = |reason: String| Rejection {
            seq: 1,
            tick: 1,
            reason,
        };
        // Two bytes a letter: the limit counts bytes, not characters.
        let full = "é".repeat(MAX_REJECTION_REASON_BYTES / 2);
        let long = format!("{full}!");
        for (reason, fits) in [(full, true), (long, false)] {
            assert_eq!(survives(&rejection(reason.clone())), fits);
            let mut owner = still_owner();
            owner.rejected = Some(rejection(reason.clone()));
            assert_eq!(survives(&owner), fits);
            let mut delta = empty_delta();
            delta.rejected = Some(Some(rejection(reason)));
            assert_eq!(survives(&delta), fits);
        }
    }

    #[test]
    fn more_residents_than_a_region_can_have_are_refused() {
        for (count, fits) in [(MAX_WIRE_RESIDENTS, true), (MAX_WIRE_RESIDENTS + 1, false)] {
            let (met, orders) = (vec![u16::MAX; count], vec![None; count]);
            let mut owner = still_owner();
            owner.met = met.clone();
            assert_eq!(survives(&owner), fits, "met {count}");
            let mut owner = still_owner();
            owner.commissions = orders.clone();
            assert_eq!(survives(&owner), fits, "commissions {count}");
            let mut delta = empty_delta();
            delta.met = Some(met);
            assert_eq!(survives(&delta), fits, "met {count}");
            let mut delta = empty_delta();
            delta.commissions = Some(orders);
            assert_eq!(survives(&delta), fits, "commissions {count}");
        }
    }

    #[test]
    fn a_bag_with_more_items_than_slots_is_refused() {
        let item = serde_json::to_value(Item::raw_with_purity(ItemKind::Ore, 77)).unwrap();
        for (count, fits) in [(INVENTORY_SLOTS, true), (INVENTORY_SLOTS + 1, false)] {
            // `Inventory::add` stops at the limit. Its own decoder does not.
            let bag = serde_json::json!({ "items": vec![item.clone(); count] });
            let bag: Inventory = serde_json::from_value(bag).unwrap();
            assert_eq!(bag.items().len(), count);
            let mut owner = still_owner();
            owner.inventory = bag.clone();
            assert_eq!(survives(&owner), fits, "{count}");
            let mut delta = empty_delta();
            delta.inventory = Some(bag);
            assert_eq!(survives(&delta), fits, "{count}");
        }
    }

    #[test]
    fn only_a_missing_help_trailer_reads_as_none() {
        use bevy_replicon::postcard::{from_bytes, to_slice};
        let mut owner = still_owner();
        let mut buf = [0u8; 1024];
        let prefix = to_slice(&owner, &mut buf).unwrap().to_vec();
        assert_eq!(from_bytes::<OwnerState>(&prefix).unwrap(), owner);
        let with = |tail: &[u8]| from_bytes::<OwnerState>(&[&prefix[..], tail].concat());
        assert_eq!(with(&[0]).unwrap(), owner);
        // An option tag that is neither, and a reply of an unknown line.
        assert!(with(&[2]).is_err());
        assert!(with(&[1, 2, 0x7f]).is_err());

        owner.help = Some(HelpReply {
            resident: 300,
            line: HelpLine::NewsHelp(1),
        });
        let whole = to_slice(&owner, &mut buf).unwrap();
        assert_eq!(from_bytes::<OwnerState>(whole).unwrap(), owner);
        for end in prefix.len() + 1..whole.len() {
            assert!(from_bytes::<OwnerState>(&whole[..end]).is_err(), "{end}");
        }

        // JSON names its fields, so it takes the ordinary path.
        for help in [owner.help, None] {
            owner.help = help;
            let json = serde_json::to_string(&owner).unwrap();
            assert_eq!(serde_json::from_str::<OwnerState>(&json).unwrap(), owner);
        }
    }
}
