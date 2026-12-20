//! Exercise admission policy on a running server without advancing the atlas.
mod common;

use common::{SEATS, hamlet, udp::Udp};
use elnath_net::*;

#[test]
fn revocation_and_live_rotation_over_udp() {
    let mut udp = Udp::start(hamlet(2), None);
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
        let before = udp.zone().refused();
        let rejected = udp.join(&token.to_hex());
        udp.until("revocation", |net| net.zone().refused() == before + 1);
        let peer = PeerId::Netcode(token.client_id);
        assert_eq!(
            udp.zone().refusals().last(),
            Some(&(peer, Refusal::Revoked))
        );
        assert_eq!(udp.zone().slot(peer), None);
        assert_eq!(udp.zone().metrics().connected_clients, 0);
        assert!(!udp.zone().connected(0) && !udp.zone().connected(1));
        assert!(ZoneView::read(&mut udp.clients[rejected]).owner.is_none());
        udp.leave_last_link(rejected);
    }
    assert_eq!(udp.zone().atlas().digest().unwrap(), digest);
    assert_eq!(udp.zone().frames(), &frames);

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

    let fresh = udp.join(&issue(&current, Some(1), 15, now).to_hex());
    udp.until("primary key", |net| net.seated(fresh).is_some());
    assert_eq!(udp.zone().slot(PeerId::Netcode(15)), Some(1));
    assert_eq!(udp.zone().metrics().connected_clients, 2);
    assert_eq!(udp.zone().atlas().digest().unwrap(), digest);
    assert_eq!(udp.zone().frames(), &frames);
}
