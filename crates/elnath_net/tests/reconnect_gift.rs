//! A gift whose reply was lost gives away one item, however often the client
//! reconnects and repeats it. One test per binary: see `convergence.rs`.
mod common;

use bevy_app::App;
use common::{KEY, SEATS, hamlet, manual, token};
use elnath_net::*;
use elnath_sim::{Atlas, Item, NpcId, RegionIntent::*, TICKS_PER_SECOND};
use lightyear::prelude::*;

const ITEMS: usize = 5;
/// Frames for anything already sent to arrive.
const SETTLE: usize = 12;

/// One player holding `ITEMS` raw materials within reach of the potter.
fn beside_the_potter() -> (Atlas, NpcId) {
    let mut atlas = hamlet(1);
    let limit = 120 * u64::from(TICKS_PER_SECOND);
    while atlas
        .region([0, 0])
        .unwrap()
        .inventory(0)
        .unwrap()
        .items()
        .len()
        < ITEMS
    {
        assert!(atlas.tick() < limit, "gathering timed out");
        atlas.step(&[Gather]).unwrap();
    }
    let ren = atlas.region([0, 0]).unwrap().residents()[0].profile.id;
    while atlas.check(0, Gift(ren, 0)).is_err() {
        assert!(atlas.tick() < limit, "could not reach the potter");
        let sim = atlas.region([0, 0]).unwrap();
        let [px, _, pz] = sim.actor(0).unwrap().0;
        let [x, _, z] = sim.residents()[0].position().0;
        let (dx, dz) = (i64::from(x - px), i64::from(z - pz));
        let distance = (dx * dx + dz * dz).isqrt() + 1;
        let step = [(dx * 75 / distance) as i16, 0, (dz * 75 / distance) as i16];
        atlas.step(&[Move(step)]).unwrap();
    }
    (atlas, ren)
}

/// Carries a submission `resend` no longer remembers. Only this test has it.
struct Replay;

fn with_replay(mut app: App) -> App {
    app.add_channel::<Replay>(ChannelSettings {
        mode: ChannelMode::OrderedReliable(ReliableSettings::default()),
        ..Default::default()
    })
    .add_direction(NetworkDirection::ClientToServer);
    manual(app)
}

struct Net {
    server: App,
    client: App,
    ren: NpcId,
}

impl Net {
    fn pump(&mut self, frames: usize) {
        for _ in 0..frames {
            self.client.update();
            self.server.update();
        }
    }

    fn zone(&self) -> &ZoneServer {
        self.server.world().resource::<ZoneServer>()
    }

    /// Links and messages still run while the simulation is paused, so the
    /// potter cannot walk away during a reconnect.
    fn pause(&mut self, paused: bool) {
        self.server
            .world_mut()
            .resource_mut::<ZoneServer>()
            .pause(paused);
    }

    fn owner(&mut self) -> Option<OwnerState> {
        ZoneView::read(&mut self.client).owner
    }

    fn items(&self) -> Vec<Item> {
        let sim = self.zone().sim(0).unwrap();
        sim.inventory(0).unwrap().items().to_vec()
    }

    fn gifts(&self) -> u32 {
        let ren = &self.zone().sim(0).unwrap().residents()[0].routine;
        ren.people.get(&0).map_or(0, |p| p.gifts)
    }

    /// Run a few ticks and stop again. The gift must still be possible, or a
    /// duplicate would be refused for distance and prove nothing.
    fn run(&mut self) {
        let gift = Gift(self.ren, 0);
        assert_eq!(self.zone().atlas().check(0, gift), Ok(()));
        self.pause(false);
        self.pump(4);
        self.pause(true);
        self.pump(SETTLE);
        assert_eq!(self.zone().atlas().check(0, gift), Ok(()));
        assert_eq!(self.zone().fault(), None);
    }

    fn join(&mut self) -> OwnerState {
        join_local(&mut self.client, &mut self.server, token(1, 4000)).unwrap();
        assert_eq!(
            submit(&mut self.client, Gather, 1),
            None,
            "no number is safe before the server names the seat's newest"
        );
        for _ in 0..10 * TICKS_PER_SECOND {
            self.pump(1);
            if let Some(owner) = self.owner() {
                assert_eq!((owner.slot, owner.remaining), (0, 0));
                return owner;
            }
        }
        panic!("no seat");
    }

    fn reconnect(&mut self) -> OwnerState {
        leave(&mut self.client);
        for _ in 0..10 * TICKS_PER_SECOND {
            self.pump(1);
            if !self.zone().connected(0) {
                return self.join();
            }
        }
        panic!("the server kept the dead link");
    }
}

#[test]
fn a_gift_resent_after_a_lost_reply_gives_one_item() {
    let (atlas, ren) = beside_the_potter();
    let start = atlas.save().unwrap();
    let mut net = Net {
        server: with_replay(server(atlas, KEY, SEATS, None)),
        client: with_replay(client()),
        ren,
    };
    net.pause(true);
    assert_eq!(net.join().seq, 0);
    let all = net.items();
    assert_eq!((all.len(), net.gifts()), (ITEMS, 0));

    // The server commits the gift. The client stops reading before the reply.
    let gift = submit(&mut net.client, Gift(ren, 0), 1).unwrap();
    net.client.update();
    net.pause(false);
    for _ in 0..SETTLE {
        net.server.update();
        if net.items().len() < ITEMS {
            break;
        }
    }
    net.pause(true);
    assert_eq!((net.items(), net.gifts()), (all[1..].to_vec(), 1));
    assert_ne!(net.owner().unwrap().seq, gift, "the reply must be unseen");

    // Same seat, same gift, same number, on two links in a row.
    for _ in 0..2 {
        assert_eq!(net.reconnect().seq, gift, "the seat remembers the gift");
        assert_eq!(resend(&mut net.client), Some(gift));
        net.pump(SETTLE);
        net.run();
        assert_eq!((net.items(), net.gifts()), (all[1..].to_vec(), 1));
        assert_eq!(net.owner().unwrap().rejected, None);
    }

    // A new gift on the same link has a newer number and goes through.
    let second = submit(&mut net.client, Gift(ren, 0), 1).unwrap();
    assert_eq!(second, gift + 1);
    net.run();
    assert_eq!((net.items(), net.gifts()), (all[2..].to_vec(), 2));

    // So does one that is the first submission after a reconnect.
    assert_eq!(net.reconnect().seq, second);
    let third = submit(&mut net.client, Gift(ren, 0), 1).unwrap();
    assert_eq!(third, second + 1);
    net.run();
    assert_eq!((net.items(), net.gifts()), (all[3..].to_vec(), 3));

    // A gift the server accepted but never ran is not lost to the same check:
    // the seat gives its number back and the resend runs once.
    let fourth = submit(&mut net.client, Gift(ren, 0), 1).unwrap();
    net.pump(SETTLE);
    let owner = net.owner().unwrap();
    assert_eq!((owner.seq, owner.remaining), (fourth, 1));
    assert_eq!(net.reconnect().seq, third);
    assert_eq!(net.gifts(), 3);
    for _ in 0..2 {
        assert_eq!(resend(&mut net.client), Some(fourth));
        net.pump(SETTLE);
    }
    net.run();
    assert_eq!((net.items(), net.gifts()), (all[4..].to_vec(), 4));
    let owner = net.owner().unwrap();
    assert_eq!((owner.seq, owner.rejected), (fourth, None));
    assert_eq!(owner.inventory.items(), &all[4..]);

    // A gift canceled before a tick stays canceled, by a release or by the next
    // hold, even when that hold gives its own number back.
    let idle = Move([0; 3]);
    for released in [true, false] {
        let started = submit(&mut net.client, idle, 1).unwrap();
        net.run();
        let canceled = submit(&mut net.client, Gift(ren, 0), 1).unwrap();
        assert_eq!(canceled, started + 1);
        if released {
            submit(&mut net.client, idle, 0).unwrap();
        }
        let queued = submit(&mut net.client, idle, 1).unwrap();
        assert_eq!(queued, canceled + 1 + u32::from(released));
        net.pump(SETTLE);
        let owner = net.owner().unwrap();
        assert_eq!((owner.seq, owner.remaining), (queued, 1));
        assert_eq!(net.reconnect().seq, queued - 1);
        let world = net.client.world_mut();
        world
            .query::<&mut MessageSender<Submit>>()
            .single_mut(world)
            .unwrap()
            .send::<Replay>(Submit {
                seq: canceled,
                intent: Gift(ren, 0),
                ticks: 1,
            });
        net.pump(SETTLE);
        net.run();
        assert_eq!((net.items(), net.gifts()), (all[4..].to_vec(), 4));
        assert_eq!(net.owner().unwrap().seq, queued - 1);

        // The dropped hold itself can still be sent again, and runs.
        assert_eq!(resend(&mut net.client), Some(queued));
        net.pump(SETTLE);
        let owner = net.owner().unwrap();
        assert_eq!((owner.seq, owner.remaining), (queued, 1));
        net.run();
        let owner = net.owner().unwrap();
        assert_eq!((owner.seq, owner.remaining), (queued, 0));
        assert_eq!(owner.rejected, None);
    }

    // The journal holds each gift once.
    let zone = net.zone();
    let gifts: u32 = zone
        .frames()
        .iter()
        .filter(|(_, inputs)| matches!(inputs[0], Gift(..)))
        .map(|(ticks, _)| ticks)
        .sum();
    assert_eq!(gifts, 4);
    let restored = Atlas::restore(common::source, &start).unwrap();
    let replayed = replay(restored, zone.frames()).unwrap();
    assert_eq!(replayed.save().unwrap(), zone.atlas().save().unwrap());
}
