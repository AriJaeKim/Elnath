//! Login token issuer. Only the issuer and zone need the long-lived keys.
//! `login_service` puts it behind HTTP.
use crate::token::{build_connect_token, hex, unhex};
use crate::{
    ConnectToken, Key, LOOPBACK_KEY, PROTOCOL_ID, SeatKey, SeatToken, WorldFence, unix_now,
};
use elnath_core::builtin_rules_digest;
use lightyear::netcode::{CONNECT_TOKEN_BYTES, NETCODE_VERSION};
use std::io::Read;
use std::net::{SocketAddr, SocketAddrV4};
use std::path::Path;

pub(crate) const MAX_CONNECT_TTL_SECS: i32 = 300;

pub fn parse_netcode_key(text: &str) -> Result<Key, &'static str> {
    crate::parse_seat_key(text).map_err(|_| "netcode key must be 64 hex digits")
}

// Bound reads even when a path points to a large file. Allow a final CRLF.
fn read_hex_file(path: &Path, digits: usize) -> Result<String, String> {
    let mut text = String::new();
    let limit = digits + 2;
    std::fs::File::open(path)
        .and_then(|file| file.take((limit + 1) as u64).read_to_string(&mut text))
        .map_err(|e| format!("Could not read {}: {e}", path.display()))?;
    if text.len() > limit {
        return Err("credential file too large".into());
    }
    Ok(text)
}

pub fn load_connect_token_file(path: &Path) -> Result<ConnectToken, String> {
    decode_connect_token_hex(&read_hex_file(path, CONNECT_TOKEN_BYTES * 2)?)
}

pub fn load_netcode_key_file(path: &Path) -> Result<Key, String> {
    let key = parse_netcode_key(&read_hex_file(path, 64)?)?;
    if key == LOOPBACK_KEY {
        return Err("netcode key file cannot contain the public loopback key".into());
    }
    Ok(key)
}

pub fn load_seat_key_file(path: &Path) -> Result<SeatKey, String> {
    Ok(crate::parse_seat_key(&read_hex_file(path, 64)?)?)
}

/// The caller key file of the login service.
pub fn load_caller_key_file(path: &Path) -> Result<crate::CallerKey, String> {
    crate::parse_seat_key(&read_hex_file(path, 64)?)
        .map_err(|_| "caller key must be 64 hex digits".into())
}

pub struct LoginIssuer {
    netcode_key: Key,
    seat_key: SeatKey,
    fence: WorldFence,
}

impl std::fmt::Debug for LoginIssuer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LoginIssuer").finish_non_exhaustive()
    }
}

/// Both fields are bearer credentials. Give the client only the connect token.
pub struct IssuedConnectToken {
    pub seat_token: SeatToken,
    pub connect_token_hex: String,
}

impl std::fmt::Debug for IssuedConnectToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("IssuedConnectToken")
            .field("seat_token", &self.seat_token)
            .finish_non_exhaustive()
    }
}

impl LoginIssuer {
    pub fn new(netcode_key: Key, seat_key: SeatKey) -> Self {
        Self {
            netcode_key,
            seat_key,
            fence: WorldFence::default(),
        }
    }

    /// Issue connect tokens that only a zone satisfying `fence` will seat.
    pub fn with_fence(self, fence: WorldFence) -> Self {
        Self { fence, ..self }
    }

    /// Whether `key` is one of the two token keys.
    pub(crate) fn uses_key(&self, key: &[u8; 32]) -> bool {
        *key == self.netcode_key || *key == self.seat_key
    }

    /// The seat uses the supplied Unix time. Lightyear starts its shorter
    /// handshake clock when it generates the connect token.
    pub fn issue_connect_token(
        &self,
        server_addr: SocketAddr,
        seat: Option<u16>,
        client_id: u64,
        issued_at: u64,
        seat_ttl_secs: u64,
        netcode_expire_secs: i32,
    ) -> Result<IssuedConnectToken, String> {
        if !(1..=MAX_CONNECT_TTL_SECS).contains(&netcode_expire_secs) {
            return Err(format!(
                "connect lifetime must be 1..={MAX_CONNECT_TTL_SECS} seconds"
            ));
        }
        let seat_token =
            SeatToken::issue(&self.seat_key, seat, client_id, issued_at, seat_ttl_secs)?;
        let token = build_connect_token(
            server_addr,
            self.netcode_key,
            &seat_token,
            netcode_expire_secs,
            builtin_rules_digest(),
            self.fence,
        )?;
        Ok(IssuedConnectToken {
            seat_token,
            connect_token_hex: encode_connect_token_hex(&token)?,
        })
    }
}

fn serialize(token: &ConnectToken) -> Result<[u8; CONNECT_TOKEN_BYTES], String> {
    token
        .clone()
        .try_into_bytes()
        .map_err(|_| "cannot serialize connect token".into())
}

pub fn encode_connect_token_hex(token: &ConnectToken) -> Result<String, String> {
    Ok(hex(&serialize(token)?))
}

/// Check the public envelope. Only the server can authenticate the private data.
/// One final LF or CRLF is allowed. Other whitespace is rejected.
pub fn decode_connect_token_hex(text: &str) -> Result<ConnectToken, String> {
    let text = text
        .strip_suffix("\r\n")
        .or_else(|| text.strip_suffix('\n'))
        .unwrap_or(text);
    if text.len() != CONNECT_TOKEN_BYTES * 2 {
        return Err("wrong connect token length".into());
    }
    let bytes = unhex(text).ok_or("invalid connect token hex")?;
    let token = ConnectToken::try_from_bytes(&bytes).map_err(|_| "invalid connect token")?;
    // Lightyear 0.31 accepts arbitrary padding and does not expose the protocol.
    if serialize(&token)?.as_slice() != bytes {
        return Err("invalid connect token padding".into());
    }
    if bytes[NETCODE_VERSION.len()..][..8] != PROTOCOL_ID.to_be_bytes() {
        return Err("wrong connect token protocol".into());
    }
    if token.expire_timestamp() <= unix_now() {
        return Err("expired connect token".into());
    }
    Ok(token)
}

/// Keep the desktop local even when a supplied token includes fallback hosts.
/// Lightyear 0.31 has no public address list getter. Its big-endian public
/// address list follows the version, protocol, two timestamps, 24-byte nonce,
/// 1024-byte encrypted block and 4-byte timeout.
pub fn loopback_connect_addr(token: &ConnectToken) -> Option<SocketAddrV4> {
    const ADDRESSES: usize = NETCODE_VERSION.len() + 3 * 8 + 24 + 1024 + 4;
    let bytes = serialize(token).ok()?;
    let [0, 0, 0, 1, 1, 127, b, c, d, hi, lo, ..] = bytes[ADDRESSES..] else {
        return None;
    };
    let port = u16::from_be_bytes([hi, lo]);
    (port != 0).then(|| SocketAddrV4::new([127, b, c, d].into(), port))
}
