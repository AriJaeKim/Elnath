//! Issued tokens recover their exact seats after the server restarts from its
//! save, over real loopback UDP, and open tokens leave named seats alone. One
//! `#[test]` runs every scenario in turn: Lightyear apps do not share a process
//! across test threads.
mod common;

use bevy_app::AppExit;
use common::{SEATS, Udp};
use elnath_net::*;
use elnath_sim::{Inventory, PositionMm, RegionIntent, Skills};
use std::{fs, path::Path};

const SEED: u64 = 8;
const SEATS_IN_ZONE: usize = 2;
const TTL_SECS: u64 = 3_600;

#[test]
fn seats_are_recovered_after_a_saved_restart_over_udp() {
    issued_tokens_recover_their_exact_seats();
    open_tokens_leave_saved_named_seats_to_their_owners();
}

fn issued_tokens_recover_their_exact_seats() {
    let path =
        std::env::temp_dir().join(format!("elnath-seat-recovery-{}.save", std::process::id()));
    common::remove_zone_save(&path);
    let now = unix_now();
    let ren = SeatToken::issue(&SEATS, Some(1), 41, now, TTL_SECS)
        .unwrap()
        .to_hex();
    let mio = SeatToken::issue(&SEATS, Some(0), 42, now, TTL_SECS)
        .unwrap()
        .to_hex();

    // First run: Ren joins first and still gets seat 1, then walks away from
    // the spawn point so the two seats hold different saved state.
    let fresh = load_atlas(Some(&path), SEED, SEATS_IN_ZONE).unwrap();
    let mut first = Udp::start(fresh, Some(path.clone()));
    let r = first.join(&ren);
    first.until("Ren on seat 1", |udp| {
        udp.seated(r).is_some_and(|(slot, _)| slot == 1)
    });
    let spawn = first.actor(1);
    let seq = submit(&mut first.clients[r], RegionIntent::Move([75, 0, 0]), 40).unwrap();
    first.until("the walk", |udp| {
        let view = ZoneView::read(&mut udp.clients[r]);
        view.owner
            .is_some_and(|owner| owner.seq == seq && owner.remaining == 0)
    });
    let m = first.join(&mio);
    first.until("Mio on seat 0", |udp| {
        udp.seated(m).is_some_and(|(slot, _)| slot == 0)
    });
    // Settle any landing, then checkpoint on Ctrl+C, which Bevy reports as 130.
    for _ in 0..30 {
        first.server.update();
    }
    first
        .server
        .world_mut()
        .write_message(AppExit::from_code(130));
    first.server.update();
    let (ren_saved, mio_saved) = (first.actor(1), first.actor(0));
    assert_ne!(ren_saved, mio_saved);
    assert_ne!(ren_saved, spawn);
    let zone = first.zone();
    assert_eq!(zone.fault(), None);
    let replayed = replay(
        load_atlas(None, SEED, SEATS_IN_ZONE).unwrap(),
        zone.frames(),
    )
    .unwrap();
    assert_eq!(replayed.digest().unwrap(), zone.atlas().digest().unwrap());
    let saved_digest = zone.atlas().digest().unwrap();
    drop(first);

    // Restore the same save twice with no peer memory. Reverse the original
    // order first, then check that Ren can still take seat 1 with seat 0 free.
    let ren_claim = (&ren, 1, ren_saved);
    let mio_claim = (&mio, 0, mio_saved);
    for order in [[mio_claim, ren_claim], [ren_claim, mio_claim]] {
        let restored = load_atlas(Some(&path), SEED, SEATS_IN_ZONE).unwrap();
        assert_eq!(restored.digest().unwrap(), saved_digest);
        let mut restarted = Udp::start(restored, None);
        // Ren's token edited to claim seat 0 is refused and seat 0 stays empty.
        let mut edited = SeatToken::from_hex(&ren).unwrap();
        edited.seat = Some(0);
        let e = restarted.join(&edited.to_hex());
        restarted.until("the forged claim", |udp| udp.zone().refused() == 1);
        assert_eq!(
            restarted.zone().refusals().last(),
            Some(&(PeerId::Netcode(41), Refusal::Forged))
        );
        assert!(!restarted.zone().connected(0));
        assert!(ZoneView::read(&mut restarted.clients[e]).owner.is_none());
        restarted.leave_refused(e);

        for (token, seat, position) in order {
            let who = restarted.join(token);
            restarted.until("saved seat", |udp| udp.seated(who).is_some());
            assert_eq!(restarted.seated(who), Some((seat, position)));
        }
        assert_eq!(restarted.zone().slot(PeerId::Netcode(41)), Some(1));
        assert_eq!(restarted.zone().slot(PeerId::Netcode(42)), Some(0));

        // The restored session replays from its own starting checkpoint.
        let zone = restarted.zone();
        assert_eq!(zone.fault(), None);
        let replayed = replay(
            load_atlas(Some(&path), SEED, SEATS_IN_ZONE).unwrap(),
            zone.frames(),
        )
        .unwrap();
        assert_eq!(replayed.digest().unwrap(), zone.atlas().digest().unwrap());
    }
    assert!(common::remove_zone_save(&path));
}

const REN: u64 = 41;
const MIO: u64 = 42;
const NEWCOMER: u64 = 50;

fn issue(seat: Option<u16>, client_id: u64) -> String {
    SeatToken::issue(&SEATS, seat, client_id, unix_now(), TTL_SECS)
        .unwrap()
        .to_hex()
}

/// Start from the save at `path`, as `elnath-server --save` does.
fn restart(path: &Path) -> Udp {
    let saved = load_atlas(Some(path), SEED, SEATS_IN_ZONE).unwrap();
    Udp::start(saved, Some(path.to_owned()))
}

/// Checkpoint on Ctrl+C and end the process's server.
fn stop(mut udp: Udp) {
    udp.server
        .world_mut()
        .write_message(AppExit::from_code(130));
    udp.server.update();
    assert_eq!(udp.zone().fault(), None);
}

/// Join and return the seat given.
fn take_seat(udp: &mut Udp, hex: &str) -> u16 {
    let who = udp.join(hex);
    udp.until("a seat", |udp| udp.seated(who).is_some());
    udp.seated(who).unwrap().0
}

/// What the actor on seat 0 carries between runs.
fn belongings(udp: &Udp) -> (PositionMm, Inventory, Skills) {
    let sim = udp.zone().sim(0).unwrap();
    (
        sim.actor(0).unwrap(),
        sim.inventory(0).unwrap().clone(),
        *sim.skills(0).unwrap(),
    )
}

/// Rewrite the seat file as the release before `named_owner` sealed it. Editing
/// the text keeps its field order, which the seal covers.
fn forget_owners(path: &Path) {
    let seats = common::seat_file(path);
    let sealed = fs::read_to_string(&seats).unwrap();
    let (_, body) = sealed.split_once(',').unwrap();
    let old = body
        .strip_suffix(']')
        .unwrap()
        .replace(&format!(",\"named_owner\":{REN}"), "");
    assert!(!old.contains("named_owner"));
    assert!(old.len() + 1 < body.len(), "no owner was saved");
    let digest = blake3::hash(old.as_bytes()).to_hex();
    fs::write(&seats, format!("[\"{digest}\",{old}]")).unwrap();
}

fn open_tokens_leave_saved_named_seats_to_their_owners() {
    let path = std::env::temp_dir().join(format!("elnath-seat-owners-{}.save", std::process::id()));
    common::remove_zone_save(&path);
    let (ren, newcomer) = (issue(Some(0), REN), issue(None, NEWCOMER));

    // Ren gathers something and walks off the spawn point on seat 0.
    let mut first = restart(&path);
    let spawn = first.actor(0);
    let r = first.join(&ren);
    first.until("Ren on seat 0", |udp| udp.seated(r).is_some());
    for (intent, ticks) in [
        (RegionIntent::Gather, 240),
        (RegionIntent::Move([75, 0, 0]), 40),
    ] {
        let seq = submit(&mut first.clients[r], intent, ticks).unwrap();
        first.finish(r, seq).unwrap();
    }
    for _ in 0..30 {
        first.server.update();
    }
    let kept = belongings(&first);
    assert_ne!(kept.0, spawn);
    assert!(!kept.1.items().is_empty());
    stop(first);

    // A seat file from before owners were saved still loads, and Ren's token
    // still names the seat. The next checkpoint saves the owner.
    forget_owners(&path);
    let mut upgraded = restart(&path);
    assert_eq!(upgraded.zone().slot(PeerId::Netcode(REN)), None);
    assert_eq!(take_seat(&mut upgraded, &ren), 0);
    assert_eq!(belongings(&upgraded), kept);
    stop(upgraded);

    // A newcomer who joins first gets the free seat, and Ren loses nothing.
    let mut restarted = restart(&path);
    assert_eq!(take_seat(&mut restarted, &newcomer), 1);
    assert!(!restarted.zone().connected(0));
    assert_eq!(take_seat(&mut restarted, &ren), 0);
    assert_eq!(belongings(&restarted), kept);
    stop(restarted);

    // The newcomer's open claim was not saved, so Mio can be given seat 1.
    let mut filled = restart(&path);
    assert_eq!(filled.zone().slot(PeerId::Netcode(NEWCOMER)), None);
    assert_eq!(take_seat(&mut filled, &issue(Some(1), MIO)), 1);
    stop(filled);

    // With both seats named, a newcomer is refused although nobody is online.
    let mut full = restart(&path);
    let n = full.join(&newcomer);
    full.until("the refusal", |udp| udp.zone().refused() == 1);
    assert_eq!(
        full.zone().refusals().last(),
        Some(&(PeerId::Netcode(NEWCOMER), Refusal::ZoneFull))
    );
    assert!((0..SEATS_IN_ZONE).all(|slot| !full.zone().connected(slot)));
    full.leave_refused(n);
    // Ren is known by client id alone, so an open token finds seat 0 too.
    assert_eq!(take_seat(&mut full, &issue(None, REN)), 0);
    assert_eq!(belongings(&full), kept);
    assert_eq!(full.zone().fault(), None);
    drop(full);
    assert!(common::remove_zone_save(&path));
}
