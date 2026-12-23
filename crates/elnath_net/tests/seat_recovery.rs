//! Issued tokens recover their exact seats after the server restarts from its
//! save, over real loopback UDP. One test per binary: Lightyear apps do not
//! share a process across test threads.
mod common;

use bevy_app::AppExit;
use common::{SEATS, Udp};
use elnath_net::*;
use elnath_sim::{Atlas, RegionIntent};

const SEED: u64 = 8;
const SEATS_IN_ZONE: usize = 2;
const TTL_SECS: u64 = 3_600;

#[test]
fn issued_tokens_recover_their_exact_seats_after_a_saved_restart_over_udp() {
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
        Atlas::new(SEED, SEATS_IN_ZONE, elnath_worldgen::generate).unwrap(),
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
        restarted.leave_last_link(e);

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
