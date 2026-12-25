//! The HTTP boundary of the login issuer, in a process of its own.
//!
//! The zone never talks to this service. The two share only the netcode and
//! seat keys. The service holds no accounts either: its one caller is a trusted
//! backend that has already authenticated the player and proves itself with a
//! private caller key. The player receives a short-lived connect token and
//! never sees a key.
//!
//! [`LoginService::handle`] takes a parsed request, so a TLS front end can call
//! it with [`Channel::Tls`]. This crate links no TLS library. The listener
//! included here, [`serve_login`], speaks plain HTTP/1.1 and only on loopback.
//!
//! Responses and errors never contain a key, a caller key or the request body.
use crate::login::MAX_CONNECT_TTL_SECS;
use crate::token::unhex_into;
use crate::{LoginIssuer, unix_now};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fmt;
use std::io::{self, Read, Write};
use std::net::{IpAddr, Shutdown, SocketAddr, SocketAddrV4, TcpListener, TcpStream};
use std::time::{Duration, Instant};

/// The only route.
pub const LOGIN_PATH: &str = "/v1/connect-token";
/// Largest accepted JSON body, in bytes.
pub const MAX_LOGIN_BODY_BYTES: usize = 256;
/// Largest accepted request line and headers, in bytes.
const MAX_HEAD_BYTES: usize = 4096;
const MAX_HEADERS: usize = 32;
/// Tokens one client id may be issued per window.
pub const MAX_ISSUES_PER_CLIENT: u32 = 5;
pub const RATE_WINDOW_SECS: u64 = 60;
/// Client ids tracked per window. Past this, new ids wait for the next window.
pub const MAX_TRACKED_CLIENTS: usize = 4096;
/// A zone has at most this many seats.
const MAX_SEATS: u16 = 256;
/// Time one connection has to deliver its request, and again to take the reply.
const IO_LIMIT: Duration = Duration::from_secs(2);
/// Unread request bytes discarded before closing, so the reply is not lost to a
/// connection reset.
const MAX_DISCARD_BYTES: usize = 64 * 1024;
/// Pause after a failed accept, which may repeat at once.
const ACCEPT_RETRY: Duration = Duration::from_millis(100);

/// Proves the caller is the trusted backend. Separate from both token keys.
pub type CallerKey = [u8; 32];

/// How a request reached the service. The code that accepted the connection
/// sets this. It is never read from a header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Channel {
    /// Decrypted by a TLS endpoint inside this process.
    Tls,
    /// Plain HTTP from this address. Refused unless it is loopback.
    Plaintext(IpAddr),
}

/// One request after HTTP parsing. `Debug` hides the credential and the body.
#[derive(Clone, Copy)]
pub struct LoginRequest<'a> {
    pub channel: Channel,
    pub method: &'a str,
    pub path: &'a str,
    pub content_type: Option<&'a str>,
    pub authorization: Option<&'a str>,
    pub body: &'a [u8],
}

impl fmt::Debug for LoginRequest<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LoginRequest")
            .field("channel", &self.channel)
            .field("body_bytes", &self.body.len())
            .finish_non_exhaustive()
    }
}

/// Why a request was refused. Each maps to one status and a fixed message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoginError {
    InsecureChannel,
    MalformedHttp,
    HeadTooLarge,
    Timeout,
    LengthRequired,
    BodyTooLarge,
    NotFound,
    MethodNotAllowed,
    UnsupportedMediaType,
    Unauthorized,
    InvalidBody,
    RateLimited,
    IssueFailed,
}

impl LoginError {
    pub fn status(self) -> u16 {
        self.parts().0
    }

    fn parts(self) -> (u16, &'static str) {
        match self {
            Self::MalformedHttp => (400, "malformed request"),
            Self::InvalidBody => (400, "invalid body"),
            Self::Unauthorized => (401, "unauthorized"),
            Self::InsecureChannel => (403, "TLS required"),
            Self::NotFound => (404, "not found"),
            Self::MethodNotAllowed => (405, "method not allowed"),
            Self::Timeout => (408, "request timed out"),
            Self::LengthRequired => (411, "content length required"),
            Self::BodyTooLarge => (413, "body too large"),
            Self::UnsupportedMediaType => (415, "expected application/json"),
            Self::RateLimited => (429, "too many tokens for this client"),
            Self::HeadTooLarge => (431, "headers too large"),
            Self::IssueFailed => (500, "could not issue a token"),
        }
    }
}

impl fmt::Display for LoginError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.parts().1)
    }
}

impl std::error::Error for LoginError {}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Body {
    client_id: u64,
    /// Missing or null asks for any unclaimed seat.
    seat: Option<u16>,
}

/// What the caller passes on to the player. The token is a bearer credential,
/// so `Debug` leaves it out.
#[derive(Serialize)]
pub struct LoginGrant {
    pub connect_token: String,
    /// Unix seconds. The token opens a connection before this time.
    pub expires_at: u64,
}

impl fmt::Debug for LoginGrant {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LoginGrant")
            .field("expires_at", &self.expires_at)
            .finish_non_exhaustive()
    }
}

/// Counts issues per client id in fixed windows of `RATE_WINDOW_SECS`.
#[derive(Default)]
struct RateLimit {
    window: u64,
    issued: HashMap<u64, u32>,
}

impl RateLimit {
    fn admit(&mut self, client_id: u64, now_secs: u64) -> Result<(), LoginError> {
        let window = now_secs / RATE_WINDOW_SECS;
        // A clock set back must not reopen a window that was already used.
        if window > self.window {
            self.window = window;
            self.issued.clear();
        }
        if self.issued.len() >= MAX_TRACKED_CLIENTS && !self.issued.contains_key(&client_id) {
            return Err(LoginError::RateLimited);
        }
        let count = self.issued.entry(client_id).or_default();
        if *count >= MAX_ISSUES_PER_CLIENT {
            return Err(LoginError::RateLimited);
        }
        *count += 1;
        Ok(())
    }
}

/// Issues connect tokens for one zone to an authenticated caller.
pub struct LoginService {
    issuer: LoginIssuer,
    caller_key: CallerKey,
    zone: SocketAddrV4,
    connect_ttl_secs: i32,
    limit: RateLimit,
}

impl fmt::Debug for LoginService {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LoginService")
            .field("zone", &self.zone)
            .field("connect_ttl_secs", &self.connect_ttl_secs)
            .finish_non_exhaustive()
    }
}

impl LoginService {
    /// `zone` is the address written into every token. Both the handshake and
    /// the seat claim inside it last `connect_ttl_secs`.
    pub fn new(
        issuer: LoginIssuer,
        caller_key: CallerKey,
        zone: SocketAddrV4,
        connect_ttl_secs: i32,
    ) -> Result<Self, String> {
        if !(1..=MAX_CONNECT_TTL_SECS).contains(&connect_ttl_secs) {
            return Err(format!(
                "connect lifetime must be 1..={MAX_CONNECT_TTL_SECS} seconds"
            ));
        }
        if issuer.uses_key(&caller_key) {
            return Err("the caller key must differ from the netcode and seat keys".into());
        }
        Ok(Self {
            issuer,
            caller_key,
            zone,
            connect_ttl_secs,
            limit: RateLimit::default(),
        })
    }

    /// The caller is checked before the body is parsed or counted.
    pub fn handle(
        &mut self,
        request: &LoginRequest,
        now_secs: u64,
    ) -> Result<LoginGrant, LoginError> {
        if matches!(request.channel, Channel::Plaintext(peer) if !peer.is_loopback()) {
            return Err(LoginError::InsecureChannel);
        }
        if request.path != LOGIN_PATH {
            return Err(LoginError::NotFound);
        }
        if request.method != "POST" {
            return Err(LoginError::MethodNotAllowed);
        }
        if !self.authorized(request.authorization) {
            return Err(LoginError::Unauthorized);
        }
        if request.body.len() > MAX_LOGIN_BODY_BYTES {
            return Err(LoginError::BodyTooLarge);
        }
        if !request
            .content_type
            .is_some_and(|kind| kind.eq_ignore_ascii_case("application/json"))
        {
            return Err(LoginError::UnsupportedMediaType);
        }
        let body: Body =
            serde_json::from_slice(request.body).map_err(|_| LoginError::InvalidBody)?;
        if body.seat.is_some_and(|seat| seat >= MAX_SEATS) {
            return Err(LoginError::InvalidBody);
        }
        self.limit.admit(body.client_id, now_secs)?;
        let ttl_secs = u64::from(self.connect_ttl_secs.unsigned_abs());
        let issued = self
            .issuer
            .issue_connect_token(
                self.zone.into(),
                body.seat,
                body.client_id,
                now_secs,
                ttl_secs,
                self.connect_ttl_secs,
            )
            .map_err(|_| LoginError::IssueFailed)?;
        Ok(LoginGrant {
            connect_token: issued.connect_token_hex,
            expires_at: issued.seat_token.expires_at,
        })
    }

    /// `Authorization: Bearer <64 hex digits>`, compared in constant time.
    fn authorized(&self, header: Option<&str>) -> bool {
        let mut presented = CallerKey::default();
        let parsed = header
            .and_then(|value| value.split_once(' '))
            .is_some_and(|(scheme, key)| {
                scheme.eq_ignore_ascii_case("bearer") && unhex_into(key, &mut presented)
            });
        // `blake3::Hash` equality is constant time.
        parsed && blake3::Hash::from(presented) == blake3::Hash::from(self.caller_key)
    }
}

/// Answer one request per connection, one connection at a time, until the
/// process ends. Refuses to start on an address other machines can reach.
pub fn serve_login(listener: &TcpListener, service: &mut LoginService) -> io::Result<()> {
    if !listener.local_addr()?.ip().is_loopback() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "plain HTTP login must listen on loopback",
        ));
    }
    loop {
        match listener.accept() {
            // A caller that hangs up early only loses its own reply.
            Ok((stream, peer)) => drop(answer(stream, peer, service)),
            Err(error) => {
                eprintln!("Login service could not accept a connection: {error}");
                std::thread::sleep(ACCEPT_RETRY);
            }
        }
    }
}

fn answer(mut stream: TcpStream, peer: SocketAddr, service: &mut LoginService) -> io::Result<()> {
    let mut buffer = [0; MAX_HEAD_BYTES + MAX_LOGIN_BODY_BYTES];
    let result = receive(&mut stream, &mut buffer, Channel::Plaintext(peer.ip()))
        .and_then(|request| service.handle(&request, unix_now()));
    let (status, body) = match &result {
        Ok(grant) => (200, serde_json::to_string(grant)?),
        Err(error) => (
            error.status(),
            serde_json::json!({ "error": error.to_string() }).to_string(),
        ),
    };
    // Status only. The request may hold a credential.
    println!("login status={status}");
    stream.set_write_timeout(Some(IO_LIMIT))?;
    stream.write_all(
        format!(
            "HTTP/1.1 {status} {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\
             Cache-Control: no-store\r\nConnection: close\r\n\r\n{body}",
            if status == 200 { "OK" } else { "Refused" },
            body.len()
        )
        .as_bytes(),
    )?;
    stream.shutdown(Shutdown::Write)?;
    discard(&mut stream)
}

/// Read what the caller is still sending, within a time and size limit.
fn discard(stream: &mut TcpStream) -> io::Result<()> {
    let deadline = Instant::now() + IO_LIMIT;
    let mut waste = [0; 4096];
    let mut total = 0;
    while total < MAX_DISCARD_BYTES {
        match read_before(stream, &mut waste, deadline)? {
            0 => break,
            read => total += read,
        }
    }
    Ok(())
}

/// One read that ends at `deadline`. The limit covers the whole request, so a
/// caller sending one byte at a time cannot extend it.
fn read_before(stream: &mut TcpStream, out: &mut [u8], deadline: Instant) -> io::Result<usize> {
    let left = deadline.saturating_duration_since(Instant::now());
    if left.is_zero() {
        return Err(io::ErrorKind::TimedOut.into());
    }
    stream.set_read_timeout(Some(left))?;
    stream.read(out)
}

fn receive<'a>(
    stream: &mut TcpStream,
    buffer: &'a mut [u8; MAX_HEAD_BYTES + MAX_LOGIN_BODY_BYTES],
    channel: Channel,
) -> Result<LoginRequest<'a>, LoginError> {
    let deadline = Instant::now() + IO_LIMIT;
    let mut filled = 0;
    // Learn where the request ends, then parse it once from the full buffer.
    let end = loop {
        if let Some(end) = request_end(&buffer[..filled])?
            && filled >= end
        {
            break end;
        }
        // Never full here: both limits above are checked first.
        match read_before(stream, &mut buffer[filled..], deadline) {
            Ok(0) => return Err(LoginError::MalformedHttp),
            Ok(read) => filled += read,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(_) => return Err(LoginError::Timeout),
        }
    };
    parse(&buffer[..end], channel)
}

/// Total request size in bytes once the headers are complete.
fn request_end(bytes: &[u8]) -> Result<Option<usize>, LoginError> {
    let mut headers = [httparse::EMPTY_HEADER; MAX_HEADERS];
    let mut head = httparse::Request::new(&mut headers);
    let status = head.parse(bytes).map_err(|error| match error {
        httparse::Error::TooManyHeaders => LoginError::HeadTooLarge,
        _ => LoginError::MalformedHttp,
    })?;
    let httparse::Status::Complete(size) = status else {
        return if bytes.len() >= MAX_HEAD_BYTES {
            Err(LoginError::HeadTooLarge)
        } else {
            Ok(None)
        };
    };
    if size > MAX_HEAD_BYTES {
        return Err(LoginError::HeadTooLarge);
    }
    // Chunked bodies are not supported. Taking both framings is how request
    // smuggling starts, so any transfer coding is refused.
    if head
        .headers
        .iter()
        .any(|h| h.name.eq_ignore_ascii_case("transfer-encoding"))
    {
        return Err(LoginError::LengthRequired);
    }
    // Requests without a body, such as GET, still get their exact error.
    let length = match header(head.headers, "content-length")? {
        None => 0,
        Some(text) if !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit()) => {
            // Too many digits for a usize is also too large.
            text.parse().map_err(|_| LoginError::BodyTooLarge)?
        }
        Some(_) => return Err(LoginError::MalformedHttp),
    };
    if length > MAX_LOGIN_BODY_BYTES {
        return Err(LoginError::BodyTooLarge);
    }
    Ok(Some(size + length))
}

fn parse(bytes: &[u8], channel: Channel) -> Result<LoginRequest<'_>, LoginError> {
    let mut headers = [httparse::EMPTY_HEADER; MAX_HEADERS];
    let mut head = httparse::Request::new(&mut headers);
    let Ok(httparse::Status::Complete(size)) = head.parse(bytes) else {
        return Err(LoginError::MalformedHttp);
    };
    Ok(LoginRequest {
        channel,
        method: head.method.ok_or(LoginError::MalformedHttp)?,
        path: head.path.ok_or(LoginError::MalformedHttp)?,
        content_type: header(head.headers, "content-type")?,
        authorization: header(head.headers, "authorization")?,
        body: &bytes[size..],
    })
}

/// The value of a header that may appear once. Repeats are ambiguous.
fn header<'a>(headers: &[httparse::Header<'a>], name: &str) -> Result<Option<&'a str>, LoginError> {
    let mut found = headers.iter().filter(|h| h.name.eq_ignore_ascii_case(name));
    let value = found.next();
    if found.next().is_some() {
        return Err(LoginError::MalformedHttp);
    }
    value
        .map(|h| std::str::from_utf8(h.value).map_err(|_| LoginError::MalformedHttp))
        .transpose()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decode_connect_token_hex;

    const NETCODE: [u8; 32] = [0x6d; 32];
    const SEAT: [u8; 32] = [0x5c; 32];
    const CALLER: CallerKey = [0xab; 32];

    fn service() -> LoginService {
        let zone = SocketAddrV4::new([127, 0, 0, 1].into(), 5000);
        LoginService::new(LoginIssuer::new(NETCODE, SEAT), CALLER, zone, 30).unwrap()
    }

    fn bearer() -> String {
        format!("Bearer {}", "ab".repeat(32))
    }

    fn request<'a>(authorization: &'a str, body: &'a [u8]) -> LoginRequest<'a> {
        LoginRequest {
            channel: Channel::Tls,
            method: "POST",
            path: LOGIN_PATH,
            content_type: Some("application/json"),
            authorization: Some(authorization),
            body,
        }
    }

    #[test]
    fn issues_only_to_the_caller_over_a_safe_channel() {
        let auth = bearer();
        let good = request(&auth, br#"{"client_id":7,"seat":1}"#);
        let now = unix_now();
        let grant = service().handle(&good, now).unwrap();
        assert_eq!(grant.expires_at, now + 30);
        decode_connect_token_hex(&grant.connect_token).unwrap();

        let loopback = Channel::Plaintext([127, 0, 0, 1].into());
        let remote = Channel::Plaintext([192, 0, 2, 1].into());
        let wrong = format!("Bearer {}ac", "ab".repeat(31));
        let short = format!("Bearer {}", "ab".repeat(31));
        let basic = format!("Basic {}", "ab".repeat(32));
        let channel = |channel| LoginRequest { channel, ..good };
        assert!(service().handle(&channel(loopback), now).is_ok());
        let with = |authorization| LoginRequest {
            authorization,
            ..good
        };
        use LoginError::*;
        for (bad, expected) in [
            (channel(remote), InsecureChannel),
            (with(None), Unauthorized),
            (with(Some("")), Unauthorized),
            (with(Some(&wrong)), Unauthorized),
            (with(Some(&short)), Unauthorized),
            (with(Some(&basic)), Unauthorized),
            (
                LoginRequest {
                    method: "GET",
                    ..good
                },
                MethodNotAllowed,
            ),
            (LoginRequest { path: "/", ..good }, NotFound),
            (
                LoginRequest {
                    content_type: None,
                    ..good
                },
                UnsupportedMediaType,
            ),
        ] {
            assert_eq!(service().handle(&bad, now).unwrap_err(), expected);
        }
    }

    #[test]
    fn body_is_strict_and_bounded() {
        let auth = bearer();
        let mut service = service();
        let long = [b' '; MAX_LOGIN_BODY_BYTES + 1];
        for (body, expected) in [
            (&b""[..], LoginError::InvalidBody),
            (b"{}", LoginError::InvalidBody),
            (b"\xff", LoginError::InvalidBody),
            (br#"{"client_id":-1}"#, LoginError::InvalidBody),
            (br#"{"client_id":"1"}"#, LoginError::InvalidBody),
            (br#"{"client_id":1,"seat":256}"#, LoginError::InvalidBody),
            (br#"{"client_id":1,"ttl":9}"#, LoginError::InvalidBody),
            (br#"{"client_id":1,"client_id":2}"#, LoginError::InvalidBody),
            (br#"{"client_id":1} x"#, LoginError::InvalidBody),
            (&long, LoginError::BodyTooLarge),
        ] {
            assert_eq!(
                service.handle(&request(&auth, body), 100).unwrap_err(),
                expected
            );
        }
        // None of those used up the client's allowance.
        assert!(service.limit.issued.is_empty());
        for open in [
            &br#"{"client_id":1}"#[..],
            br#"{"client_id":1,"seat":null}"#,
        ] {
            assert!(service.handle(&request(&auth, open), 100).is_ok());
        }
    }

    #[test]
    fn rate_limit_is_per_client_and_its_memory_is_bounded() {
        let mut limit = RateLimit::default();
        let start = 10 * RATE_WINDOW_SECS;
        for _ in 0..MAX_ISSUES_PER_CLIENT {
            limit.admit(1, start).unwrap();
        }
        assert_eq!(limit.admit(1, start), Err(LoginError::RateLimited));
        // An earlier clock does not reopen the allowance.
        assert_eq!(limit.admit(1, 0), Err(LoginError::RateLimited));
        for id in 2..=MAX_TRACKED_CLIENTS as u64 {
            limit.admit(id, start).unwrap();
        }
        assert_eq!(limit.admit(u64::MAX, start), Err(LoginError::RateLimited));
        limit.admit(2, start).unwrap();
        assert_eq!(limit.issued.len(), MAX_TRACKED_CLIENTS);
        limit.admit(1, start + RATE_WINDOW_SECS).unwrap();
        assert_eq!(limit.issued.len(), 1);
    }

    #[test]
    fn framing_accepts_one_length_and_no_transfer_coding() {
        let end = |head: &str| request_end(head.as_bytes());
        let post = |headers: &str| end(&format!("POST / HTTP/1.1\r\n{headers}\r\n"));
        assert_eq!(end("POST / HT"), Ok(None));
        assert_eq!(end("GET / HTTP/1.1\r\n\r\n"), Ok(Some(18)));
        assert_eq!(post("Content-Length: 5\r\n"), Ok(Some(17 + 19 + 2 + 5)));
        use LoginError::*;
        for (headers, expected) in [
            ("Content-Length: 5\r\ncontent-length: 5\r\n", MalformedHttp),
            ("Content-Length: +5\r\n", MalformedHttp),
            ("Content-Length: -5\r\n", MalformedHttp),
            ("Content-Length: 257\r\n", BodyTooLarge),
            (
                "Content-Length: 99999999999999999999999999\r\n",
                BodyTooLarge,
            ),
            ("Transfer-Encoding: chunked\r\n", LengthRequired),
            (
                "Content-Length: 5\r\nTransfer-Encoding: chunked\r\n",
                LengthRequired,
            ),
        ] {
            assert_eq!(post(headers), Err(expected), "{headers}");
        }
        let filler = "X: y\r\n";
        assert_eq!(post(&filler.repeat(MAX_HEADERS + 1)), Err(HeadTooLarge));
        let unfinished = format!("GET / HTTP/1.1\r\nX: {}", "y".repeat(MAX_HEAD_BYTES));
        assert_eq!(end(&unfinished), Err(HeadTooLarge));
    }

    #[test]
    fn debug_and_errors_hide_every_credential() {
        let auth = bearer();
        let mut service = service();
        let good = request(&auth, br#"{"client_id":7}"#);
        let grant = service.handle(&good, unix_now()).unwrap();
        let issuer = LoginIssuer::new(NETCODE, SEAT);
        let zone = SocketAddr::from(([127, 0, 0, 1], 5000));
        let issued = issuer
            .issue_connect_token(zone, None, 7, 100, 30, 30)
            .unwrap();
        let text = format!(
            "{service:?} {good:?} {grant:?} {issuer:?} {issued:?} {:?}",
            issued.seat_token
        );
        let mac = &issued.seat_token.to_bytes()[34..];
        for secret in [
            "ab".repeat(4),
            "6d".repeat(4),
            "5c".repeat(4),
            grant.connect_token,
            issued.connect_token_hex,
            // Derived `Debug` would print keys as lists of decimal bytes.
            "171, 171".into(),
            "109, 109".into(),
            "92, 92".into(),
            format!("{mac:?}"),
        ] {
            assert!(!text.contains(&secret), "{text}");
        }
    }

    #[test]
    fn a_caller_key_that_is_also_a_token_key_is_refused() {
        let zone = SocketAddrV4::new([127, 0, 0, 1].into(), 5000);
        let make =
            |caller, ttl| LoginService::new(LoginIssuer::new(NETCODE, SEAT), caller, zone, ttl);
        assert!(make(NETCODE, 30).is_err() && make(SEAT, 30).is_err());
        assert!(make(CALLER, 0).is_err() && make(CALLER, MAX_CONNECT_TTL_SECS + 1).is_err());
        assert!(make(CALLER, MAX_CONNECT_TTL_SECS).is_ok());
    }
}
