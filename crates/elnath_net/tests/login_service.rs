//! The login service over loopback HTTP, then a zone that shares only its
//! keys: issue, connect, revoke, close. Keep all Lightyear apps on one test
//! thread. The other tests use only HTTP or the CLI.
mod common;

use common::{
    KEY, SEATS, addr, hamlet, manual,
    udp::{Udp, free_port},
};
use elnath_net::*;
use elnath_sim::RegionIntent;
use std::io::{Read, Write};
use std::net::{Shutdown, SocketAddr, SocketAddrV4, TcpListener, TcpStream};
use std::time::Duration;

const CALLER: CallerKey = [0xab; 32];
/// Only a failed test waits this long.
const REPLY_LIMIT: Duration = Duration::from_secs(30);

/// The service on its own thread, as it would be in its own process. The
/// thread ends with the test process.
fn start(zone_port: u16) -> SocketAddr {
    let listener = TcpListener::bind(addr(0)).unwrap();
    let address = listener.local_addr().unwrap();
    let zone = SocketAddrV4::new([127, 0, 0, 1].into(), zone_port);
    let mut service = LoginService::new(LoginIssuer::new(KEY, SEATS), CALLER, zone, 30).unwrap();
    std::thread::spawn(move || serve_login(&listener, &mut service));
    address
}

/// Send raw bytes and return the status and body.
fn send(service: SocketAddr, request: &[u8]) -> (u16, String) {
    let mut stream = TcpStream::connect(service).unwrap();
    stream.set_read_timeout(Some(REPLY_LIMIT)).unwrap();
    stream.write_all(request).unwrap();
    let mut reply = String::new();
    stream.read_to_string(&mut reply).unwrap();
    let (head, body) = reply.split_once("\r\n\r\n").unwrap();
    assert!(head.contains("Cache-Control: no-store"), "{head}");
    assert!(head.contains(&format!("Content-Length: {}", body.len())));
    let status = head.split(' ').nth(1).unwrap().parse().unwrap();
    (status, body.to_owned())
}

fn post(key: &str, body: &str) -> Vec<u8> {
    format!(
        "POST {LOGIN_PATH} HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {key}\r\n\
         Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    )
    .into_bytes()
}

fn login(service: SocketAddr, client_id: u64, seat: u16) -> ConnectToken {
    let body = format!(r#"{{"client_id":{client_id},"seat":{seat}}}"#);
    let (status, reply) = send(service, &post(&"ab".repeat(32), &body));
    assert_eq!(status, 200, "{reply}");
    let reply: serde_json::Value = serde_json::from_str(&reply).unwrap();
    let token = decode_connect_token_hex(reply["connect_token"].as_str().unwrap()).unwrap();
    assert_eq!(
        reply["expires_at"].as_u64().unwrap().abs_diff(unix_now()) / 31,
        0
    );
    token
}

#[test]
fn a_token_from_the_service_connects_until_it_is_revoked() {
    let port = free_port();
    let service = start(port);
    let mut udp = Udp::from_app(server(hamlet(2), KEY, SEATS, Some(addr(port))), port, KEY);
    for (id, seat) in [(70, 0), (71, 1)] {
        // The client holds nothing but the token.
        let mut app = manual(client());
        join_udp(&mut app, Authentication::Token(login(service, id, seat))).unwrap();
        udp.clients.push(app);
        let who = udp.clients.len() - 1;
        udp.until("seat", |net| net.seated(who).is_some());
        assert_eq!(udp.seated(who).unwrap().0, seat);
    }

    // The operator only knows the client id, so a cutoff revokes its token.
    let cutoff = unix_now() + 1;
    let mut zone = udp.server.world_mut().resource_mut::<ZoneServer>();
    zone.revoke_client(70, cutoff).unwrap();
    udp.server.update();
    assert!(!udp.zone().connected(0) && udp.zone().connected(1));
    assert_eq!(udp.zone().metrics().revoked_connections, 1);
    assert_eq!(udp.zone().slot(PeerId::Netcode(70)), Some(0));

    // Only the player whose token still stands can move.
    let before = [0, 1].map(|slot| udp.actor(slot));
    let walk = RegionIntent::Move([0, 0, 75]);
    submit(&mut udp.clients[0], walk, 20).unwrap();
    let seq = submit(&mut udp.clients[1], walk, 20).unwrap();
    assert_eq!(udp.finish(1, seq), Ok(()));
    assert_eq!(udp.actor(0), before[0]);
    assert_ne!(udp.actor(1), before[1]);
}

#[test]
fn hostile_requests_get_a_fixed_error_and_the_service_keeps_answering() {
    let service = start(5000);
    let key = "ab".repeat(32);
    let body = r#"{"client_id":7}"#;
    let marker = "cd".repeat(32);
    let padded = format!("{body}{}", " ".repeat(MAX_LOGIN_BODY_BYTES));
    let long_header = format!("GET / HTTP/1.1\r\nX: {}\r\n\r\n", "y".repeat(20_000));
    for (request, status) in [
        (post(&marker, body), 401),
        (post(&key, &format!(r#"{{"client_id":"{marker}"}}"#)), 400),
        (post(&key, &padded), 413),
        (
            b"\x16\x03\x01\x00\xa5\x01\x00\x00\xa1\r\n\r\n".to_vec(),
            400,
        ),
        (b"GET / HTTP/1.1\r\n\r\n".to_vec(), 404),
        (long_header.into_bytes(), 431),
    ] {
        let (got, reply) = send(service, &request);
        assert_eq!(got, status, "{reply}");
        assert!(!reply.contains(&marker) && !reply.contains(&key));
    }
    // Hanging up early, before or inside a request, costs nobody else.
    drop(TcpStream::connect(service).unwrap());
    let mut cut = TcpStream::connect(service).unwrap();
    cut.write_all(b"POST / HTTP/1.1\r\nContent-").unwrap();
    cut.shutdown(Shutdown::Write).unwrap();
    // A silent caller is dropped at the request time limit.
    let mut silent = TcpStream::connect(service).unwrap();
    silent.set_read_timeout(Some(REPLY_LIMIT)).unwrap();
    let mut reply = String::new();
    silent.read_to_string(&mut reply).unwrap();
    assert!(reply.starts_with("HTTP/1.1 408 "), "{reply}");

    for _ in 0..MAX_ISSUES_PER_CLIENT {
        login(service, 8, 0);
    }
    // The sixth is refused unless a window boundary passed in between.
    let sixth = send(service, &post(&key, r#"{"client_id":8}"#)).0;
    assert!([200, 429].contains(&sixth));
    login(service, 9, 0);
}

#[test]
fn a_listener_other_machines_can_reach_is_refused() {
    let listener = TcpListener::bind(("0.0.0.0", 0)).unwrap();
    let zone = SocketAddrV4::new([127, 0, 0, 1].into(), 5000);
    let mut service = LoginService::new(LoginIssuer::new(KEY, SEATS), CALLER, zone, 30).unwrap();
    let error = serve_login(&listener, &mut service).unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);
}

/// The real binary, with every key in a file.
#[test]
fn the_binary_serves_tokens_and_prints_no_credential() {
    let dir = std::env::temp_dir().join(format!("elnath-login-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let keys = [("net", "07"), ("seat", "09"), ("caller", "ab")];
    for (name, byte) in keys {
        std::fs::write(dir.join(name), byte.repeat(32)).unwrap();
    }
    let listen = TcpListener::bind(addr(0)).unwrap().local_addr().unwrap();
    let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_elnath_server"))
        .current_dir(&dir)
        .args(["--serve-login", &listen.to_string()])
        .args(["--addr", "127.0.0.1:5000", "--caller-key-file", "caller"])
        .args(["--netcode-key-file", "net", "--seat-key-file", "seat"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    // Nothing below may panic before the child is killed.
    let outcome = std::panic::catch_unwind(|| {
        let up = (0..600).any(|_| {
            std::thread::sleep(Duration::from_millis(50));
            TcpStream::connect(listen).is_ok()
        });
        assert!(up, "the login service did not start");
        let refused = send(listen, &post(&"cd".repeat(32), r#"{"client_id":7}"#));
        assert_eq!(refused.0, 401);
        encode_connect_token_hex(&login(listen, 7, 1)).unwrap()
    });
    child.kill().unwrap();
    let out = child.wait_with_output().unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
    let token = outcome.unwrap();
    let logs = String::from_utf8([out.stdout, out.stderr].concat()).unwrap();
    assert!(logs.contains("login status=401") && logs.contains("login status=200"));
    for secret in [token, "cd".repeat(32)]
        .into_iter()
        .chain(keys.map(|(_, byte)| byte.repeat(32)))
    {
        assert!(!logs.contains(&secret), "a credential was printed");
    }
}
