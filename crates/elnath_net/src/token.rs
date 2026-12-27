//! Issued seat tokens. An issuer holding the zone's seat key signs which seat
//! one netcode client id may take, for how long and on which protocol. The
//! token rides in the netcode connect token's user data. The zone seats a
//! link only after verification and revocation checks pass.
//!
//! The MAC is BLAKE3 in keyed mode over a domain tag and the 34 field bytes.
//! Wall-clock time is read only to admit a link, never by the simulation.
use crate::{PROTOCOL_ID, WORLD_ID_BYTES, WorldFence, WorldInstanceId};
use elnath_core::{RulesDigest, ZERO_RULES_DIGEST, builtin_rules_digest};
use lightyear::netcode::{ConnectToken, Key, USER_DATA_BYTES};
use lightyear::prelude::Authentication;
use std::collections::{HashMap, hash_map::Entry};
use std::fmt::Write;
use std::hash::Hash;
use std::net::SocketAddr;
use std::time::{SystemTime, UNIX_EPOCH};

/// The secret a zone checks seat tokens against. Separate from the netcode key.
pub type SeatKey = [u8; 32];
/// Public fixture for local development only. Anyone can mint any seat with it.
pub const LOOPBACK_SEAT_KEY: SeatKey = *b"elnath loopback seat key fixture";
/// Encoded size: protocol, seat, client id, issue and expiry times, then the MAC.
pub const SEAT_TOKEN_BYTES: usize = FIELD_BYTES + MAC_BYTES;
/// Canonical BLAKE3 rules digest carried beside the seat token in the netcode user data.
pub const HANDSHAKE_RULES_DIGEST_BYTES: usize = 32;
// User data layout: seat token, rules digest, expected world ID, minimum world
// generation (little endian), then zeros.
const RULES_END: usize = SEAT_TOKEN_BYTES + HANDSHAKE_RULES_DIGEST_BYTES;
const WORLD_ID_END: usize = RULES_END + WORLD_ID_BYTES;
const HANDSHAKE_USER_DATA_BYTES: usize = WORLD_ID_END + size_of::<u64>();
/// Lifetime of tokens issued by the development helpers.
pub const DEFAULT_TOKEN_TTL_SECS: u64 = 24 * 60 * 60;
/// Tolerated issuer clock lead over the zone's clock.
pub const ISSUE_SKEW_SECS: u64 = 60;
/// Netcode handshake token lifetime, matching Lightyear's client default.
pub const NETCODE_TOKEN_EXPIRE_SECS: i32 = 30;
/// Netcode silence timeout, matching Lightyear's client default.
const NETCODE_TIMEOUT_SECS: i32 = 3;

const FIELD_BYTES: usize = 8 + 2 + 8 + 8 + 8;
const MAC_BYTES: usize = 32;
const DOMAIN: &[u8] = b"elnath seat token v1";
/// Encodes `seat: None`. Zones hold at most 256 seats, so no real seat uses it.
const OPEN_SEAT: u16 = u16::MAX;

/// Why the zone refused to seat a link. The link stays connected but gets no
/// seat, body, replication or owner state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Refusal {
    /// The connect token carried no seat token.
    Missing,
    /// Wrong length, trailing bytes or bad hex.
    Malformed,
    /// The MAC does not match: tampered, or signed with another seat key.
    Forged,
    WrongProtocol,
    /// Client rules digest does not match the zone's authoritative rules registry.
    RulesDigestMismatch,
    /// The client expects another persistent world.
    WrongWorld,
    /// The zone's world is older than the client accepts, such as a restored backup.
    StaleWorld,
    /// Signed for another netcode client id.
    WrongClient,
    NotYetValid,
    Expired,
    Revoked,
    /// The named seat does not exist in this zone.
    NoSuchSeat,
    /// Another connected link holds the named seat.
    SeatTaken,
    /// An open token found no unclaimed seat.
    ZoneFull,
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Missing => "no seat token",
            Self::Malformed => "malformed seat token",
            Self::Forged => "seat token signature does not match this zone's seat key",
            Self::WrongProtocol => "seat token issued for another protocol",
            Self::RulesDigestMismatch => "rules digest does not match this zone",
            Self::WrongWorld => "zone serves another world than the client expects",
            Self::StaleWorld => "zone's world is older than the client accepts",
            Self::WrongClient => "seat token issued to another client id",
            Self::NotYetValid => "seat token issued in the future",
            Self::Expired => "seat token expired",
            Self::Revoked => "seat token revoked",
            Self::NoSuchSeat => "no such seat in this zone",
            Self::SeatTaken => "seat held by another connected client",
            Self::ZoneFull => "no unclaimed seat",
        })
    }
}

impl std::error::Error for Refusal {}

/// A signed claim on one seat (or on any unclaimed seat) for one client id.
/// `Debug` leaves out the signature, because with it the token is a credential.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct SeatToken {
    pub protocol: u64,
    /// `None` asks the zone for the first seat no peer has held since startup.
    pub seat: Option<u16>,
    pub client_id: u64,
    /// Unix seconds.
    pub issued_at: u64,
    /// Unix seconds. The token admits links strictly before this time.
    pub expires_at: u64,
    mac: [u8; MAC_BYTES],
}

impl std::fmt::Debug for SeatToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SeatToken")
            .field("protocol", &self.protocol)
            .field("seat", &self.seat)
            .field("client_id", &self.client_id)
            .field("issued_at", &self.issued_at)
            .field("expires_at", &self.expires_at)
            .finish_non_exhaustive()
    }
}

impl SeatToken {
    /// Sign a token for this build's protocol. `seat` must be below 65535.
    pub fn issue(
        key: &SeatKey,
        seat: Option<u16>,
        client_id: u64,
        issued_at: u64,
        ttl_secs: u64,
    ) -> Result<Self, &'static str> {
        if seat == Some(OPEN_SEAT) {
            return Err("seat 65535 is reserved for open tokens");
        }
        if ttl_secs == 0 {
            return Err("token lifetime must be at least one second");
        }
        Ok(Self::sign(
            key,
            PROTOCOL_ID,
            seat,
            client_id,
            issued_at,
            issued_at.saturating_add(ttl_secs),
        ))
    }

    fn sign(
        key: &SeatKey,
        protocol: u64,
        seat: Option<u16>,
        client_id: u64,
        issued_at: u64,
        expires_at: u64,
    ) -> Self {
        let mut token = Self {
            protocol,
            seat,
            client_id,
            issued_at,
            expires_at,
            mac: [0; MAC_BYTES],
        };
        token.mac = *mac(key, &token.fields()).as_bytes();
        token
    }

    fn fields(&self) -> [u8; FIELD_BYTES] {
        let mut out = [0; FIELD_BYTES];
        out[..8].copy_from_slice(&self.protocol.to_le_bytes());
        out[8..10].copy_from_slice(&self.seat.unwrap_or(OPEN_SEAT).to_le_bytes());
        out[10..18].copy_from_slice(&self.client_id.to_le_bytes());
        out[18..26].copy_from_slice(&self.issued_at.to_le_bytes());
        out[26..34].copy_from_slice(&self.expires_at.to_le_bytes());
        out
    }

    /// Digest of the entire wire token. Revocation records need no bearer credential.
    pub fn fingerprint(&self) -> [u8; 32] {
        *blake3::hash(&self.to_bytes()).as_bytes()
    }

    /// Check the signature first, then protocol, client id and validity window.
    pub fn verify(&self, key: &SeatKey, client_id: u64, now: u64) -> Result<(), Refusal> {
        self.verify_keys(std::iter::once(key), client_id, now)
    }

    fn verify_keys<'a>(
        &self,
        keys: impl Iterator<Item = &'a SeatKey>,
        client_id: u64,
        now: u64,
    ) -> Result<(), Refusal> {
        let fields = self.fields();
        let signature = blake3::Hash::from(self.mac);
        // Hash equality is constant time. Check every key even after a match.
        let mut valid = false;
        for key in keys {
            valid |= mac(key, &fields) == signature;
        }
        if !valid {
            return Err(Refusal::Forged);
        }
        if self.protocol != PROTOCOL_ID {
            return Err(Refusal::WrongProtocol);
        }
        if self.client_id != client_id {
            return Err(Refusal::WrongClient);
        }
        if self.issued_at > now.saturating_add(ISSUE_SKEW_SECS) {
            return Err(Refusal::NotYetValid);
        }
        if now >= self.expires_at {
            return Err(Refusal::Expired);
        }
        Ok(())
    }

    pub fn to_bytes(&self) -> [u8; SEAT_TOKEN_BYTES] {
        let mut out = [0; SEAT_TOKEN_BYTES];
        out[..FIELD_BYTES].copy_from_slice(&self.fields());
        out[FIELD_BYTES..].copy_from_slice(&self.mac);
        out
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self, Refusal> {
        if bytes.len() != SEAT_TOKEN_BYTES {
            return Err(Refusal::Malformed);
        }
        let u64_at = |i: usize| u64::from_le_bytes(bytes[i..i + 8].try_into().unwrap());
        let seat = u16::from_le_bytes([bytes[8], bytes[9]]);
        Ok(Self {
            protocol: u64_at(0),
            seat: (seat != OPEN_SEAT).then_some(seat),
            client_id: u64_at(10),
            issued_at: u64_at(18),
            expires_at: u64_at(26),
            mac: bytes[FIELD_BYTES..].try_into().unwrap(),
        })
    }

    /// Lowercase hex for `--token`.
    pub fn to_hex(&self) -> String {
        hex(&self.to_bytes())
    }

    pub fn from_hex(text: &str) -> Result<Self, Refusal> {
        let mut bytes = [0; SEAT_TOKEN_BYTES];
        if !unhex_into(text.trim(), &mut bytes) {
            return Err(Refusal::Malformed);
        }
        Self::from_bytes(&bytes)
    }

    /// Netcode user data: the 66-byte seat token, the built-in 32-byte rules
    /// digest and no world expectation.
    pub fn user_data(&self) -> [u8; USER_DATA_BYTES] {
        self.user_data_with_rules(builtin_rules_digest())
    }

    /// Netcode user data carrying an explicit 32-byte `rules_digest` beside the seat token.
    pub fn user_data_with_rules(&self, rules_digest: RulesDigest) -> [u8; USER_DATA_BYTES] {
        self.user_data_with_fence(rules_digest, WorldFence::default())
    }

    /// Netcode user data that also names the world the client expects.
    pub fn user_data_with_fence(
        &self,
        rules_digest: RulesDigest,
        fence: WorldFence,
    ) -> [u8; USER_DATA_BYTES] {
        let mut out = [0; USER_DATA_BYTES];
        out[..SEAT_TOKEN_BYTES].copy_from_slice(&self.to_bytes());
        out[SEAT_TOKEN_BYTES..RULES_END].copy_from_slice(&rules_digest);
        out[RULES_END..WORLD_ID_END].copy_from_slice(&fence.world_id.to_bytes());
        out[WORLD_ID_END..HANDSHAKE_USER_DATA_BYTES]
            .copy_from_slice(&fence.min_generation.to_le_bytes());
        out
    }

    /// Decode the seat token and rules digest from netcode user data.
    pub fn from_user_data_with_rules(
        data: &[u8; USER_DATA_BYTES],
    ) -> Result<(Self, RulesDigest), Refusal> {
        Self::from_user_data_with_fence(data).map(|(token, digest, _)| (token, digest))
    }

    /// Decode everything the handshake carries.
    pub fn from_user_data_with_fence(
        data: &[u8; USER_DATA_BYTES],
    ) -> Result<(Self, RulesDigest, WorldFence), Refusal> {
        if data.iter().all(|&b| b == 0) {
            return Err(Refusal::Missing);
        }
        if data[HANDSHAKE_USER_DATA_BYTES..].iter().any(|&b| b != 0) {
            return Err(Refusal::Malformed);
        }
        let token = Self::from_bytes(&data[..SEAT_TOKEN_BYTES])?;
        let mut rules_digest = ZERO_RULES_DIGEST;
        rules_digest.copy_from_slice(&data[SEAT_TOKEN_BYTES..RULES_END]);
        if rules_digest == ZERO_RULES_DIGEST {
            return Err(Refusal::RulesDigestMismatch);
        }
        let mut world_id = [0; WORLD_ID_BYTES];
        world_id.copy_from_slice(&data[RULES_END..WORLD_ID_END]);
        let mut min_generation = [0; size_of::<u64>()];
        min_generation.copy_from_slice(&data[WORLD_ID_END..HANDSHAKE_USER_DATA_BYTES]);
        let fence = WorldFence {
            world_id: WorldInstanceId::from_bytes(world_id),
            min_generation: u64::from_le_bytes(min_generation),
        };
        Ok((token, rules_digest, fence))
    }

    pub fn from_user_data(data: &[u8; USER_DATA_BYTES]) -> Result<Self, Refusal> {
        Self::from_user_data_with_rules(data).map(|(token, _)| token)
    }
}

fn mac(key: &SeatKey, fields: &[u8; FIELD_BYTES]) -> blake3::Hash {
    // One block, so one compression, without a streaming hasher's chunk state.
    let mut message = [0; DOMAIN.len() + FIELD_BYTES];
    let (domain, rest) = message.split_at_mut(DOMAIN.len());
    domain.copy_from_slice(DOMAIN);
    rest.copy_from_slice(fields);
    blake3::keyed_hash(key, &message)
}

/// Includes the primary key. A retaining rotation evicts the oldest key first.
pub const MAX_ACCEPTED_SEAT_KEYS: usize = 3;

/// The primary verification key and previous keys in order of rotation.
pub struct SeatKeyRing {
    primary: SeatKey,
    previous: Vec<SeatKey>,
}

impl SeatKeyRing {
    pub fn new(primary: SeatKey) -> Self {
        Self {
            primary,
            previous: Vec::new(),
        }
    }

    pub fn verify(&self, token: &SeatToken, client_id: u64, now_secs: u64) -> Result<(), Refusal> {
        token.verify_keys(
            std::iter::once(&self.primary).chain(&self.previous),
            client_id,
            now_secs,
        )
    }

    /// A non-retaining rotation retires every other key immediately.
    pub fn rotate(&mut self, new_primary: SeatKey, retain_previous: bool) {
        let old = std::mem::replace(&mut self.primary, new_primary);
        if !retain_previous {
            self.retire_previous();
        } else if old != new_primary {
            self.previous.retain(|key| *key != new_primary);
            if self.previous.len() == MAX_ACCEPTED_SEAT_KEYS - 1 {
                self.previous.remove(0);
            }
            self.previous.push(old);
        }
    }

    pub fn retire_previous(&mut self) {
        self.previous.clear();
    }
}

/// Shared by exact tokens, client cutoffs and seat cutoffs.
pub const MAX_REVOCATION_ENTRIES: usize = 4096;

enum Target {
    Token([u8; 32]),
    Client(u64),
    Seat(u16),
}

/// Admission policy only. Values are expiry times for exact tokens, or
/// inclusive minimum issue times for clients and seats, all in Unix seconds.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct RevocationList {
    tokens: HashMap<[u8; 32], u64>,
    clients: HashMap<u64, u64>,
    seats: HashMap<u16, u64>,
}

const REVOCATION_HEADER: &str = "elnath-revocations v1";
const REVOCATIONS_FULL: &str = "seat token revocation list is full";

/// Add an entry or move its time later. Returns whether that changed anything.
fn raise<K: Eq + Hash>(table: &mut HashMap<K, u64>, key: K, time: u64) -> bool {
    match table.entry(key) {
        Entry::Occupied(mut entry) => {
            let later = time > *entry.get();
            if later {
                entry.insert(time);
            }
            later
        }
        Entry::Vacant(entry) => {
            entry.insert(time);
            true
        }
    }
}

fn missing<K: Eq + Hash>(table: &HashMap<K, u64>, other: &HashMap<K, u64>) -> usize {
    other.keys().filter(|key| !table.contains_key(key)).count()
}

/// Files list their entries in ascending order.
fn sorted<K: Copy + Ord>(table: &HashMap<K, u64>) -> Vec<(K, u64)> {
    let mut entries: Vec<_> = table.iter().map(|(&key, &time)| (key, time)).collect();
    entries.sort_unstable();
    entries
}

impl RevocationList {
    /// `token`, digest, 20 digits, spaces and a line ending of two bytes.
    const MAX_LINE_BYTES: usize = 6 + 64 + 1 + 20 + 2;
    /// The header, then the longest entry per line.
    pub(crate) const MAX_FILE_BYTES: usize =
        REVOCATION_HEADER.len() + 2 + MAX_REVOCATION_ENTRIES * Self::MAX_LINE_BYTES;

    pub fn len(&self) -> usize {
        self.tokens.len() + self.clients.len() + self.seats.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Add every entry of `other`, keeping the later time of any pair, or
    /// change nothing if the union would not fit. Returns entries added or raised.
    pub fn merge(&mut self, other: &Self) -> Result<usize, &'static str> {
        let added = missing(&self.tokens, &other.tokens)
            + missing(&self.clients, &other.clients)
            + missing(&self.seats, &other.seats);
        if self.len() + added > MAX_REVOCATION_ENTRIES {
            return Err(REVOCATIONS_FULL);
        }
        fn apply<K: Copy + Eq + Hash>(
            table: &mut HashMap<K, u64>,
            other: &HashMap<K, u64>,
        ) -> usize {
            let raised = other
                .iter()
                .filter(|&(&key, &time)| raise(table, key, time));
            raised.count()
        }
        Ok(apply(&mut self.tokens, &other.tokens)
            + apply(&mut self.clients, &other.clients)
            + apply(&mut self.seats, &other.seats))
    }

    /// One entry per line: `token <digest> <expiry>`, `client <id> <cutoff>`
    /// or `seat <index> <cutoff>`. Exact tokens appear only as digests.
    pub fn encode(&self) -> String {
        const INFALLIBLE: &str = "a String accepts every write";
        let mut text =
            String::with_capacity(REVOCATION_HEADER.len() + 1 + self.len() * Self::MAX_LINE_BYTES);
        text.push_str(REVOCATION_HEADER);
        text.push('\n');
        for (digest, time) in sorted(&self.tokens) {
            text.push_str("token ");
            push_hex(&mut text, &digest);
            writeln!(text, " {time}").expect(INFALLIBLE);
        }
        for (id, time) in sorted(&self.clients) {
            writeln!(text, "client {id} {time}").expect(INFALLIBLE);
        }
        for (seat, time) in sorted(&self.seats) {
            writeln!(text, "seat {seat} {time}").expect(INFALLIBLE);
        }
        text
    }

    /// Accept only what `encode` writes, with LF or CRLF endings and entries in
    /// any order. Errors give a line number and never quote the text.
    pub fn decode(bytes: &[u8]) -> Result<Self, String> {
        let text = std::str::from_utf8(bytes).map_err(|_| "not UTF-8 text")?;
        let text = text.strip_suffix('\n').ok_or("incomplete last line")?;
        let mut lines = text
            .split('\n')
            .map(|line| line.strip_suffix('\r').unwrap_or(line))
            .zip(1..);
        if lines.next().map(|(line, _)| line) != Some(REVOCATION_HEADER) {
            return Err(format!("line 1: expected `{REVOCATION_HEADER}`"));
        }
        let mut list = Self::default();
        // Nearly every long file is mostly exact tokens of about this length.
        let about = text.len() / (6 + 64 + 1 + 10 + 1);
        list.tokens.reserve(about.min(MAX_REVOCATION_ENTRIES));
        for (line, number) in lines {
            let (target, time) =
                revocation(line).ok_or_else(|| format!("line {number}: malformed entry"))?;
            if list.contains(&target) {
                return Err(format!("line {number}: repeated entry"));
            }
            list.record_revocation(target, time)
                .map_err(|e| format!("line {number}: {e}"))?;
        }
        Ok(list)
    }

    fn contains(&self, target: &Target) -> bool {
        match target {
            Target::Token(digest) => self.tokens.contains_key(digest),
            Target::Client(id) => self.clients.contains_key(id),
            Target::Seat(seat) => self.seats.contains_key(seat),
        }
    }

    fn record_revocation(&mut self, target: Target, time: u64) -> Result<(), &'static str> {
        if self.len() >= MAX_REVOCATION_ENTRIES && !self.contains(&target) {
            return Err(REVOCATIONS_FULL);
        }
        match target {
            Target::Token(digest) => raise(&mut self.tokens, digest, time),
            Target::Client(id) => raise(&mut self.clients, id, time),
            Target::Seat(seat) => raise(&mut self.seats, seat, time),
        };
        Ok(())
    }

    pub fn revoke_exact(&mut self, token: &SeatToken) -> Result<(), &'static str> {
        self.record_revocation(Target::Token(token.fingerprint()), token.expires_at)
    }

    pub fn set_client_cutoff(
        &mut self,
        client_id: u64,
        not_before: u64,
    ) -> Result<(), &'static str> {
        self.record_revocation(Target::Client(client_id), not_before)
    }

    pub fn set_seat_cutoff(&mut self, seat: u16, not_before: u64) -> Result<(), &'static str> {
        self.record_revocation(Target::Seat(seat), not_before)
    }

    /// Cutoffs must survive indefinitely because token lifetimes have no upper bound.
    /// Pruning exact entries assumes a nondecreasing wall clock. A clock rollback
    /// before `expires_at` can make a pruned token eligible again.
    pub fn prune_expired(&mut self, now_secs: u64) {
        self.tokens.retain(|_, expires_at| *expires_at > now_secs);
    }

    /// Check a verified token before looking up its seat.
    pub fn check_token(&self, token: &SeatToken) -> Result<(), Refusal> {
        let cutoff = self.clients.get(&token.client_id);
        if cutoff.is_some_and(|&cutoff| token.issued_at < cutoff) {
            return Err(Refusal::Revoked);
        }
        if let Some(seat) = token.seat {
            self.check_seat(seat, token.issued_at)?;
        }
        // Hash the token only if there is a digest to compare it with.
        if !self.tokens.is_empty() && self.tokens.contains_key(&token.fingerprint()) {
            return Err(Refusal::Revoked);
        }
        Ok(())
    }

    /// Check the token of a link that already holds `slot`.
    pub(crate) fn check_seated(&self, slot: u16, token: &SeatToken) -> Result<(), Refusal> {
        self.check_token(token)?;
        self.check_seat(slot, token.issued_at)
    }

    /// Open claims only acquire a concrete seat during admission.
    pub(crate) fn check_seat(&self, seat: u16, issued_at: u64) -> Result<(), Refusal> {
        let cutoff = self.seats.get(&seat);
        if cutoff.is_some_and(|&cutoff| issued_at < cutoff) {
            return Err(Refusal::Revoked);
        }
        Ok(())
    }
}

/// Parse one canonical entry: lowercase hex, plain decimals, single spaces.
fn revocation(line: &str) -> Option<(Target, u64)> {
    /// Only what `to_string` writes: no plus sign and no leading zero.
    fn decimal<T: std::str::FromStr>(text: &str) -> Option<T> {
        match text.as_bytes() {
            [b'0'] | [b'1'..=b'9', ..] => text.parse().ok(),
            _ => None,
        }
    }
    let (kind, rest) = line.split_once(' ')?;
    let (id, time) = rest.split_once(' ')?;
    let target = match kind {
        "token" => {
            let mut digest = [0; 32];
            let lowercase = !id.bytes().any(|b| b.is_ascii_uppercase());
            (lowercase && unhex_into(id, &mut digest)).then_some(Target::Token(digest))?
        }
        "client" => Target::Client(decimal(id)?),
        "seat" => Target::Seat(decimal(id)?),
        _ => return None,
    };
    Some((target, decimal(time)?))
}

/// Seconds since the Unix epoch, or 0 if the clock is before it.
pub fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// A development token signed with the public loopback seat key, valid from
/// now for `DEFAULT_TOKEN_TTL_SECS`.
pub fn loopback_token(seat: Option<u16>, client_id: u64) -> Result<SeatToken, &'static str> {
    SeatToken::issue(
        &LOOPBACK_SEAT_KEY,
        seat,
        client_id,
        unix_now(),
        DEFAULT_TOKEN_TTL_SECS,
    )
}

/// Netcode credentials for `token.client_id` that carry the seat token and
/// built-in rules digest to the zone at `server_addr`. `netcode_key` is the
/// server's netcode key.
pub fn credentials(
    server_addr: SocketAddr,
    netcode_key: Key,
    token: &SeatToken,
) -> Result<Authentication, String> {
    credentials_with_rules(server_addr, netcode_key, token, builtin_rules_digest())
}

/// Netcode credentials carrying an explicit `rules_digest` in the handshake.
pub fn credentials_with_rules(
    server_addr: SocketAddr,
    netcode_key: Key,
    token: &SeatToken,
    rules_digest: RulesDigest,
) -> Result<Authentication, String> {
    let fence = WorldFence::default();
    credentials_with_fence(server_addr, netcode_key, token, rules_digest, fence)
}

/// Netcode credentials that the zone refuses unless its world satisfies `fence`.
pub fn credentials_with_fence(
    server_addr: SocketAddr,
    netcode_key: Key,
    token: &SeatToken,
    rules_digest: RulesDigest,
    fence: WorldFence,
) -> Result<Authentication, String> {
    build_connect_token(
        server_addr,
        netcode_key,
        token,
        NETCODE_TOKEN_EXPIRE_SECS,
        rules_digest,
        fence,
    )
    .map(Authentication::Token)
}

pub(crate) fn build_connect_token(
    server_addr: SocketAddr,
    netcode_key: Key,
    token: &SeatToken,
    expire_secs: i32,
    rules_digest: RulesDigest,
    fence: WorldFence,
) -> Result<ConnectToken, String> {
    ConnectToken::build(server_addr, PROTOCOL_ID, token.client_id, netcode_key)
        .timeout_seconds(NETCODE_TIMEOUT_SECS)
        .expire_seconds(expire_secs)
        .user_data(token.user_data_with_fence(rules_digest, fence))
        .generate()
        .map_err(|error| format!("Connect token not built: {error}"))
}

/// Parse a 32-byte seat key written as 64 hex digits.
pub fn parse_seat_key(text: &str) -> Result<SeatKey, &'static str> {
    let mut key = [0; 32];
    unhex_into(text.trim(), &mut key)
        .then_some(key)
        .ok_or("seat key must be 64 hex digits")
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    let mut text = String::with_capacity(2 * bytes.len());
    push_hex(&mut text, bytes);
    text
}

fn push_hex(text: &mut String, bytes: &[u8]) {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    for byte in bytes {
        text.push(char::from(DIGITS[usize::from(byte >> 4)]));
        text.push(char::from(DIGITS[usize::from(byte & 15)]));
    }
}

/// Accepts either case. None for an odd length or any other character.
pub(crate) fn unhex(text: &str) -> Option<Vec<u8>> {
    let mut bytes = vec![0; text.len() / 2];
    unhex_into(text, &mut bytes).then_some(bytes)
}

/// Fill `bytes` from exactly twice as many hex digits. False if `text` is
/// anything else.
pub(crate) fn unhex_into(text: &str, bytes: &mut [u8]) -> bool {
    let digit = |b: u8| char::from(b).to_digit(16);
    let (pairs, odd) = text.as_bytes().as_chunks::<2>();
    odd.is_empty()
        && pairs.len() == bytes.len()
        && pairs.iter().zip(bytes).all(|(&[high, low], byte)| {
            let (Some(high), Some(low)) = (digit(high), digit(low)) else {
                return false;
            };
            *byte = (high << 4 | low) as u8;
            true
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: SeatKey = [3; 32];
    const NOW: u64 = 1_800_000_000;

    fn token() -> SeatToken {
        SeatToken::issue(&KEY, Some(5), 42, NOW, 3_600).unwrap()
    }

    #[test]
    fn issued_tokens_round_trip_and_verify_deterministically() {
        let token = token();
        // Same inputs, same bytes: no randomness in issue or encoding.
        assert_eq!(token.to_bytes(), self::token().to_bytes());
        assert_eq!(token.expires_at, NOW + 3_600);
        assert_eq!(SeatToken::from_hex(&token.to_hex()), Ok(token));
        assert_eq!(token.to_hex().len(), 2 * SEAT_TOKEN_BYTES);
        assert_eq!(SeatToken::from_user_data(&token.user_data()), Ok(token));
        assert_eq!(token.verify(&KEY, 42, NOW), Ok(()));
        assert_eq!(token.verify(&KEY, 42, NOW + 3_599), Ok(()));
        let open = SeatToken::issue(&KEY, None, 7, NOW, 1).unwrap();
        assert_eq!(SeatToken::from_hex(&open.to_hex()).unwrap().seat, None);
        assert_eq!(open.verify(&KEY, 7, NOW), Ok(()));
        assert!(SeatToken::issue(&KEY, Some(OPEN_SEAT), 7, NOW, 1).is_err());
        assert!(SeatToken::issue(&KEY, Some(0), 7, NOW, 0).is_err());
        assert_eq!(
            SeatToken::issue(&KEY, Some(0), 7, u64::MAX - 1, 10)
                .unwrap()
                .expires_at,
            u64::MAX
        );
    }

    #[test]
    fn every_flipped_bit_wrong_key_and_wrong_protocol_are_refused() {
        let bytes = token().to_bytes();
        for byte in 0..SEAT_TOKEN_BYTES {
            for bit in 0..8 {
                let mut forged = bytes;
                forged[byte] ^= 1 << bit;
                let forged = SeatToken::from_bytes(&forged).unwrap();
                assert_eq!(
                    forged.verify(&KEY, forged.client_id, NOW),
                    Err(Refusal::Forged),
                    "byte {byte} bit {bit}"
                );
            }
        }
        let mut other = KEY;
        other[31] ^= 1;
        assert_eq!(token().verify(&other, 42, NOW), Err(Refusal::Forged));
        let old = SeatToken::sign(&KEY, PROTOCOL_ID - 1, Some(5), 42, NOW, NOW + 10);
        assert_eq!(old.verify(&KEY, 42, NOW), Err(Refusal::WrongProtocol));
        // Protocol 6 had no market, protocol 7 numbered submissions per link,
        // protocol 8 paid one slot for a piece, protocol 9 lacked rules_digest,
        // protocol 10 lacked split owner egress channels/messages, protocol 11
        // lacked the living-world views, protocol 12 named no world, and protocol 13
        // ran the 30 Hz combat counts.
        for version in [
            0x454C_4E41_5448_0006,
            0x454C_4E41_5448_0007,
            0x454C_4E41_5448_0008,
            0x454C_4E41_5448_0009,
            0x454C_4E41_5448_000A,
            0x454C_4E41_5448_000B,
            0x454C_4E41_5448_000C,
            0x454C_4E41_5448_000D,
        ] {
            let shipped = SeatToken::sign(&KEY, version, Some(5), 42, NOW, NOW + 10);
            assert_eq!(shipped.verify(&KEY, 42, NOW), Err(Refusal::WrongProtocol));
        }
    }

    #[test]
    fn handshake_user_data_carries_rules_digest_and_rejects_zero_digest() {
        let token = token();
        let data = token.user_data();
        assert_eq!(
            SeatToken::from_user_data_with_rules(&data),
            Ok((token, builtin_rules_digest()))
        );
        let custom = [0xAB; 32];
        let custom_data = token.user_data_with_rules(custom);
        assert_eq!(
            SeatToken::from_user_data_with_rules(&custom_data),
            Ok((token, custom))
        );
        let zero_data = token.user_data_with_rules(ZERO_RULES_DIGEST);
        assert_eq!(
            SeatToken::from_user_data_with_rules(&zero_data),
            Err(Refusal::RulesDigestMismatch)
        );
    }

    #[test]
    fn the_world_fence_follows_an_unchanged_prefix() {
        let token = token();
        let digest = builtin_rules_digest();
        let fence = WorldFence {
            world_id: WorldInstanceId::from_bytes(std::array::from_fn(|i| i as u8 + 1)),
            min_generation: 0x0102_0304_0506_0708,
        };
        let data = token.user_data_with_fence(digest, fence);
        assert_eq!(data[..66], token.to_bytes());
        assert_eq!(data[66..98], digest);
        assert_eq!(data[98..114], fence.world_id.to_bytes());
        assert_eq!(data[114..122], [8, 7, 6, 5, 4, 3, 2, 1]);
        assert_eq!(data[122..], [0; 134]);
        assert_eq!(
            SeatToken::from_user_data_with_fence(&data),
            Ok((token, digest, fence))
        );
        // Credentials without an expectation leave both fields zero.
        assert_eq!(token.user_data()[..98], data[..98]);
        assert_eq!(token.user_data()[98..], [0; 158]);
        for reserved in 122..USER_DATA_BYTES {
            let mut trailing = data;
            trailing[reserved] = 1;
            assert_eq!(
                SeatToken::from_user_data_with_fence(&trailing),
                Err(Refusal::Malformed),
                "byte {reserved}"
            );
        }
    }

    #[test]
    fn client_id_and_validity_window_are_enforced() {
        let token = token();
        assert_eq!(token.verify(&KEY, 43, NOW), Err(Refusal::WrongClient));
        assert_eq!(token.verify(&KEY, 42, NOW + 3_600), Err(Refusal::Expired));
        assert_eq!(token.verify(&KEY, 42, u64::MAX), Err(Refusal::Expired));
        assert_eq!(
            token.verify(&KEY, 42, NOW - ISSUE_SKEW_SECS),
            Ok(()),
            "small issuer clock lead"
        );
        assert_eq!(
            token.verify(&KEY, 42, NOW - ISSUE_SKEW_SECS - 1),
            Err(Refusal::NotYetValid)
        );
    }

    #[test]
    fn malformed_and_missing_encodings_are_refused() {
        let token = token();
        assert_eq!(
            SeatToken::from_user_data(&[0; USER_DATA_BYTES]),
            Err(Refusal::Missing)
        );
        let mut trailing = token.user_data();
        trailing[USER_DATA_BYTES - 1] = 1;
        assert_eq!(
            SeatToken::from_user_data(&trailing),
            Err(Refusal::Malformed)
        );
        let hex = token.to_hex();
        for bad in [&hex[1..], &hex[..hex.len() - 2], "zz", "", "é1"] {
            assert_eq!(SeatToken::from_hex(bad), Err(Refusal::Malformed), "{bad}");
        }
        assert_eq!(SeatToken::from_hex(&format!(" {hex}\n")), Ok(token));
        assert_eq!(SeatToken::from_hex(&hex.to_uppercase()), Ok(token));
    }

    #[test]
    fn exact_revocation_distinguishes_reissues_for_the_same_client() {
        let mut list = RevocationList::default();
        let original = token();
        let replacement = SeatToken::issue(&KEY, original.seat, 42, NOW, 3601).unwrap();
        assert_eq!(SEAT_TOKEN_BYTES, 66);
        assert_eq!(DOMAIN, b"elnath seat token v1");
        list.revoke_exact(&original).unwrap();
        let decoded = SeatToken::from_bytes(&original.to_bytes()).unwrap();
        assert_eq!(list.check_token(&decoded), Err(Refusal::Revoked));
        assert_eq!(list.check_token(&replacement), Ok(()));
    }

    #[test]
    fn client_and_seat_cutoffs_are_inclusive_and_never_move_backwards() {
        let mut list = RevocationList::default();
        list.set_client_cutoff(42, NOW).unwrap();
        list.set_seat_cutoff(5, NOW).unwrap();
        list.set_client_cutoff(42, NOW - 1).unwrap();
        list.set_seat_cutoff(5, NOW - 1).unwrap();
        let check = |id, seat, at| {
            let t = SeatToken::issue(&KEY, seat, id, at, 60).unwrap();
            t.verify(&KEY, id, NOW).unwrap();
            list.check_token(&t)
        };
        for (id, seat) in [(42, None), (42, Some(6)), (43, Some(5))] {
            assert_eq!(check(id, seat, NOW - 1), Err(Refusal::Revoked));
            assert_eq!(check(id, seat, NOW), Ok(()));
            assert_eq!(check(id, seat, NOW + 1), Ok(()));
        }
        assert_eq!(check(43, Some(6), NOW - 1), Ok(()));
    }

    #[test]
    fn capacity_is_shared_and_pruning_preserves_cutoffs() {
        let mut list = RevocationList::default();
        let original = token();
        list.revoke_exact(&original).unwrap();
        list.set_seat_cutoff(5, NOW).unwrap();
        for id in 0..(MAX_REVOCATION_ENTRIES - 2) as u64 {
            list.set_client_cutoff(id, NOW).unwrap();
        }
        list.revoke_exact(&original).unwrap();
        list.set_client_cutoff(0, NOW + 1).unwrap();
        list.prune_expired(original.expires_at - 1);
        assert!(list.set_seat_cutoff(6, NOW).is_err());
        assert_eq!(list.check_token(&original), Err(Refusal::Revoked));
        list.prune_expired(original.expires_at);
        list.set_seat_cutoff(6, NOW).unwrap();
        assert!(list.revoke_exact(&original).is_err());
        assert_eq!(list.check_token(&original), Ok(()));
        let client = SeatToken::issue(&KEY, None, 0, NOW, 3600).unwrap();
        let seat = SeatToken::issue(&KEY, Some(5), u64::MAX, NOW - 1, 3600).unwrap();
        assert_eq!(list.check_token(&client), Err(Refusal::Revoked));
        assert_eq!(list.check_token(&seat), Err(Refusal::Revoked));
    }

    #[test]
    fn revocation_text_round_trips_and_refuses_anything_not_canonical() {
        let mut list = RevocationList::default();
        list.revoke_exact(&token()).unwrap();
        list.set_client_cutoff(u64::MAX, NOW).unwrap();
        list.set_seat_cutoff(OPEN_SEAT, 0).unwrap();
        let text = list.encode();
        let digest = hex(&token().fingerprint());
        assert_eq!(
            text,
            format!(
                "elnath-revocations v1\ntoken {digest} {}\nclient {} {NOW}\nseat 65535 0\n",
                NOW + 3_600,
                u64::MAX
            )
        );
        for same in [text.clone(), text.replace('\n', "\r\n")] {
            assert!(RevocationList::decode(same.as_bytes()) == Ok(list.clone()));
        }
        let empty = RevocationList::decode(b"elnath-revocations v1\n").unwrap();
        assert!(empty.is_empty());
        for (bad, reason) in [
            ("", "incomplete last line"),
            ("elnath-revocations v1", "incomplete last line"),
            ("elnath-revocations v2\n", "line 1"),
            ("\u{feff}elnath-revocations v1\n", "line 1"),
        ] {
            let error = RevocationList::decode(bad.as_bytes()).err().unwrap();
            assert!(error.contains(reason), "{bad:?}: {error}");
        }
        assert!(RevocationList::decode(b"elnath-revocations v1\n\xff\n").is_err());
        for bad in [
            "".into(),
            "client 42".into(),
            "client 42 1 1".into(),
            "client  42 1".into(),
            "client +42 1".into(),
            "client 042 1".into(),
            "client 42 1 ".into(),
            "client 42 18446744073709551616".into(),
            "client -1 1".into(),
            "seat 65536 1".into(),
            "Client 42 1".into(),
            "# note".into(),
            format!("token {} 1", digest.to_uppercase()),
            format!("token {} 1", &digest[2..]),
            format!("token {} 1", token().to_hex()),
        ] {
            let error = RevocationList::decode(format!("{text}{bad}\n").as_bytes())
                .err()
                .unwrap();
            assert_eq!(error, "line 5: malformed entry", "{bad:?}");
        }
        let twice = format!("{text}seat 65535 9\n");
        assert_eq!(
            RevocationList::decode(twice.as_bytes()).err().unwrap(),
            "line 5: repeated entry"
        );
        let mut long = String::from("elnath-revocations v1\n");
        for id in 0..=MAX_REVOCATION_ENTRIES {
            long += &format!("client {id} 1\n");
        }
        let error = RevocationList::decode(long.as_bytes()).err().unwrap();
        assert!(error.contains("line 4098") && error.contains("full"));
    }

    #[test]
    fn merging_only_raises_and_is_all_or_nothing_at_capacity() {
        let mut list = RevocationList::default();
        list.set_client_cutoff(1, 10).unwrap();
        list.set_client_cutoff(2, 10).unwrap();
        let mut other = RevocationList::default();
        for (id, cutoff) in [(1, 9), (2, 11), (3, 1)] {
            other.set_client_cutoff(id, cutoff).unwrap();
        }
        assert_eq!(list.merge(&other), Ok(2));
        assert_eq!(list.merge(&other), Ok(0));
        let expected = "elnath-revocations v1\nclient 1 10\nclient 2 11\nclient 3 1\n";
        assert_eq!(list.encode(), expected);
        let mut full = RevocationList::default();
        for id in 0..(MAX_REVOCATION_ENTRIES - 1) as u64 {
            full.set_client_cutoff(1000 + id, 1).unwrap();
        }
        assert!(list.merge(&full).is_err());
        assert_eq!(list.encode(), expected);
    }

    #[test]
    fn rotations_keep_only_recent_distinct_keys_until_retirement() {
        let mut ring = SeatKeyRing::new(KEY);
        let signed = |n| SeatToken::issue(&[n; 32], None, 42, NOW, 60).unwrap();
        let forged = Err(Refusal::Forged);
        assert_eq!(ring.verify(&signed(4), 42, NOW), forged);
        for n in [4, 5, 5] {
            ring.rotate([n; 32], true);
        }
        for n in 3..=5 {
            assert_eq!(ring.verify(&signed(n), 42, NOW), Ok(()));
        }
        ring.rotate([6; 32], true);
        assert_eq!(ring.verify(&token(), 42, NOW), forged);
        assert_eq!(ring.verify(&signed(4), 42, NOW + 60), Err(Refusal::Expired));
        ring.rotate([4; 32], true);
        assert_eq!(ring.verify(&signed(5), 42, NOW), Ok(()));
        ring.retire_previous();
        assert_eq!(ring.verify(&signed(5), 42, NOW), forged);
        assert_eq!(ring.verify(&signed(6), 42, NOW), forged);
        assert_eq!(ring.verify(&signed(4), 42, NOW), Ok(()));
        ring.rotate(KEY, false);
        assert_eq!(ring.verify(&signed(4), 42, NOW), forged);
        assert_eq!(ring.verify(&token(), 42, NOW), Ok(()));
    }

    #[test]
    fn seat_keys_parse_from_64_hex_digits() {
        assert_eq!(parse_seat_key(&hex(&KEY)), Ok(KEY));
        assert_eq!(parse_seat_key(&format!("{}\r\n", hex(&KEY))), Ok(KEY));
        assert!(parse_seat_key(&hex(&KEY[1..])).is_err());
        assert!(parse_seat_key("not hex").is_err());
        assert_ne!(LOOPBACK_SEAT_KEY, [0; 32]);
    }

    /// The streaming MAC and the per-line formatting that this file replaced.
    #[test]
    fn one_shot_mac_and_presized_text_match_the_original_encoders() {
        for n in 0..64u64 {
            let seat = (n % 3 > 0).then_some(n as u16 * 977);
            let token = SeatToken::issue(&[n as u8; 32], seat, n << n, NOW + n, 60).unwrap();
            let mut hasher = blake3::Hasher::new_keyed(&[n as u8; 32]);
            hasher.update(DOMAIN);
            hasher.update(&token.fields());
            assert_eq!(&token.mac, hasher.finalize().as_bytes());
        }
        let mut list = RevocationList::default();
        let mut lines = std::collections::BTreeSet::new();
        for n in 0..300u64 {
            let token = SeatToken::issue(&KEY, Some(n as u16), n, NOW, n + 1).unwrap();
            list.revoke_exact(&token).unwrap();
            let digest = blake3::Hash::from(token.fingerprint()).to_hex().to_string();
            lines.insert((
                0,
                digest.clone(),
                0,
                format!("token {digest} {}\n", NOW + n + 1),
            ));
            let id = n.wrapping_mul(0x9E37_79B9_7F4A_7C15);
            list.set_client_cutoff(id, n).unwrap();
            lines.insert((1, String::new(), id, format!("client {id} {n}\n")));
            list.set_seat_cutoff(n as u16 * 200, u64::MAX - n).unwrap();
            let seat = n * 200;
            let line = format!("seat {seat} {}\n", u64::MAX - n);
            lines.insert((2, String::new(), seat, line));
        }
        let mut text = format!("{REVOCATION_HEADER}\n");
        text.extend(lines.into_iter().map(|(.., line)| line));
        assert_eq!(list.encode(), text);
        assert!(RevocationList::decode(text.as_bytes()).unwrap() == list);
    }

    #[test]
    fn a_merge_counts_changes_and_refuses_as_a_whole() {
        let mut full = RevocationList::default();
        for id in 0..MAX_REVOCATION_ENTRIES as u64 {
            full.set_client_cutoff(id, 10).unwrap();
        }
        let mut other = RevocationList::default();
        other.set_client_cutoff(1, 9).unwrap();
        other.set_client_cutoff(2, 10).unwrap();
        other.set_client_cutoff(3, 11).unwrap();
        // Only entry 3 moves, and a full list still takes a raise.
        assert_eq!(full.merge(&other), Ok(1));
        assert_eq!(full.merge(&other), Ok(0));
        // One entry too many: the raise beside it must not happen either.
        other.set_client_cutoff(4, 12).unwrap();
        other.set_seat_cutoff(0, 1).unwrap();
        let before = full.clone();
        assert_eq!(full.merge(&other), Err(REVOCATIONS_FULL));
        assert!(full == before);
        assert_eq!(RevocationList::default().merge(&full), Ok(full.len()));
    }

    #[test]
    fn hex_and_decimals_accept_only_what_they_did() {
        assert_eq!(unhex("00fFAb"), Some(vec![0, 255, 171]));
        assert_eq!(unhex(""), Some(vec![]));
        for bad in ["0", "0g", "+1", " 1", "1 ", "é", "0x"] {
            assert_eq!(unhex(bad), None, "{bad}");
        }
        for good in ["seat 0 0", "seat 65535 18446744073709551615", "client 10 1"] {
            assert!(revocation(good).is_some(), "{good}");
        }
        for bad in [
            "seat 00 0",
            "seat +1 0",
            "seat -0 0",
            "seat 65536 0",
            "seat  0",
            "seat 1 01",
            "seat 1 18446744073709551616",
            "seat 1 1 ",
            "seat 1",
        ] {
            assert!(revocation(bad).is_none(), "{bad}");
        }
        let digest = "0a".repeat(32);
        assert!(revocation(&format!("token {digest} 1")).is_some());
        assert!(revocation(&format!("token {} 1", digest.to_uppercase())).is_none());
        assert!(revocation(&format!("token {} 1", &digest[2..])).is_none());
        assert!(revocation(&format!("token {digest}0a 1")).is_none());
    }
}
