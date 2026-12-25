//! One authoritative zone over Lightyear netcode. The server owns the only
//! `Atlas` and steps it at 60 Hz. Clients submit `RegionIntent`s and read
//! back replicated poses, filtered by area-of-interest cell.
mod client;
mod login;
mod login_service;
mod metrics;
mod movement;
mod persistence;
mod revocations;
mod server;
mod token;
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
pub use metrics::ServerMetrics;
pub use movement::{Prediction, RemotePoses};
pub use persistence::{
    ZoneSave, commit_worker, enable_saves, enable_zone_saves, load_atlas, load_zone, open_pg_world,
    pg_store, repair_commits::CommitStats, tx_store,
};

pub use client::{Owner, ZoneView, client, join_local, join_udp, leave, resend, submit};
pub use revocations::{enable_revocation_reload, load_revocations, update_revocations};
pub use server::{
    Closure, Frames, MAX_RECORDED_FRAMES, OPEN_SEAT_HOLD_TICKS, ZoneServer, commit_repairs,
    prefetch_regions, replay, server,
};
pub use token::{
    DEFAULT_TOKEN_TTL_SECS, HANDSHAKE_RULES_DIGEST_BYTES, ISSUE_SKEW_SECS, LOOPBACK_SEAT_KEY,
    MAX_ACCEPTED_SEAT_KEYS, MAX_REVOCATION_ENTRIES, NETCODE_TOKEN_EXPIRE_SECS, Refusal,
    RevocationList, SEAT_TOKEN_BYTES, SeatKey, SeatKeyRing, SeatToken, credentials,
    credentials_with_rules, loopback_token, parse_seat_key, unix_now,
};

use bevy_app::App;
use bevy_ecs::component::Component;
use elnath_core::{
    Disciplines, Inventory, ItemKind, PositionMm, RegionId, RulesDigest, Skills, TICKS_PER_SECOND,
};
use elnath_sim::{RegionIntent, Task};
use lightyear::prelude::*;
use serde::{Deserialize, Serialize};
use std::time::Duration;

pub use lightyear::netcode::{ConnectToken, Key};
pub use lightyear::prelude::{Authentication, PeerId};

/// One authoritative simulation tick. Both sides run Lightyear on this step.
pub const TICK: Duration = Duration::from_nanos(1_000_000_000 / TICKS_PER_SECOND as u64);
/// Version 10 freezes the Gate 0B contract: carries the 32-byte BLAKE3
/// `rules_digest` in the netcode handshake user data and `ZoneStamp`, refuses
/// mismatched digests before seating, adds `disciplines` to `OwnerState`,
/// adds `purity` and optional `craft_stamp` to `Item`, adds the six frozen
/// one-shot `RegionIntent` variants, and clamps every one-shot submission to
/// one tick per sequence. The 66-byte `SeatToken` layout is unchanged, and
/// tokens bind to this protocol.
/// Version 9 paid for a market piece with three slots instead of one.
/// Version 8 numbered submissions per seat instead of per link.
pub const PROTOCOL_ID: u64 = 0x454C_4E41_5448_000A;

// Submission numbers wrap. Half the range is ambiguous and never newer.
fn newer(seq: u32, previous: u32) -> bool {
    matches!(seq.wrapping_sub(previous), 1..=0x7fff_ffff)
}

/// Public fixture for local development only. Never use for public servers.
pub const LOOPBACK_KEY: Key = [0; 32];
/// Side of one area-of-interest cell.
pub const AOI_CELL_MM: i32 = 8_000;
/// A client sees its own cell and this many cells around it.
pub const AOI_RADIUS_CELLS: i32 = 1;
/// Longest hold one submission may ask for. A silent client stops after it.
pub const MAX_HOLD_TICKS: u16 = 10 * TICKS_PER_SECOND as u16;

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

/// Which body a replicated entity is: a player slot or a resident index.
#[derive(
    Component, Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
pub enum Who {
    Actor(u16),
    Resident(u16),
}

/// Local position and region after the stamped tick.
#[derive(Component, Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pose(pub PositionMm, pub elnath_sim::RegionCoord);

/// The server's tick, rules digest, and BLAKE3 digest of its whole simulation after that tick.
#[derive(Component, Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ZoneStamp {
    /// The same public board for every admitted seat, even outside pose AOI.
    pub bridge: elnath_sim::BridgeState,
    pub tick: u64,
    pub digest: String,
    /// Canonical BLAKE3 digest of the zone's active rules registry.
    pub rules_digest: RulesDigest,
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
    pub inventory: Inventory,
    /// Only participants have an expedition pack.
    pub expedition: Option<elnath_sim::ExpeditionPack>,
    pub skills: Skills,
    /// Bounded per-character discipline XP map (always serialized in binary).
    pub disciplines: Disciplines,
    pub boosts: elnath_sim::Boosts,
    /// Public orders in resident slot order. None once filled today.
    pub commissions: Vec<Option<elnath_sim::Commission>>,
    pub material: ItemKind,
    /// Gather and craft durations in server ticks.
    pub work_ticks: [u16; 2],
    pub met: Vec<u16>,
    pub task: Option<(Task, u16)>,
    pub rejected: Option<Rejection>,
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

// Fail closed on absent or unreadable optional presentation data. Errors
// decoding any field in the authoritative prefix still reject the message.
fn read_help<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<HelpReply>, D::Error> {
    Ok(Option::deserialize(d).unwrap_or(None))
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

/// Intents and owner state: reliable and ordered.
struct Ordered;

/// Registered identically on both sides. Lightyear hashes the order.
fn protocol(app: &mut App) {
    app.component::<Who>().replicate();
    app.component::<Pose>().replicate();
    app.component::<ZoneStamp>().replicate();
    app.add_channel::<Ordered>(ChannelSettings {
        mode: ChannelMode::OrderedReliable(ReliableSettings::default()),
        ..Default::default()
    })
    .add_direction(NetworkDirection::Bidirectional);
    app.register_message::<Submit>()
        .add_direction(NetworkDirection::ClientToServer);
    app.register_message::<OwnerState>()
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
}
