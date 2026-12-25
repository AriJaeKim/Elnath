//! Exercise admission policy on a running server without advancing the atlas.
mod common;

use bevy_ecs::prelude::*;
use common::{SEATS, hamlet, udp::Udp};
use elnath_net::*;
use elnath_sim::RegionIntent;
use lightyear::prelude::{Connected, server::ClientOf};

#[test]
fn revocation_and_live_rotation_over_udp() {
    // Lightyear apps must run on the same test thread.
    expiry_precedes_revocation_and_pruning_reclaims_capacity();
    revocation_closes_a_seated_link_and_keeps_its_reservation();
    every_kind_of_revocation_closes_only_the_links_it_covers();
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

/// Updates that outlast netcode's three-second timeout. Until then it reserves
/// the client id of a link the zone closed.
const NETCODE_TIMEOUT_UPDATES: usize = 200;

fn updates(udp: &mut Udp, count: usize) {
    let mut left = count;
    udp.until("updates", |_| {
        left -= 1;
        left == 0
    });
}

fn zone_mut(udp: &mut Udp) -> Mut<'_, ZoneServer> {
    udp.server.world_mut().resource_mut::<ZoneServer>()
}

fn every_kind_of_revocation_closes_only_the_links_it_covers() {
    let mut udp = Udp::start(hamlet(5), None);
    let now = unix_now();
    let issue = |seat, id, at| SeatToken::issue(&SEATS, seat, id, at, 3600).unwrap();
    // Slot 0 is the first unclaimed seat, so the open token takes it.
    let tokens = [
        issue(None, 60, now - 1),
        issue(Some(1), 61, now - 1),
        issue(Some(2), 62, now - 1),
        issue(Some(3), 63, now - 1),
        issue(Some(4), 64, now),
    ];
    let clients = tokens.map(|token| {
        let who = udp.join(&token.to_hex());
        udp.until("seat", |net| net.seated(who).is_some());
        who
    });
    let connected = |udp: &Udp| [0, 1, 2, 3, 4].map(|slot| udp.zone().connected(slot));

    // Cutoffs at the issue time, and other clients' tokens, cover nobody here.
    zone_mut(&mut udp).revoke_client(64, now).unwrap();
    zone_mut(&mut udp).revoke_seat(4, now).unwrap();
    zone_mut(&mut udp).revoke_client(99, now).unwrap();
    updates(&mut udp, 5);
    assert_eq!(connected(&udp), [true; 5]);
    assert_eq!(udp.zone().closed(), 0);

    // Each is closed by the first update after its revocation.
    zone_mut(&mut udp).revoke_seat(0, now).unwrap();
    udp.server.update();
    assert_eq!(connected(&udp), [false, true, true, true, true]);
    zone_mut(&mut udp).revoke_client(61, now).unwrap();
    udp.server.update();
    assert_eq!(connected(&udp), [false, false, true, true, true]);
    let mut list = RevocationList::default();
    list.revoke_exact(&tokens[2]).unwrap();
    assert_eq!(zone_mut(&mut udp).merge_revocations(&list), Ok(1));
    // Pruning before the close must not save the link.
    zone_mut(&mut udp).prune_expired_revocations();
    udp.server.update();
    assert_eq!(connected(&udp), [false, false, false, true, true]);
    // The same list again changes nothing.
    assert_eq!(zone_mut(&mut udp).merge_revocations(&list), Ok(0));

    let zone = udp.zone();
    let closed: Vec<_> = zone.closures().map(|c| (c.slot, c.peer)).collect();
    assert_eq!(
        closed,
        [(0, 60), (1, 61), (2, 62)].map(|(slot, id)| (slot, PeerId::Netcode(id)))
    );
    assert_eq!(zone.metrics().revoked_connections, 3);
    assert_eq!(zone.metrics().connected_clients, 2);
    assert_eq!(zone.refused(), 0);

    // The others play on through and past netcode's own timeout.
    updates(&mut udp, NETCODE_TIMEOUT_UPDATES);
    for (slot, who) in [(3, clients[3]), (4, clients[4])] {
        let from = udp.actor(slot);
        let seq = submit(&mut udp.clients[who], RegionIntent::Move([0, 0, 75]), 4).unwrap();
        assert_eq!(udp.finish(who, seq), Ok(()));
        assert_ne!(udp.actor(slot), from);
    }
    assert_eq!(connected(&udp), [false, false, false, true, true]);
    assert_eq!(udp.zone().closed(), 3);
}

fn revocation_closes_a_seated_link_and_keeps_its_reservation() {
    let mut udp = Udp::start(hamlet(2), None);
    let now = unix_now();
    let peer = PeerId::Netcode(30);
    let named = SeatToken::issue(&SEATS, Some(1), 30, now - 1, 3600).unwrap();
    let first = udp.join(&named.to_hex());
    udp.until("initial seat", |net| net.seated(first).is_some());
    // Revoke while a long walk is held, so a surviving hold would show.
    submit(&mut udp.clients[first], RegionIntent::Move([0, 0, 75]), 600).unwrap();
    let start = udp.actor(1);
    udp.until("walking", |net| net.actor(1) != start);
    let ran = |udp: &Udp| -> u32 {
        let walks = |inputs: &[RegionIntent]| inputs[1] != RegionIntent::Move([0; 3]);
        let frames = udp.zone().frames().iter();
        frames
            .filter(|(_, i)| walks(i))
            .map(|(ticks, _)| ticks)
            .sum()
    };
    let (stopped, before) = (udp.actor(1), ran(&udp));
    zone_mut(&mut udp).revoke_token(&named).unwrap();
    let tick = udp.zone().atlas().tick();
    udp.server.update();
    assert_eq!(udp.zone().atlas().tick(), tick + 1);
    assert!(!udp.zone().connected(1));
    let world = udp.server.world_mut();
    let mut open = world.query_filtered::<(), (With<ClientOf>, With<Connected>)>();
    assert_eq!(open.iter(world).count(), 0);

    // The client has not noticed and keeps submitting. Nothing it sends runs.
    for _ in 0..10 {
        submit(&mut udp.clients[first], RegionIntent::Move([0, 0, 75]), 600).unwrap();
        updates(&mut udp, 5);
    }
    assert_eq!((udp.actor(1), ran(&udp)), (stopped, before));
    assert_eq!(udp.zone().slot(peer), Some(1));
    assert_eq!(udp.zone().fault(), None);
    updates(&mut udp, NETCODE_TIMEOUT_UPDATES);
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
