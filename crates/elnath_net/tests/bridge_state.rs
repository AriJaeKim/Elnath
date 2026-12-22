//! A real UDP race, disconnect during a claim, lost delivery acknowledgement,
//! late observer and process restart. Only the clients submit gameplay.
mod common;

use common::{KEY, SEATS, Udp, addr, manual};
use elnath_net::*;
use elnath_sim::{
    Actor::*,
    Atlas, ExpeditionPack,
    Intent::{self, *},
    RegionIntent, Repair,
};
use lightyear::netcode::ConnectToken;

const SEED: u64 = 8;
const PLAYERS: usize = 3;

fn turn(id: u64, action: Intent) -> RegionIntent {
    RegionIntent::Expedition { id, action }
}

impl Udp {
    fn connect(&mut self, slot: u16) -> usize {
        let token =
            SeatToken::issue(&SEATS, Some(slot), 41 + u64::from(slot), unix_now(), 3600).unwrap();
        let who = self.join(&token.to_hex());
        self.until("issued seat", |u| {
            u.seated(who).is_some_and(|(s, _)| s == slot)
        });
        who
    }

    fn pause(&mut self, paused: bool) {
        self.server
            .world_mut()
            .resource_mut::<ZoneServer>()
            .pause(paused);
    }

    fn owner(&mut self, who: usize) -> OwnerState {
        ZoneView::read(&mut self.clients[who]).owner.unwrap()
    }

    fn pack(&mut self, who: usize) -> ExpeditionPack {
        self.owner(who).expedition.unwrap()
    }

    fn finish(&mut self, who: usize, seq: u32) -> Result<(), String> {
        self.until("turn acknowledgement", |u| {
            let state = u.owner(who);
            state.seq == seq && state.remaining == 0
        });
        if let Some(error) = self.owner(who).rejected.filter(|r| r.seq == seq) {
            return Err(error.reason);
        }
        Ok(())
    }

    fn play(&mut self, who: usize, id: u64, action: Intent) -> Result<(), String> {
        let seq = submit(&mut self.clients[who], turn(id, action), 1).unwrap();
        self.finish(who, seq)
    }

    fn converge(&mut self, players: &[(usize, usize)]) {
        self.pause(true);
        let atlas = self.zone().atlas();
        let stamp = ZoneStamp {
            bridge: atlas.bridge(),
            tick: atlas.tick(),
            digest: atlas.digest().unwrap(),
        };
        self.until("public board, digest and private inventories", |u| {
            players.iter().all(|&(who, slot)| {
                let view = ZoneView::read(&mut u.clients[who]);
                view.stamp.as_ref() == Some(&stamp)
                    && view.owner.is_some_and(|o| {
                        usize::from(o.slot) == slot
                            && Some(&o.inventory) == u.zone().sim(slot).unwrap().inventory(slot)
                            && o.expedition == u.zone().atlas().expedition_pack(slot)
                    })
            })
        });
        assert_eq!(self.zone().fault(), None);
        self.pause(false);
    }

    fn verify_replay(&self, from: Atlas) {
        let replayed = replay(from, self.zone().frames()).unwrap();
        assert_eq!(
            replayed.digest().unwrap(),
            self.zone().atlas().digest().unwrap()
        );
        assert_eq!(replayed.bridge(), self.zone().atlas().bridge());
    }
}

#[test]
fn one_crate_two_credits_survive_lost_reply_late_join_and_restart() {
    assert_eq!(SEAT_TOKEN_BYTES, 66);
    assert_eq!(PROTOCOL_ID, 0x454C_4E41_5448_0007);
    let path = std::env::temp_dir().join(format!(
        "elnath-bridge-{}-{}.save",
        std::process::id(),
        unix_now()
    ));
    assert!(!path.exists());
    let fresh = || load_atlas(None, SEED, PLAYERS).unwrap();
    let mut u = Udp::start(fresh(), Some(path.clone()));
    // The inner seat token is valid for this zone. Only the outer netcode
    // version differs, so the handshake must stop before seat admission.
    let seat = SeatToken::issue(&SEATS, Some(0), 40, unix_now(), 3600).unwrap();
    let legacy = ConnectToken::build(addr(u.port), 0x454C_4E41_5448_0006, seat.client_id, KEY)
        .user_data(seat.user_data())
        .generate()
        .unwrap();
    let mut old = manual(client());
    join_udp(&mut old, Authentication::Token(legacy)).unwrap();
    let start = u.zone().atlas().tick();
    u.until("protocol 6 handshake window", |u| {
        old.update();
        u.zone().atlas().tick() >= start + 60
    });
    assert_eq!(u.zone().slot(PeerId::Netcode(seat.client_id)), None);
    assert_eq!(u.zone().refused(), 0);
    let view = ZoneView::read(&mut old);
    assert!(view.owner.is_none() && view.stamp.is_none() && view.poses.is_empty());
    drop(old);
    let a = u.connect(0);
    let b = u.connect(1);
    u.converge(&[(a, 0), (b, 1)]);
    let board = u.zone().atlas().bridge();
    assert_eq!(board.repair, Repair::Seeking);
    assert_eq!(board.fittings(), 0);
    assert!(!board.inspection_available());

    // Distinguish the deliverer's saved region inventory from a fresh seat.
    let ticks = u.owner(b).work_ticks[0];
    let seq = submit(&mut u.clients[b], RegionIntent::Gather, ticks).unwrap();
    u.finish(b, seq).unwrap();
    let bag = u.owner(b).inventory;
    assert_eq!(bag.items().len(), 1);
    assert!(u.owner(a).inventory.items().is_empty());

    u.play(a, 1, Join).unwrap();
    u.play(b, 1, Join).unwrap();
    for (id, action) in [(2, Cache), (3, Craft), (4, Offer)] {
        u.play(a, id, action).unwrap();
    }
    u.play(b, 2, Take).unwrap();
    assert_eq!(u.owner(b).expedition.unwrap().seal, Some(A));
    u.play(a, 5, Ridge).unwrap();
    u.play(b, 3, Ford).unwrap();
    u.play(b, 4, Wait(u.zone().atlas().bridge().until_ebb))
        .unwrap();
    u.play(b, 5, Wade).unwrap();
    assert_eq!(u.owner(b).expedition.unwrap().seal, None);

    // Queue both pickups while paused so UDP scheduling cannot decide the
    // winner. Long holds must still execute exactly one turn.
    u.pause(true);
    let sb = submit(&mut u.clients[b], turn(6, Pickup), 50).unwrap();
    let sa = submit(&mut u.clients[a], turn(6, Pickup), 50).unwrap();
    u.until("both claims queued", |u| {
        let (x, y) = (u.owner(a), u.owner(b));
        (x.seq, y.seq, x.remaining, y.remaining) == (sa, sb, 1, 1)
    });
    u.pause(false);
    u.finish(a, sa).unwrap();
    assert!(u.finish(b, sb).is_err());
    assert_eq!(
        u.zone().atlas().bridge().repair,
        Repair::Carrying {
            carrier: A,
            maker: None
        }
    );
    u.play(a, 7, Release(1)).unwrap();
    assert!(u.play(b, 6, Pickup).is_err());
    u.play(b, 7, PickupAt(2)).unwrap();
    leave(&mut u.clients[b]);
    u.until("carrier disconnected", |u| !u.zone().connected(1));
    let b = u.connect(1);
    u.converge(&[(a, 0), (b, 1)]);
    assert_eq!(u.owner(b).inventory, bag);
    assert_eq!(
        u.zone().atlas().bridge().repair,
        Repair::Carrying {
            carrier: B,
            maker: Some(A)
        }
    );
    assert!(u.play(a, 8, DeliverAt(2)).is_err());
    u.play(b, 8, Home).unwrap();

    let delivery = turn(9, DeliverAt(2));
    let seq = submit(&mut u.clients[b], delivery, 1).unwrap();
    u.until("authoritative repair", |u| {
        u.zone().atlas().bridge().inspection_available()
    });
    // No client update since the commit. The disk checkpoint must already
    // contain the repair even without an exit or a periodic save.
    assert_ne!(u.owner(b).seq, seq);
    let board = u.zone().atlas().bridge();
    let Repair::Open(receipt) = board.repair else {
        panic!("closed")
    };
    assert_eq!(
        (board.fittings(), receipt.carrier, board.distinct_maker()),
        (2, B, Some(A))
    );
    let restored = || load_atlas(Some(&path), SEED, PLAYERS).unwrap();
    assert_eq!(
        restored().digest().unwrap(),
        u.zone().atlas().digest().unwrap()
    );
    leave(&mut u.clients[b]);
    u.until("lost reply", |u| !u.zone().connected(1));
    let b = u.connect(1);
    let observer = u.connect(2);
    u.converge(&[(a, 0), (b, 1), (observer, 2)]);
    assert_eq!(u.owner(b).inventory, bag);
    assert!(u.owner(observer).expedition.is_none());
    assert!(u.play(observer, 1, PickupAt(2)).is_err());
    let revision = u.zone().atlas().expedition_revision();
    // The private pack names the operation whose reply was lost.
    let lost = u.pack(b).last_id.unwrap();
    assert_eq!(turn(lost, DeliverAt(2)), delivery);
    u.play(b, lost, DeliverAt(2)).unwrap();
    assert_eq!(u.zone().atlas().expedition_revision(), revision);
    assert_eq!(u.zone().atlas().bridge(), board);
    u.verify_replay(fresh());
    drop(u);

    let mut u = Udp::start(restored(), None);
    let observer = u.connect(2);
    let b = u.connect(1);
    let a = u.connect(0);
    u.converge(&[(a, 0), (b, 1), (observer, 2)]);
    assert_eq!(u.owner(b).inventory, bag);
    assert_eq!(u.zone().atlas().bridge(), board);
    // A new client learns its last operation from the restored server.
    assert_eq!(u.pack(b).last_id, Some(lost));
    u.play(b, lost, DeliverAt(2)).unwrap();
    assert!(u.play(b, lost, Home).is_err());
    assert_eq!(u.zone().atlas().expedition_revision(), revision);
    let next = u.pack(b).next_id().unwrap();
    u.play(b, next, DeliverAt(2)).unwrap();
    assert_eq!(u.zone().atlas().expedition_revision(), revision + 1);
    let next = u.pack(a).next_id().unwrap();
    assert!(u.play(a, next, PickupAt(2)).is_err());
    for action in [Cross, Inspect] {
        let next = u.pack(b).next_id().unwrap();
        u.play(b, next, action).unwrap();
    }
    u.converge(&[(a, 0), (b, 1), (observer, 2)]);
    assert_eq!(u.zone().atlas().bridge().repair, Repair::Open(receipt));
    assert_eq!(
        u.owner(b).expedition.unwrap().inspection,
        elnath_sim::Inspection::Accepted
    );
    u.verify_replay(restored());
    std::fs::remove_file(path).unwrap();
}
