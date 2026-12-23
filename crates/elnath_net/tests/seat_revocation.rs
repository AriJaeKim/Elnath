//! Exercise admission policy on a running server without advancing the atlas.
mod common;

use common::{SEATS, hamlet, udp::Udp};
use elnath_net::*;

#[test]
fn revocation_and_live_rotation_over_udp() {
    // Lightyear apps must run on the same test thread.
    expiry_precedes_revocation_and_pruning_reclaims_capacity();
    held_seat_cutoffs_apply_on_reconnect_only();
    reissue_and_rotate();
}

fn expect_refusal(udp: &mut Udp, token: &SeatToken, reason: Refusal) {
    let before = udp.zone().refused();
    let rejected = udp.join(&token.to_hex());
    udp.until("refusal", |net| net.zone().refused() == before + 1);
    let peer = PeerId::Netcode(token.client_id);
    assert_eq!(udp.zone().refusals().last(), Some(&(peer, reason)));
    assert_eq!(udp.zone().metrics().connected_clients, 0);
    assert!((0..udp.zone().atlas().actors()).all(|slot| !udp.zone().connected(slot)));
    assert!(ZoneView::read(&mut udp.clients[rejected]).owner.is_none());
    udp.leave_last_link(rejected);
}

fn expiry_precedes_revocation_and_pruning_reclaims_capacity() {
    let mut udp = Udp::start(hamlet(2), None);
    let now = unix_now();
    let expired = SeatToken::issue(&SEATS, Some(1), 20, now - 60, 30).unwrap();
    let valid = SeatToken::issue(&SEATS, Some(1), 21, now, 3600).unwrap();
    {
        let mut zone = udp.server.world_mut().resource_mut::<ZoneServer>();
        zone.pause(true);
        zone.revoke_token(&expired).unwrap();
        zone.revoke_token(&valid).unwrap();
    }
    expect_refusal(&mut udp, &expired, Refusal::Expired);
    {
        let mut zone = udp.server.world_mut().resource_mut::<ZoneServer>();
        for id in 0..(MAX_REVOCATION_ENTRIES - 2) as u64 {
            zone.revoke_client(1000 + id, now).unwrap();
        }
        assert!(zone.revoke_client(22, now).is_err());
        zone.prune_expired_revocations();
        zone.revoke_client(22, now).unwrap();
        assert!(zone.revoke_client(23, now).is_err());
    }
    expect_refusal(&mut udp, &valid, Refusal::Revoked);
}

fn held_seat_cutoffs_apply_on_reconnect_only() {
    let mut udp = Udp::start(hamlet(2), None);
    let now = unix_now();
    let peer = PeerId::Netcode(30);
    let named = SeatToken::issue(&SEATS, Some(1), 30, now - 1, 3600).unwrap();
    let first = udp.join(&named.to_hex());
    udp.until("initial seat", |net| net.seated(first).is_some());
    udp.server
        .world_mut()
        .resource_mut::<ZoneServer>()
        .revoke_token(&named)
        .unwrap();
    // Let the server keep processing the connected link after revocation.
    let tick = udp.zone().atlas().tick();
    udp.until("post-revocation ticks", |net| {
        net.zone().atlas().tick() >= tick + 5
    });
    assert!(udp.zone().connected(1));
    assert_eq!(udp.zone().slot(peer), Some(1));
    assert_eq!(udp.seated(first).unwrap().0, 1);
    udp.leave_last_link(first);
    expect_refusal(&mut udp, &named, Refusal::Revoked);

    // Seat 0 is unclaimed. An open retry must resolve to the peer's held
    // seat 1 and fail its cutoff without falling back to seat 0.
    udp.server
        .world_mut()
        .resource_mut::<ZoneServer>()
        .revoke_seat(1, now)
        .unwrap();
    let stale = SeatToken::issue(&SEATS, None, 30, now - 1, 3600).unwrap();
    expect_refusal(&mut udp, &stale, Refusal::Revoked);
    assert_eq!(udp.zone().slot(peer), Some(1));
    let replacement = SeatToken::issue(&SEATS, None, 30, now, 3600).unwrap();
    let back = udp.join(&replacement.to_hex());
    udp.until("open reclaim at the cutoff", |net| {
        net.seated(back).is_some()
    });
    assert_eq!(udp.seated(back).unwrap().0, 1);
    assert!(!udp.zone().connected(0));
}

fn reissue_and_rotate() {
    let mut udp = Udp::start(hamlet(3), None);
    let now = unix_now();
    let issue = |key, seat, id, at| SeatToken::issue(key, seat, id, at, 3600).unwrap();
    let revoked = issue(&SEATS, Some(0), 10, now);
    let current = [8; 32];
    {
        let mut zone = udp.server.world_mut().resource_mut::<ZoneServer>();
        zone.pause(true);
        zone.revoke_token(&revoked).unwrap();
        zone.revoke_client(11, now).unwrap();
        zone.revoke_seat(0, now).unwrap();
    }
    let digest = udp.zone().atlas().digest().unwrap();
    let frames = udp.zone().frames().clone();
    for token in [
        revoked,
        issue(&SEATS, Some(1), 11, now - 1),
        issue(&SEATS, Some(0), 12, now - 1),
        issue(&SEATS, None, 13, now - 1),
    ] {
        expect_refusal(&mut udp, &token, Refusal::Revoked);
        assert_eq!(udp.zone().slot(PeerId::Netcode(token.client_id)), None);
    }
    assert_eq!(udp.zone().atlas().digest().unwrap(), digest);
    assert_eq!(udp.zone().frames(), &frames);

    // Keep the original link active while new clients exercise each key policy.
    let original = udp.join(&issue(&SEATS, Some(2), 14, now).to_hex());
    udp.until("seat before rotation", |net| net.seated(original).is_some());
    let assert_original_seated = |net: &mut Udp| {
        assert!(net.zone().connected(2));
        assert_eq!(net.zone().slot(PeerId::Netcode(14)), Some(2));
        assert_eq!(net.seated(original).unwrap().0, 2);
    };
    assert_original_seated(&mut udp);

    udp.server
        .world_mut()
        .resource_mut::<ZoneServer>()
        .rotate_seat_key(current, true);
    let replacement = SeatToken::issue(&SEATS, Some(0), 10, now, 7200).unwrap();
    let old = udp.join(&replacement.to_hex());
    udp.until("reissued token on previous key", |net| {
        net.seated(old).is_some()
    });
    assert_eq!(udp.zone().slot(PeerId::Netcode(10)), Some(0));
    assert_original_seated(&mut udp);

    udp.server
        .world_mut()
        .resource_mut::<ZoneServer>()
        .retire_previous_seat_keys();
    // A retired signature takes precedence over the client cutoff.
    let retired = issue(&SEATS, Some(1), 11, now - 1);
    udp.join(&retired.to_hex());
    udp.until("retired key", |net| net.zone().refused() == 5);
    assert_eq!(
        udp.zone().refusals().last(),
        Some(&(PeerId::Netcode(11), Refusal::Forged))
    );
    assert!(udp.zone().connected(0));
    assert!(!udp.zone().connected(1));
    assert_original_seated(&mut udp);

    let fresh = udp.join(&issue(&current, Some(1), 15, now).to_hex());
    udp.until("primary key", |net| net.seated(fresh).is_some());
    assert_eq!(udp.zone().slot(PeerId::Netcode(15)), Some(1));
    assert_eq!(udp.zone().metrics().connected_clients, 3);
    assert_eq!(udp.zone().atlas().digest().unwrap(), digest);
    assert_eq!(udp.zone().frames(), &frames);
}
