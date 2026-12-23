//! Issued seat tokens. An issuer holding the zone's seat key signs which seat
//! one netcode client id may take, for how long and on which protocol. The
//! token rides in the netcode connect token's user data. The zone seats a
//! link only after verification and revocation checks pass.
//!
//! The MAC is BLAKE3 in keyed mode over a domain tag and the 34 field bytes.
//! Wall-clock time is read only to admit a link, never by the simulation.
use crate::PROTOCOL_ID;
use lightyear::netcode::{ConnectToken, Key, USER_DATA_BYTES};
use lightyear::prelude::Authentication;
use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::time::{SystemTime, UNIX_EPOCH};

/// The secret a zone checks seat tokens against. Separate from the netcode key.
pub type SeatKey = [u8; 32];
/// Public fixture for local development only. Anyone can mint any seat with it.
pub const LOOPBACK_SEAT_KEY: SeatKey = *b"elnath loopback seat key fixture";
/// Encoded size: protocol, seat, client id, issue and expiry times, then the MAC.
pub const SEAT_TOKEN_BYTES: usize = FIELD_BYTES + MAC_BYTES;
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
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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
        Self::from_bytes(&unhex(text.trim()).ok_or(Refusal::Malformed)?)
    }

    /// Netcode user data: the token, then zeros.
    pub fn user_data(&self) -> [u8; USER_DATA_BYTES] {
        let mut out = [0; USER_DATA_BYTES];
        out[..SEAT_TOKEN_BYTES].copy_from_slice(&self.to_bytes());
        out
    }

    pub fn from_user_data(data: &[u8; USER_DATA_BYTES]) -> Result<Self, Refusal> {
        if data.iter().all(|&b| b == 0) {
            return Err(Refusal::Missing);
        }
        if data[SEAT_TOKEN_BYTES..].iter().any(|&b| b != 0) {
            return Err(Refusal::Malformed);
        }
        Self::from_bytes(&data[..SEAT_TOKEN_BYTES])
    }
}

fn mac(key: &SeatKey, fields: &[u8; FIELD_BYTES]) -> blake3::Hash {
    let mut hasher = blake3::Hasher::new_keyed(key);
    hasher.update(DOMAIN);
    hasher.update(fields);
    hasher.finalize()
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

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Target {
    Token([u8; 32]),
    Client(u64),
    Seat(u16),
}

/// Admission policy only. Values are expiry times for exact tokens, or
/// inclusive minimum issue times for clients and seats, all in Unix seconds.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct RevocationList {
    entries: BTreeMap<Target, u64>,
}

const REVOCATION_HEADER: &str = "elnath-revocations v1";

impl RevocationList {
    /// The header, then the longest entry (`token`, digest, 20 digits) per line.
    pub(crate) const MAX_FILE_BYTES: usize =
        REVOCATION_HEADER.len() + 2 + MAX_REVOCATION_ENTRIES * (6 + 64 + 1 + 20 + 2);

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Add every entry of `other`, keeping the later time of any pair, or
    /// change nothing if the union would not fit. Returns entries added or raised.
    pub fn merge(&mut self, other: &Self) -> Result<usize, &'static str> {
        let mut merged = self.clone();
        for (target, &time) in &other.entries {
            merged.record_revocation(target.clone(), time)?;
        }
        let changed = merged
            .entries
            .iter()
            .filter(|(target, time)| self.entries.get(target) != Some(time))
            .count();
        *self = merged;
        Ok(changed)
    }

    /// One entry per line: `token <digest> <expiry>`, `client <id> <cutoff>`
    /// or `seat <index> <cutoff>`. Exact tokens appear only as digests.
    pub fn encode(&self) -> String {
        let mut text = format!("{REVOCATION_HEADER}\n");
        for (target, time) in &self.entries {
            text += &match target {
                Target::Token(digest) => format!("token {} {time}\n", hex(digest)),
                Target::Client(id) => format!("client {id} {time}\n"),
                Target::Seat(seat) => format!("seat {seat} {time}\n"),
            };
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
        for (line, number) in lines {
            let (target, time) =
                revocation(line).ok_or_else(|| format!("line {number}: malformed entry"))?;
            if list.entries.contains_key(&target) {
                return Err(format!("line {number}: repeated entry"));
            }
            list.record_revocation(target, time)
                .map_err(|e| format!("line {number}: {e}"))?;
        }
        Ok(list)
    }

    fn record_revocation(&mut self, target: Target, time: u64) -> Result<(), &'static str> {
        if let Some(current) = self.entries.get_mut(&target) {
            *current = (*current).max(time);
        } else if self.entries.len() >= MAX_REVOCATION_ENTRIES {
            return Err("seat token revocation list is full");
        } else {
            self.entries.insert(target, time);
        }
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
        self.entries
            .retain(|target, time| !matches!(target, Target::Token(_)) || *time > now_secs);
    }

    /// Check a verified token before looking up its seat.
    pub fn check_token(&self, token: &SeatToken) -> Result<(), Refusal> {
        if self.entries.is_empty() {
            return Ok(());
        }
        if self
            .entries
            .contains_key(&Target::Token(token.fingerprint()))
            || self.predates_cutoff(Target::Client(token.client_id), token.issued_at)
        {
            return Err(Refusal::Revoked);
        }
        if let Some(seat) = token.seat {
            self.check_seat(seat, token.issued_at)?;
        }
        Ok(())
    }

    fn predates_cutoff(&self, target: Target, issued_at: u64) -> bool {
        self.entries
            .get(&target)
            .is_some_and(|&cutoff| issued_at < cutoff)
    }

    /// Open claims only acquire a concrete seat during admission.
    pub(crate) fn check_seat(&self, seat: u16, issued_at: u64) -> Result<(), Refusal> {
        if self.predates_cutoff(Target::Seat(seat), issued_at) {
            return Err(Refusal::Revoked);
        }
        Ok(())
    }
}

/// Parse one canonical entry: lowercase hex, plain decimals, single spaces.
fn revocation(line: &str) -> Option<(Target, u64)> {
    fn decimal<T: std::str::FromStr + ToString>(text: &str) -> Option<T> {
        text.parse().ok().filter(|n: &T| n.to_string() == text)
    }
    let (kind, rest) = line.split_once(' ')?;
    let (id, time) = rest.split_once(' ')?;
    let target = match kind {
        "token" => {
            let digest: [u8; 32] = unhex(id)?.try_into().ok()?;
            (hex(&digest) == id).then_some(Target::Token(digest))?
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

/// Netcode credentials for `token.client_id` that carry the seat token to the
/// zone at `server_addr`. `netcode_key` is the server's netcode key.
pub fn credentials(
    server_addr: SocketAddr,
    netcode_key: Key,
    token: &SeatToken,
) -> Result<Authentication, String> {
    build_connect_token(server_addr, netcode_key, token, NETCODE_TOKEN_EXPIRE_SECS)
        .map(Authentication::Token)
}

pub(crate) fn build_connect_token(
    server_addr: SocketAddr,
    netcode_key: Key,
    token: &SeatToken,
    expire_secs: i32,
) -> Result<ConnectToken, String> {
    ConnectToken::build(server_addr, PROTOCOL_ID, token.client_id, netcode_key)
        .timeout_seconds(NETCODE_TIMEOUT_SECS)
        .expire_seconds(expire_secs)
        .user_data(token.user_data())
        .generate()
        .map_err(|error| format!("Connect token not built: {error}"))
}

/// Parse a 32-byte seat key written as 64 hex digits.
pub fn parse_seat_key(text: &str) -> Result<SeatKey, &'static str> {
    unhex(text.trim())
        .and_then(|bytes| bytes.try_into().ok())
        .ok_or("seat key must be 64 hex digits")
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    bytes
        .iter()
        .flat_map(|b| [DIGITS[usize::from(b >> 4)], DIGITS[usize::from(b & 15)]])
        .map(char::from)
        .collect()
}

pub(crate) fn unhex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) || !text.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16).ok())
        .collect()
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
        // Protocol 6 had no market, protocol 7 numbered submissions per link and
        // protocol 8 paid one slot for a piece.
        for version in [
            0x454C_4E41_5448_0006,
            0x454C_4E41_5448_0007,
            0x454C_4E41_5448_0008,
        ] {
            let shipped = SeatToken::sign(&KEY, version, Some(5), 42, NOW, NOW + 10);
            assert_eq!(shipped.verify(&KEY, 42, NOW), Err(Refusal::WrongProtocol));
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
}
