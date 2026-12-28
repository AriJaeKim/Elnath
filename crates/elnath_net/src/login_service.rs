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
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::fmt;
use std::hash::Hash;
use std::io::{self, Read, Write};
use std::net::{IpAddr, Shutdown, SocketAddr, SocketAddrV4, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

/// The only route.
pub const LOGIN_PATH: &str = "/v1/connect-token";
/// Largest accepted JSON body, in bytes.
pub const MAX_LOGIN_BODY_BYTES: usize = 256;
/// Largest accepted request line and headers, in bytes.
const MAX_HEAD_BYTES: usize = 4096;
const MAX_HEADERS: usize = 32;
/// Tokens one client id may be issued per window (GCRA burst capacity).
pub const MAX_ISSUES_PER_CLIENT: u32 = 5;
pub const RATE_WINDOW_SECS: u64 = 60;
/// Steady-state GCRA emission interval per token (`RATE_WINDOW_SECS / MAX_ISSUES_PER_CLIENT`).
const EMISSION_INTERVAL_SECS: u64 = RATE_WINDOW_SECS / MAX_ISSUES_PER_CLIENT as u64;
const _: () = assert!(
    EMISSION_INTERVAL_SECS > 0
        && EMISSION_INTERVAL_SECS * MAX_ISSUES_PER_CLIENT as u64 == RATE_WINDOW_SECS
);
/// Maximum client entries retained in memory. Expired and lowest-pressure LRU
/// entries are evicted rather than locking out new callers.
pub const MAX_TRACKED_CLIENTS: usize = 4096;
/// Maximum expired entries reclaimed per admission to bound per-request work.
const EXPIRED_RECLAIM_BATCH: usize = 8;
/// Bounded worker threads handling concurrent TCP connections.
const LOGIN_WORKERS: usize = 16;
/// Bounded queue of accepted TCP connections waiting for a worker.
const MAX_PENDING_CONNS: usize = 64;
/// A zone has at most this many seats.
const MAX_SEATS: u16 = 256;
/// Time one connection has to deliver its request, and again to take the reply.
const IO_LIMIT: Duration = Duration::from_secs(2);
/// Unread request bytes discarded before closing, so the reply is not lost to a
/// connection reset.
const MAX_DISCARD_BYTES: usize = 64 * 1024;
/// Pause after a failed accept, which may repeat at once.
const ACCEPT_RETRY: Duration = Duration::from_millis(100);
/// Brief pause between polls when a caller passes a non-blocking listener.
const ACCEPT_POLL: Duration = Duration::from_millis(10);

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

/// Bounded per-key GCRA (Generic Cell Rate Algorithm) limiter.
///
/// Tracks each key's theoretical arrival time (`tat`, in integer seconds) and
/// evicts expired entries first, then the lowest-`tat` / least-recently-used
/// entry when at `MAX_TRACKED_CLIENTS` so floods of distinct spoofed keys can
/// never globally lock out legitimate callers while keeping memory bounded.
struct RateLimit<K = u64> {
    last_now: u64,
    next_seq: u64,
    /// `key -> (tat, lru_seq)`.
    entries: HashMap<K, (u128, u64)>,
    /// Ordered by `(tat, lru_seq)` so expired entries (`tat <= now`) are always
    /// at the front, followed by the lowest-pressure / least-recently-used key.
    expiry: BTreeMap<(u128, u64), K>,
}

impl<K> Default for RateLimit<K> {
    fn default() -> Self {
        Self {
            last_now: 0,
            next_seq: 0,
            entries: HashMap::new(),
            expiry: BTreeMap::new(),
        }
    }
}

impl<K: Copy + Eq + Hash> RateLimit<K> {
    #[cfg(test)]
    fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.entries.len()
    }

    fn reclaim_expired(&mut self, now: u128, limit: usize) {
        let mut reclaimed = 0;
        while reclaimed < limit {
            let Some((&(tat, _), _)) = self.expiry.first_key_value() else {
                break;
            };
            if tat > now {
                break;
            }
            if let Some((_, key)) = self.expiry.pop_first() {
                self.entries.remove(&key);
                reclaimed += 1;
            }
        }
    }

    fn admit(&mut self, key: K, now_secs: u64) -> Result<(), LoginError> {
        // A clock set back must not reopen an allowance that was already spent.
        let now_u64 = now_secs.max(self.last_now);
        self.last_now = now_u64;
        let now = u128::from(now_u64);
        let emission = u128::from(EMISSION_INTERVAL_SECS);
        let window = u128::from(RATE_WINDOW_SECS);

        self.reclaim_expired(now, EXPIRED_RECLAIM_BATCH);

        if let Some(&(old_tat, old_seq)) = self.entries.get(&key) {
            let base = old_tat.max(now);
            let new_tat = base + emission;
            if new_tat > now + window {
                return Err(LoginError::RateLimited);
            }
            self.expiry.remove(&(old_tat, old_seq));
            let seq = self.next_seq;
            self.next_seq = self.next_seq.wrapping_add(1);
            self.entries.insert(key, (new_tat, seq));
            self.expiry.insert((new_tat, seq), key);
            return Ok(());
        }

        while self.entries.len() >= MAX_TRACKED_CLIENTS {
            let Some((_, evicted)) = self.expiry.pop_first() else {
                break;
            };
            self.entries.remove(&evicted);
        }

        let new_tat = now + emission;
        let seq = self.next_seq;
        self.next_seq = self.next_seq.wrapping_add(1);
        self.entries.insert(key, (new_tat, seq));
        self.expiry.insert((new_tat, seq), key);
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

struct PendingQueue {
    conns: VecDeque<(TcpStream, SocketAddr)>,
    closed: bool,
}

/// Plain HTTP must not listen where other machines can reach it.
fn require_loopback(listen: SocketAddr) -> io::Result<()> {
    if listen.ip().is_loopback() {
        return Ok(());
    }
    Err(io::Error::new(
        io::ErrorKind::InvalidInput,
        "plain HTTP login must listen on loopback",
    ))
}

/// Answer one request per connection across a bounded worker pool until the
/// process ends. Refuses to start on an address other machines can reach.
pub fn serve_login(listener: &TcpListener, service: &mut LoginService) -> io::Result<()> {
    let never = AtomicBool::new(false);
    serve_login_until(listener, service, &never)
}

/// Answer one request per connection across a bounded worker pool until
/// `shutdown` is set. Callers using a blocking `listener` should perform a
/// wake-up loopback connect after setting `shutdown` so `accept` returns
/// promptly; all pending sockets are then dropped and every worker thread is
/// joined before returning `Ok(())`.
pub(crate) fn serve_login_until(
    listener: &TcpListener,
    service: &mut LoginService,
    shutdown: &AtomicBool,
) -> io::Result<()> {
    require_loopback(listener.local_addr()?)?;
    let queue = Mutex::new(PendingQueue {
        conns: VecDeque::with_capacity(MAX_PENDING_CONNS),
        closed: false,
    });
    let wake = Condvar::new();
    let close_queue = || {
        {
            let mut state = queue.lock().unwrap_or_else(PoisonError::into_inner);
            state.closed = true;
            state.conns.clear();
        }
        wake.notify_all();
    };
    let service = Mutex::new(service);
    std::thread::scope(|scope| {
        for idx in 0..LOGIN_WORKERS {
            let spawn = std::thread::Builder::new()
                .name(format!("elnath-login-{idx}"))
                .spawn_scoped(scope, || {
                    loop {
                        let next = {
                            let mut state = queue.lock().unwrap_or_else(PoisonError::into_inner);
                            while state.conns.is_empty() && !state.closed {
                                state = wake.wait(state).unwrap_or_else(PoisonError::into_inner);
                            }
                            if state.closed {
                                break;
                            }
                            state.conns.pop_front()
                        };
                        if let Some((stream, peer)) = next {
                            // A caller that hangs up early only loses its own reply.
                            drop(answer(stream, peer, &service));
                        }
                    }
                });
            if let Err(error) = spawn {
                close_queue();
                return Err(error);
            }
        }
        while !shutdown.load(Ordering::Acquire) {
            match listener.accept() {
                Ok((stream, peer)) => {
                    if shutdown.load(Ordering::Acquire) {
                        drop(stream);
                        break;
                    }
                    let mut state = queue.lock().unwrap_or_else(PoisonError::into_inner);
                    if state.conns.len() < MAX_PENDING_CONNS {
                        state.conns.push_back((stream, peer));
                        wake.notify_one();
                    } else {
                        // Shed excess connections immediately rather than blocking
                        // the accept loop or growing the queue without bound.
                        drop(stream);
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    if shutdown.load(Ordering::Acquire) {
                        break;
                    }
                    std::thread::sleep(ACCEPT_POLL);
                }
                Err(error) => {
                    if shutdown.load(Ordering::Acquire) {
                        break;
                    }
                    eprintln!("Login service could not accept a connection: {error}");
                    std::thread::sleep(ACCEPT_RETRY);
                }
            }
        }
        close_queue();
        Ok(())
    })
}

fn answer(
    mut stream: TcpStream,
    peer: SocketAddr,
    service: &Mutex<&mut LoginService>,
) -> io::Result<()> {
    let mut buffer = [0; MAX_HEAD_BYTES + MAX_LOGIN_BODY_BYTES];
    // Perform all socket reads and writes outside the service mutex so a single
    // stalled TCP peer cannot starve concurrent login requests.
    let result =
        receive(&mut stream, &mut buffer, Channel::Plaintext(peer.ip())).and_then(|request| {
            let mut guard = service.lock().unwrap_or_else(PoisonError::into_inner);
            guard.handle(&request, unix_now())
        });
    let timed_out = matches!(result, Err(LoginError::Timeout));
    let (status, body) = match &result {
        Ok(grant) => (200, serde_json::to_string(grant)?),
        Err(error) => (
            error.status(),
            serde_json::json!({ "error": error.to_string() }).to_string(),
        ),
    };
    // Status only. The request may hold a credential.
    println!("login status={status}");
    let reply = format!(
        "HTTP/1.1 {status} {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\
         Cache-Control: no-store\r\nConnection: close\r\n\r\n{body}",
        if status == 200 { "OK" } else { "Refused" },
        body.len()
    );
    write_before(&mut stream, reply.as_bytes(), Instant::now() + IO_LIMIT)?;
    stream.shutdown(Shutdown::Write)?;
    if !timed_out {
        discard(&mut stream)?;
    }
    Ok(())
}

/// Write the whole reply before `deadline`, so a peer that stops reading cannot
/// hold a worker past `IO_LIMIT`.
fn write_before(stream: &mut TcpStream, mut bytes: &[u8], deadline: Instant) -> io::Result<()> {
    while !bytes.is_empty() {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(io::ErrorKind::TimedOut.into());
        }
        stream.set_write_timeout(Some(left))?;
        match stream.write(bytes) {
            Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
            Ok(written) => bytes = &bytes[written..],
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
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
    use std::sync::Arc;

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
        assert!(service.limit.is_empty());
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
        // Flood past capacity: memory stays strictly bounded and no global lockout occurs.
        for id in 2..=(MAX_TRACKED_CLIENTS as u64 + 1_000) {
            limit.admit(id, start).unwrap();
            assert!(limit.len() <= MAX_TRACKED_CLIENTS);
        }
        assert_eq!(limit.len(), MAX_TRACKED_CLIENTS);
        // The exhausted abuser (higher TAT) was not evicted by one-shot spoofed keys.
        assert_eq!(limit.admit(1, start), Err(LoginError::RateLimited));
        // A fresh legitimate client is still admitted immediately.
        limit.admit(u64::MAX, start).unwrap();
        assert_eq!(limit.len(), MAX_TRACKED_CLIENTS);
        // Once the full window passes, client 1's allowance is restored.
        limit.admit(1, start + RATE_WINDOW_SECS).unwrap();
    }

    #[test]
    fn spoofed_ip_flood_past_capacity_never_causes_global_lockout() {
        let mut limit = RateLimit::<IpAddr>::default();
        let start = 100 * RATE_WINDOW_SECS;
        let legit = IpAddr::from([198, 51, 100, 42]);
        let abuser = IpAddr::from([203, 0, 113, 99]);

        // Exhaust the abuser's full burst first.
        for _ in 0..MAX_ISSUES_PER_CLIENT {
            limit.admit(abuser, start).unwrap();
        }
        assert_eq!(limit.admit(abuser, start), Err(LoginError::RateLimited));

        // Flood 5,000+ distinct spoofed IPv4 addresses within the same second.
        for i in 0..5_500u32 {
            let ip = IpAddr::from([
                10,
                ((i >> 16) & 0xff) as u8,
                ((i >> 8) & 0xff) as u8,
                (i & 0xff) as u8,
            ]);
            limit.admit(ip, start).unwrap();
            assert!(limit.len() <= MAX_TRACKED_CLIENTS);
            assert_eq!(limit.entries.len(), limit.expiry.len());
        }
        assert_eq!(limit.len(), MAX_TRACKED_CLIENTS);

        // Fresh legitimate IP is admitted with its full burst despite the flood.
        for _ in 0..MAX_ISSUES_PER_CLIENT {
            limit.admit(legit, start).unwrap();
        }
        assert_eq!(limit.admit(legit, start), Err(LoginError::RateLimited));
        // The earlier abuser remains rate-limited (highest TAT kept intact).
        assert_eq!(limit.admit(abuser, start), Err(LoginError::RateLimited));

        // Once the spoofed entries expire (after one emission interval), fresh
        // legitimate IPs reclaim expired slots cleanly.
        let after_expiry = start + EMISSION_INTERVAL_SECS;
        let fresh_legit = IpAddr::from([198, 51, 100, 77]);
        limit.admit(fresh_legit, after_expiry).unwrap();
        assert!(limit.len() <= MAX_TRACKED_CLIENTS);
        assert_eq!(limit.entries.len(), limit.expiry.len());
    }

    #[test]
    fn gcra_enforces_per_ip_burst_and_steady_rate_caps_accurately() {
        let mut limit = RateLimit::<IpAddr>::default();
        let ip = IpAddr::from([192, 0, 2, 15]);
        let t0 = 1_000;

        // Burst cap: exactly MAX_ISSUES_PER_CLIENT (5) admitted immediately at t0.
        for _ in 0..MAX_ISSUES_PER_CLIENT {
            limit.admit(ip, t0).unwrap();
        }
        assert_eq!(limit.admit(ip, t0), Err(LoginError::RateLimited));

        // Steady-state pacing: rejected right before emission interval, admitted right at it.
        assert_eq!(
            limit.admit(ip, t0 + EMISSION_INTERVAL_SECS - 1),
            Err(LoginError::RateLimited)
        );
        limit.admit(ip, t0 + EMISSION_INTERVAL_SECS).unwrap();
        // A second immediate call at the same second is rejected (no 2x boundary burst).
        assert_eq!(
            limit.admit(ip, t0 + EMISSION_INTERVAL_SECS),
            Err(LoginError::RateLimited)
        );

        // Sustained steady rate: 1 token every EMISSION_INTERVAL_SECS over 2 full windows.
        let mut now = t0 + EMISSION_INTERVAL_SECS;
        for _ in 0..(2 * MAX_ISSUES_PER_CLIENT) {
            now += EMISSION_INTERVAL_SECS;
            assert_eq!(limit.admit(ip, now - 1), Err(LoginError::RateLimited));
            limit.admit(ip, now).unwrap();
            assert_eq!(limit.admit(ip, now), Err(LoginError::RateLimited));
        }

        // After a full quiet window, the entire burst capacity is replenished.
        let quiet = now + RATE_WINDOW_SECS;
        for _ in 0..MAX_ISSUES_PER_CLIENT {
            limit.admit(ip, quiet).unwrap();
        }
        assert_eq!(limit.admit(ip, quiet), Err(LoginError::RateLimited));

        // Extreme timestamp near u64::MAX does not overflow GCRA arithmetic.
        let mut hi = RateLimit::<IpAddr>::default();
        for _ in 0..MAX_ISSUES_PER_CLIENT {
            hi.admit(ip, u64::MAX).unwrap();
        }
        assert_eq!(hi.admit(ip, u64::MAX), Err(LoginError::RateLimited));
    }

    /// Checks addresses without binding them: a wildcard listener makes Windows
    /// Defender Firewall prompt for each newly built test binary.
    #[test]
    fn a_listen_address_other_machines_can_reach_is_refused() {
        for reachable in ["0.0.0.0:80", "[::]:80", "192.0.2.1:80", "[2001:db8::1]:80"] {
            let error = require_loopback(reachable.parse().unwrap()).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidInput, "{reachable}");
        }
        for local in ["127.0.0.1:80", "[::1]:80"] {
            require_loopback(local.parse().unwrap()).unwrap();
        }
    }

    #[test]
    fn stalled_tcp_peer_does_not_starve_concurrent_login_requests() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let mut svc = service();
        let shutdown = Arc::new(AtomicBool::new(false));
        let server_shutdown = Arc::clone(&shutdown);
        let server_thread =
            std::thread::spawn(move || serve_login_until(&listener, &mut svc, &server_shutdown));

        // Open multiple stalled TCP peers that never finish sending headers.
        let mut stalled = Vec::new();
        for _ in 0..4 {
            let mut peer = TcpStream::connect(addr).unwrap();
            peer.write_all(b"POST /v1/connect-token HTTP/1.1\r\n")
                .unwrap();
            stalled.push(peer);
        }

        // A legitimate login request must complete well before IO_LIMIT (2 s).
        let started = Instant::now();
        let body = r#"{"client_id":42,"seat":0}"#;
        let req = format!(
            "POST {LOGIN_PATH} HTTP/1.1\r\nHost: localhost\r\nAuthorization: {}\r\n\
             Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            bearer(),
            body.len()
        );
        let mut legit = TcpStream::connect(addr).unwrap();
        legit
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        legit.write_all(req.as_bytes()).unwrap();
        let mut reply = String::new();
        let read_result = legit.read_to_string(&mut reply);
        let elapsed = started.elapsed();

        // Shut down cleanly before asserting so no listener, worker thread, or
        // socket leaks even if an assertion below fails.
        drop(legit);
        drop(stalled);
        shutdown.store(true, Ordering::Release);
        let wake = TcpStream::connect(addr);
        let serve_result = server_thread
            .join()
            .expect("login listener thread panicked");
        drop(wake);

        read_result.unwrap();
        serve_result.unwrap();
        assert!(reply.starts_with("HTTP/1.1 200 OK\r\n"), "{reply}");
        assert!(
            elapsed < IO_LIMIT / 2,
            "stalled peers starved legitimate login: elapsed={elapsed:?}, IO_LIMIT={IO_LIMIT:?}"
        );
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
