//! What a client and a zone forget when a link ends, in process under real
//! netcode handshakes. One test per binary: Lightyear apps do not share a
//! process across test threads.
mod common;

use bevy_app::App;
use common::{KEY, SEATS, hamlet, manual, seat};
use elnath_core::TICKS_PER_SECOND;
use elnath_net::*;
use elnath_sim::RegionIntent;

const SETTLE: usize = 12;
const PORT: u16 = 4000;
const WALK: RegionIntent = RegionIntent::Move([0, 0, 75]);

struct Zone {
    server: App,
    clients: Vec<App>,
}

impl Zone {
    fn zone(&self) -> &ZoneServer {
        self.server.world().resource::<ZoneServer>()
    }

    fn tick(&self) -> u64 {
        self.zone().atlas().tick()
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

    fn join(&mut self, named: Option<u16>, id: u64) -> usize {
        let mut client = manual(client());
        let auth = seat(&SEATS, named, id, PORT);
        join_local(&mut client, &mut self.server, auth).unwrap();
        self.clients.push(client);
        self.clients.len() - 1
    }

    fn seated(&mut self, who: usize, slot: u16) {
        self.until("a seat", |zone| {
            let view = ZoneView::read(&mut zone.clients[who]);
            view.me().is_some() && view.owner.is_some_and(|owner| owner.slot == slot)
        });
    }

    fn refuse(&mut self, named: Option<u16>, id: u64) -> Refusal {
        let before = self.zone().refused();
        self.join(named, id);
        self.until("a refusal", |zone| zone.zone().refused() == before + 1);
        self.clients.pop();
        self.zone().refusals().last().unwrap().1
    }

    /// `who` has no seat, sees nothing and can send nothing.
    fn assert_unseated(&mut self, who: usize) {
        let client = &mut self.clients[who];
        assert_eq!(ZoneView::read(client), ZoneView::default());
        assert_eq!(client.world().resource::<Owner>().state, None);
        assert_eq!(submit(client, WALK, 9), None);
        assert_eq!(resend(client), None);
    }
}

#[test]
fn a_link_that_ends_leaves_no_client_state_and_an_open_seat_only_for_its_hold() {
    let mut zone = Zone {
        server: manual(server(hamlet(2), KEY, SEATS, None)),
        clients: Vec::new(),
    };
    zone.pump(SETTLE);
    let named = zone.join(Some(0), 50);
    zone.seated(named, 0);
    let open = zone.join(None, 51);
    zone.seated(open, 1);

    // The client forgets its seat in the same call, and messages the server had
    // already sent do not bring it back.
    let sent = submit(&mut zone.clients[open], WALK, 20).unwrap();
    zone.pump(SETTLE);
    leave(&mut zone.clients[open]);
    zone.assert_unseated(open);
    zone.until("the open seat to empty", |zone| {
        zone.assert_unseated(open);
        !zone.zone().connected(1)
    });
    let left = zone.tick();
    // Leaving twice is harmless.
    leave(&mut zone.clients[open]);
    zone.assert_unseated(open);

    // A named seat outlives the hold. Its client goes at the same time.
    leave(&mut zone.clients[named]);
    zone.until("the named seat to empty", |zone| !zone.zone().connected(0));

    // An open claim lasts to the tick.
    assert_eq!(zone.refuse(None, 52), Refusal::ZoneFull);
    let last = left + OPEN_SEAT_HOLD_TICKS - 1;
    while zone.tick() < last {
        zone.pump(1);
    }
    assert_eq!(zone.tick(), last);
    assert_eq!(zone.zone().slot(PeerId::Netcode(51)), Some(1));
    zone.until("the claim to lapse", |zone| {
        zone.zone().slot(PeerId::Netcode(51)).is_none()
    });
    assert!(zone.tick() <= last + 2, "{} after {last}", zone.tick());
    assert_eq!(zone.zone().slot(PeerId::Netcode(50)), Some(0));

    // The next open claim takes that seat, and its numbers continue.
    let next = zone.join(None, 53);
    zone.seated(next, 1);
    assert_eq!(submit(&mut zone.clients[next], WALK, 20), Some(sent + 1));
    assert_eq!(zone.refuse(None, 54), Refusal::ZoneFull);

    // A connected open seat never lapses.
    zone.pump(OPEN_SEAT_HOLD_TICKS as usize + SETTLE);
    assert!(zone.zone().connected(1));
    assert_eq!(zone.zone().slot(PeerId::Netcode(53)), Some(1));

    // The server ends this link. The client did not call `leave`.
    zone.server
        .world_mut()
        .resource_mut::<ZoneServer>()
        .revoke_client(53, unix_now() + 1)
        .unwrap();
    zone.until("the server to close the link", |zone| {
        !zone.zone().connected(1)
    });
    zone.until("the client to notice", |zone| {
        ZoneView::read(&mut zone.clients[next]) == ZoneView::default()
    });
    zone.assert_unseated(next);
    zone.pump(SETTLE);
    zone.assert_unseated(next);

    // The named peer returns to its own seat.
    let back = zone.join(Some(0), 50);
    zone.seated(back, 0);
    let zs = zone.zone();
    assert_eq!(zs.fault(), None);
    assert!(!zs.frames_truncated());
    assert_eq!(
        replay(hamlet(2), zs.frames()).unwrap().digest().unwrap(),
        zs.atlas().digest().unwrap()
    );
}
