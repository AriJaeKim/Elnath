//! Admission by issued seat token, in process under real netcode handshakes.
//! One test per binary: Lightyear apps do not share a process across test
//! threads.
mod common;

use bevy_app::App;
use common::{KEY, SEATS, addr, hamlet, manual};
use elnath_core::TICKS_PER_SECOND;
use elnath_net::*;
use elnath_sim::RegionIntent;
use lightyear::netcode::ConnectToken;
use lightyear::prelude::LinkOf;

const SETTLE: usize = 12;
const HOUR_SECS: u64 = 3_600;

struct Zone {
    server: App,
    clients: Vec<App>,
}

impl Zone {
    fn zone(&self) -> &ZoneServer {
        self.server.world().resource::<ZoneServer>()
    }

    fn pump(&mut self, frames: usize) {
        for _ in 0..frames {
            for client in &mut self.clients {
                client.update();
            }
            self.server.update();
        }
    }

    fn until(&mut self, what: &str, mut done: impl FnMut(&mut Zone) -> bool) {
        for _ in 0..10 * TICKS_PER_SECOND {
            if done(self) {
                return;
            }
            self.pump(1);
        }
        panic!("timed out waiting for {what}");
    }

    fn join(&mut self, auth: Authentication) -> usize {
        let mut client = manual(client());
        join_local(&mut client, &mut self.server, auth).unwrap();
        self.clients.push(client);
        self.clients.len() - 1
    }

    fn view(&mut self, who: usize) -> ZoneView {
        ZoneView::read(&mut self.clients[who])
    }

    fn seated(&mut self, who: usize) -> Option<u16> {
        let view = self.view(who);
        view.me()?;
        Some(view.owner?.slot)
    }

    fn links(&mut self) -> usize {
        let world = self.server.world_mut();
        world.query::<&LinkOf>().iter(world).count()
    }

    /// Join and wait until the zone has refused the link.
    fn refuse(&mut self, auth: Authentication) -> Refusal {
        let before = self.zone().refused();
        let baseline = self.links();
        let who = self.join(auth);
        assert_eq!(self.links(), baseline + 1);
        self.until("a refusal", |zone| zone.zone().refused() == before + 1);
        assert_eq!(self.links(), baseline, "unseated link survived refusal");
        self.clients[who].update();
        assert!(Owner::disconnected(&self.clients[who]));
        self.pump(SETTLE);
        // The refused client received no zone data.
        assert_eq!(
            self.view(who),
            ZoneView {
                stamp: None,
                poses: Default::default(),
                actions: Default::default(),
                owner: None
            }
        );
        self.zone().refusals().last().unwrap().1
    }
}

fn issue(key: &SeatKey, seat: Option<u16>, client_id: u64, issued_at: u64) -> SeatToken {
    SeatToken::issue(key, seat, client_id, issued_at, HOUR_SECS).unwrap()
}

fn signed(token: &SeatToken) -> Authentication {
    credentials(addr(4000), KEY, token).unwrap()
}

#[test]
fn only_verified_tokens_take_their_named_seats_and_refusals_change_nothing() {
    let mut zone = Zone {
        server: manual(server(hamlet(2), KEY, SEATS, None)),
        clients: Vec::new(),
    };
    zone.pump(SETTLE);
    let now = unix_now();
    let genuine = issue(&SEATS, Some(1), 20, now);

    // With stepping paused, refused links leave the atlas byte for byte alone.
    zone.server
        .world_mut()
        .resource_mut::<ZoneServer>()
        .pause(true);
    let saved = zone.zone().atlas().save().unwrap();
    let frames = zone.zone().frames().clone();
    // Edited copies of genuine tokens. Each uses its own client id, because
    // netcode ignores a second connection from an id that is still linked.
    let mut retargeted = issue(&SEATS, Some(1), 27, now);
    retargeted.seat = Some(0);
    let mut extended = issue(&SEATS, Some(1), 28, now);
    extended.expires_at += HOUR_SECS;
    // Netcode id 24 presenting a seat token issued to id 25.
    let borrowed = ConnectToken::build(addr(4000), PROTOCOL_ID, 24, KEY)
        .user_data(issue(&SEATS, Some(1), 25, now).user_data())
        .generate()
        .map(Authentication::Token)
        .unwrap();
    let cases = [
        (signed(&retargeted), Refusal::Forged),
        (signed(&extended), Refusal::Forged),
        (
            signed(&issue(&LOOPBACK_SEAT_KEY, Some(1), 21, now)),
            Refusal::Forged,
        ),
        (
            signed(&issue(&SEATS, Some(1), 22, now - 2 * HOUR_SECS)),
            Refusal::Expired,
        ),
        (
            signed(&issue(&SEATS, Some(1), 23, now + HOUR_SECS)),
            Refusal::NotYetValid,
        ),
        (borrowed, Refusal::WrongClient),
        (
            signed(&issue(&SEATS, Some(2), 26, now)),
            Refusal::NoSuchSeat,
        ),
    ];
    for (auth, expected) in cases {
        assert_eq!(zone.refuse(auth), expected);
    }
    assert_eq!(zone.zone().refused(), 7);
    let zs = zone.zone();
    assert_eq!(zs.atlas().save().unwrap(), saved);
    assert_eq!(zs.frames(), &frames);
    assert_eq!(zs.metrics().connected_clients, 0);
    assert!(!zs.connected(0) && !zs.connected(1));
    assert!(
        zs.visible_to(0)
            .keys()
            .all(|who| !matches!(who, Who::Actor(_)))
    );
    for id in 20..=28 {
        assert_eq!(zs.slot(PeerId::Netcode(id)), None);
    }
    zone.server
        .world_mut()
        .resource_mut::<ZoneServer>()
        .pause(false);

    // The genuine token takes seat 1 although seat 0 is free.
    let ren = zone.join(signed(&genuine));
    zone.until("seat 1", |zone| zone.seated(ren) == Some(1));
    assert_eq!(zone.zone().slot(PeerId::Netcode(20)), Some(1));

    // A valid token for an occupied seat cannot displace its holder.
    for id in 40..48 {
        let rival = issue(&SEATS, Some(1), id, now);
        assert_eq!(zone.refuse(signed(&rival)), Refusal::SeatTaken);
        assert_eq!(zone.zone().slot(PeerId::Netcode(20)), Some(1));
        assert!(zone.zone().connected(1));
        assert_eq!(zone.seated(ren), Some(1));
    }

    // An open token takes the first seat no peer holds, then the zone is full.
    let open = issue(&SEATS, None, 31, now);
    let mio = zone.join(signed(&open));
    zone.until("open seat", |zone| zone.seated(mio) == Some(0));
    assert_eq!(
        zone.refuse(signed(&issue(&SEATS, None, 32, now))),
        Refusal::ZoneFull
    );

    // Leaving keeps the open claim. The same client returns to seat 0, and a
    // new open claim still finds no unclaimed seat.
    submit(&mut zone.clients[mio], RegionIntent::Move([0, 0, 75]), 20).unwrap();
    zone.pump(40);
    leave(&mut zone.clients[mio]);
    zone.until("departure", |zone| !zone.zone().connected(0));
    assert_eq!(
        zone.refuse(signed(&issue(&SEATS, None, 33, now))),
        Refusal::ZoneFull
    );
    let back = zone.join(signed(&open));
    zone.until("rejoin", |zone| zone.seated(back) == Some(0));
    assert_eq!(zone.zone().slot(PeerId::Netcode(31)), Some(0));

    // An exact token for seat 0 takes it over once the open client is gone.
    leave(&mut zone.clients[back]);
    zone.until("second departure", |zone| !zone.zone().connected(0));
    let heir = zone.join(signed(&issue(&SEATS, Some(0), 34, now)));
    zone.until("exact seat 0", |zone| zone.seated(heir) == Some(0));
    assert_eq!(zone.zone().slot(PeerId::Netcode(34)), Some(0));
    assert_eq!(zone.zone().slot(PeerId::Netcode(31)), None);

    // Admission never entered the simulation input.
    let zs = zone.zone();
    assert_eq!(zs.fault(), None);
    assert_eq!(
        replay(hamlet(2), zs.frames()).unwrap().digest().unwrap(),
        zs.atlas().digest().unwrap()
    );
}
