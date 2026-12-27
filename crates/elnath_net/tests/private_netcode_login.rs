//! Keep all Lightyear apps on one test thread. Other tests only use the codec or CLI.
mod common;

use bevy_app::App;
use common::{KEY, SEATS, addr, hamlet, manual};
use elnath_net::*;
use elnath_sim::RegionIntent;
use lightyear::netcode::CONNECT_TOKEN_BYTES;
use std::net::{SocketAddr, UdpSocket};
use std::process::Command;
use std::time::Duration;

fn issue(address: SocketAddr, id: u64, seat_key: SeatKey) -> IssuedConnectToken {
    LoginIssuer::new(KEY, seat_key)
        .issue_connect_token(address, Some(1), id, unix_now(), 600, 30)
        .unwrap()
}

// No long-lived key is supplied to the client.
fn join(hex: &str) -> App {
    let mut app = manual(client());
    let token = decode_connect_token_hex(hex).unwrap();
    join_udp(&mut app, Authentication::Token(token)).unwrap();
    app
}

fn zone(server: &App) -> &ZoneServer {
    server.world().resource::<ZoneServer>()
}

fn pump(server: &mut App, client: &mut App) {
    client.update();
    server.update();
    std::thread::sleep(Duration::from_millis(1));
}

fn until(server: &mut App, client: &mut App, done: impl Fn(&ZoneView) -> bool) -> ZoneView {
    for _ in 0..600 {
        pump(server, client);
        let view = ZoneView::read(client);
        if done(&view) {
            return view;
        }
    }
    panic!("timed out waiting for replicated zone state");
}

fn refused(server: &mut App, hex: &str, expected: Option<Refusal>) {
    let before = zone(server).metrics().total_received_bytes;
    let count = zone(server).refused();
    let mut client = join(hex);
    for _ in 0..120 {
        pump(server, &mut client);
        let view = ZoneView::read(&mut client);
        assert!(view.owner.is_none() && view.stamp.is_none() && view.poses.is_empty());
    }
    // Prove requests reached the zone. Only a valid outer token reaches admission.
    let zone = zone(server);
    assert!(zone.metrics().total_received_bytes > before);
    assert_eq!(zone.metrics().connected_clients, 0);
    assert_eq!(zone.refused(), count + u64::from(expected.is_some()));
    if let Some(reason) = expected {
        assert_eq!(zone.refusals().last().unwrap().1, reason);
    }
}

#[test]
fn private_udp_rejects_bad_handshakes_then_seats_moves_and_converges() {
    let address = UdpSocket::bind(addr(0)).unwrap().local_addr().unwrap();
    let mut server = manual(server(hamlet(2), KEY, SEATS, Some(address)));
    server.world_mut().resource_mut::<ZoneServer>().pause(true);
    server.update();
    let saved = zone(&server).atlas().save().unwrap();
    let frames = zone(&server).frames().clone();

    let valid = issue(address, 11, SEATS).seat_token;
    valid.verify(&SEATS, 11, unix_now()).unwrap();
    let Authentication::Token(public) = credentials(address, LOOPBACK_KEY, &valid).unwrap() else {
        unreachable!()
    };
    refused(
        &mut server,
        &encode_connect_token_hex(&public).unwrap(),
        None,
    );

    // A private key that is not the zone's fails even with the right seat key.
    let wrong_key = LoginIssuer::new([8; 32], SEATS)
        .issue_connect_token(address, Some(1), 15, unix_now(), 600, 30)
        .unwrap();
    refused(&mut server, &wrong_key.connect_token_hex, None);

    // Byte 100 is inside Lightyear's encrypted private data.
    let mut altered = issue(address, 12, SEATS).connect_token_hex.into_bytes();
    altered[200] = if altered[200] == b'0' { b'1' } else { b'0' };
    refused(&mut server, std::str::from_utf8(&altered).unwrap(), None);
    refused(
        &mut server,
        &issue(address, 13, [4; 32]).connect_token_hex,
        Some(Refusal::Forged),
    );
    assert_eq!(zone(&server).atlas().save().unwrap(), saved);
    assert_eq!(zone(&server).frames(), &frames);
    assert!(zone(&server).fault().is_none());

    server.world_mut().resource_mut::<ZoneServer>().pause(false);
    let mut client = join(&issue(address, 14, SEATS).connect_token_hex);
    let first = until(&mut server, &mut client, |v| v.me().is_some());
    assert_eq!(first.owner.as_ref().unwrap().slot, 1);
    assert!(zone(&server).connected(1) && !zone(&server).connected(0));
    let start = first.me().unwrap();
    let seq = submit(&mut client, RegionIntent::Move([0, 0, 75]), 20).unwrap();
    until(&mut server, &mut client, |v| {
        v.owner
            .as_ref()
            .is_some_and(|o| o.seq == seq && o.remaining == 0)
    });
    server.world_mut().resource_mut::<ZoneServer>().pause(true);
    let stamp = ZoneStamp {
        bridge: zone(&server).atlas().bridge(),
        tick: zone(&server).atlas().tick(),
        digest: zone(&server).atlas().digest().unwrap(),
        rules_digest: zone(&server).atlas().rules_digest(),
        world_id: zone(&server).world_id(),
        world_generation: zone(&server).world_generation(),
    };
    let truth = zone(&server).visible_to(1);
    let last = until(&mut server, &mut client, |v| {
        v.stamp.as_ref() == Some(&stamp) && v.poses == truth
    });
    assert_eq!(last.me().unwrap().0[2], start.0[2] + 1500);
    assert_eq!(
        replay(hamlet(2), zone(&server).frames())
            .unwrap()
            .digest()
            .unwrap(),
        stamp.digest
    );
}

#[test]
fn codec_requires_canonical_unexpired_protocol_five_tokens() {
    let issued = issue(addr(5000), 1, SEATS);
    let hex = issued.connect_token_hex;
    assert_eq!(hex.len(), 2 * CONNECT_TOKEN_BYTES);
    let token = decode_connect_token_hex(&hex.to_uppercase()).unwrap();
    assert_eq!(encode_connect_token_hex(&token).unwrap(), hex);
    assert_eq!(loopback_connect_addr(&token).unwrap().port(), 5000);
    for end in ["\n", "\r\n"] {
        assert!(decode_connect_token_hex(&format!("{hex}{end}")).is_ok());
    }
    for bad in [
        format!(" {hex}"),
        format!("\t{hex}"),
        format!("\n{hex}"),
        format!("{hex} "),
        format!("{hex}\t"),
        format!("{hex} \n"),
        format!("{hex}\r"),
        format!("{hex}\n\n"),
        hex[2..].to_owned(),
        format!("{hex}00"),
        format!("{hex}junk"),
        format!("+0{}", &hex[2..]),
        format!("zz{}", &hex[2..]),
        format!("{}01", &hex[..hex.len() - 2]),
    ] {
        assert!(decode_connect_token_hex(&bad).is_err());
    }
    // A loopback first choice must not hide a remote fallback.
    let addresses = [addr(5000), SocketAddr::from(([192, 0, 2, 1], 5001))];
    let multi = ConnectToken::build(&addresses[..], PROTOCOL_ID, 1, KEY)
        .generate()
        .unwrap();
    assert!(loopback_connect_addr(&multi).is_none());
    for (protocol, ttl) in [(PROTOCOL_ID - 1, 30), (PROTOCOL_ID, 0)] {
        let token = ConnectToken::build(addr(5000), protocol, 1, KEY)
            .expire_seconds(ttl)
            .generate()
            .unwrap();
        assert!(decode_connect_token_hex(&encode_connect_token_hex(&token).unwrap()).is_err());
    }
}

#[test]
fn issuer_bounds_both_lifetimes() {
    let issuer = LoginIssuer::new(KEY, SEATS);
    let mint = |seat_ttl, ttl| issuer.issue_connect_token(addr(5000), None, 17, 100, seat_ttl, ttl);
    for ttl in [-1, 0, 301] {
        assert!(mint(60, ttl).is_err());
    }
    assert!(mint(0, 30).is_err());
    for ttl in [1, 300] {
        let issued = mint(60, ttl).unwrap();
        assert_eq!(issued.seat_token.seat, None);
        assert_eq!(issued.seat_token.expires_at, 160);
        issued.seat_token.verify(&SEATS, 17, 100).unwrap();
    }
}

#[test]
fn server_cli_emits_only_connect_hex_and_seat_times_and_rejects_bad_keys() {
    let temp = std::env::temp_dir();
    let path = |name| temp.join(format!("elnath-{name}-{}.key", std::process::id()));
    let key = path("netcode");
    let seat = path("login-seat");
    std::fs::write(&key, format!("{}\n", "07".repeat(32))).unwrap();
    std::fs::write(&seat, "09".repeat(32)).unwrap();
    assert_eq!(load_netcode_key_file(&key).unwrap(), KEY);
    let run = |keys: &[&std::path::Path]| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_elnath_server"));
        command.args([
            "--issue-connect",
            "--addr",
            "127.0.0.1:5000",
            "--client-id",
            "7",
            "--seat",
            "1",
            "--ttl",
            "600",
            "--connect-ttl",
            "90",
        ]);
        for (flag, path) in ["--netcode-key-file", "--seat-key-file"].iter().zip(keys) {
            command.arg(flag).arg(path);
        }
        command.output().unwrap()
    };
    let before = unix_now();
    let out = run(&[&key, &seat]);
    assert!(out.status.success());
    let stdout = String::from_utf8(out.stdout).unwrap();
    let stderr = String::from_utf8(out.stderr).unwrap();
    let hex = stdout.trim_end();
    let token = decode_connect_token_hex(hex).unwrap();
    assert_eq!(
        stdout,
        format!("{}\n", encode_connect_token_hex(&token).unwrap())
    );
    assert!((before + 90..=unix_now() + 90).contains(&token.expire_timestamp()));
    assert!((before..=unix_now()).any(|t| stderr
        == format!(
            "issued_at={t} expires_at={} netcode=private seat=private\n",
            t + 600
        )));
    for (keys, expected) in [
        (&[][..], " netcode=public-loopback seat=public-loopback\n"),
        (&[&*key][..], " netcode=private seat=public-loopback\n"),
    ] {
        let out = run(keys);
        assert!(out.status.success());
        assert!(String::from_utf8(out.stderr).unwrap().ends_with(expected));
    }
    for bytes in ["07", "09"] {
        assert!(!stdout.contains(&bytes.repeat(32)));
    }
    for bad in [
        "00".repeat(32),
        "+0".repeat(32),
        "ff".repeat(31),
        "gg".repeat(32),
    ] {
        std::fs::write(&key, &bad).unwrap();
        assert!(load_netcode_key_file(&key).is_err());
        let out = run(&[&key, &seat]);
        assert!(!out.status.success() && out.stdout.is_empty());
        assert!(!String::from_utf8(out.stderr).unwrap().contains(&bad));
    }
    std::fs::remove_file(&key).unwrap();
    std::fs::remove_file(&seat).unwrap();
    assert!(load_netcode_key_file(&key).is_err());
}
