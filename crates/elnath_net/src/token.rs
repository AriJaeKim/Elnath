//! Issued seat tokens. An issuer holding the zone's seat key signs which seat
//! one netcode client id may take, for how long and on which protocol. The
//! token rides in the netcode connect token's user data. The zone seats a
//! link only after `SeatToken::verify` passes, so the seat is decided by the
//! issuer, never by join order or by a bare client claim.
//!
//! The MAC is BLAKE3 in keyed mode over a domain tag and the 34 field bytes.
//! Wall-clock time is read only to admit a link, never by the simulation.
use crate::PROTOCOL_ID;
use lightyear::netcode::{ConnectToken, Key, USER_DATA_BYTES};
use lightyear::prelude::Authentication;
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
const NETCODE_TOKEN_EXPIRE_SECS: i32 = 30;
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

    /// Check the signature first, then protocol, client id and validity window.
    pub fn verify(&self, key: &SeatKey, client_id: u64, now: u64) -> Result<(), Refusal> {
        // `blake3::Hash` equality is constant time.
        if mac(key, &self.fields()) != blake3::Hash::from(self.mac) {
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
    ConnectToken::build(server_addr, PROTOCOL_ID, token.client_id, netcode_key)
        .timeout_seconds(NETCODE_TIMEOUT_SECS)
        .expire_seconds(NETCODE_TOKEN_EXPIRE_SECS)
        .user_data(token.user_data())
        .generate()
        .map(Authentication::Token)
        .map_err(|error| format!("Connect token not built: {error}"))
}

/// Parse a 32-byte seat key written as 64 hex digits.
pub fn parse_seat_key(text: &str) -> Result<SeatKey, &'static str> {
    unhex(text.trim())
        .and_then(|bytes| bytes.try_into().ok())
        .ok_or("seat key must be 64 hex digits")
}

fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    bytes
        .iter()
        .flat_map(|b| [DIGITS[usize::from(b >> 4)], DIGITS[usize::from(b & 15)]])
        .map(char::from)
        .collect()
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) || !text.is_ascii() {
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
        // The build before the market shipped protocol 6.
        let v6 = SeatToken::sign(&KEY, 0x454C_4E41_5448_0006, Some(5), 42, NOW, NOW + 10);
        assert_eq!(v6.verify(&KEY, 42, NOW), Err(Refusal::WrongProtocol));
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
    fn seat_keys_parse_from_64_hex_digits() {
        assert_eq!(parse_seat_key(&hex(&KEY)), Ok(KEY));
        assert_eq!(parse_seat_key(&format!("{}\r\n", hex(&KEY))), Ok(KEY));
        assert!(parse_seat_key(&hex(&KEY[1..])).is_err());
        assert!(parse_seat_key("not hex").is_err());
        assert_ne!(LOOPBACK_SEAT_KEY, [0; 32]);
    }
}
