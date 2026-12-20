//! Bidirectional encrypted datagrams on a manual clock, with no sockets.
mod common;

use bevy_app::{App, PostUpdate, PreUpdate};
use bevy_ecs::prelude::*;
use common::{HOME, KEY, SEATS, addr, hamlet, manual, pair::*};
use elnath_net::*;
use elnath_sim::{Event, ItemKind, RegionId, RegionIntent::*, Skill, Task};
use lightyear::prelude::{ConnectionSystems, Link, LinkSystems};
use lightyear_link::{RecvPayload, SendPayload};

// Each direction has its own reproducible draw stream. Neither ciphertext
// nor measured durations affect the schedule. Delay is 0..=5 manual ticks.
#[derive(Default)]
struct Pipe<T> {
    seed: u32,
    frame: usize,
    pending: Vec<(usize, usize, T)>,
    seen: usize,
    dropped: usize,
    duplicated: usize,
    latest: usize,
    reordered: usize,
}

impl<T: Clone> Pipe<T> {
    fn advance(&mut self, packets: impl Iterator<Item = T>) -> Vec<T> {
        self.frame += 1;
        for packet in packets {
            self.seen += 1;
            self.seed ^= self.seed << 13;
            self.seed ^= self.seed >> 17;
            self.seed ^= self.seed << 5;
            let draw = self.seed as usize;
            if draw.is_multiple_of(10) {
                self.dropped += 1;
                continue;
            }
            let due = self.frame + (draw / 10) % 6;
            self.pending.push((due, self.seen, packet));
        }
        let mut ready = Vec::new();
        for (_, index, packet) in self
            .pending
            .extract_if(.., |(due, _, _)| *due <= self.frame)
        {
            self.reordered += usize::from(index < self.latest);
            self.latest = self.latest.max(index);
            if index.is_multiple_of(11) {
                self.duplicated += 1;
                ready.push(packet.clone());
            }
            ready.push(packet);
        }
        ready
    }

    fn check(&self) {
        assert!(self.frame > 1_200 && self.seen > 200);
        assert!((6 * self.seen..=14 * self.seen).contains(&(100 * self.dropped)));
        assert!(self.duplicated > 10 && self.reordered > 10);
    }
}

#[derive(Resource)]
struct Wan {
    up: Pipe<SendPayload>,
    down: Pipe<RecvPayload>,
}

fn upstream(mut links: Query<&mut Link>, mut wan: ResMut<Wan>) {
    for mut link in &mut links {
        for packet in wan.up.advance(link.send.drain()) {
            link.send.push(packet);
        }
    }
}

fn downstream(mut links: Query<&mut Link>, mut wan: ResMut<Wan>) {
    for mut link in &mut links {
        for packet in wan.down.advance(link.recv.drain()) {
            link.recv.push_raw(packet);
        }
    }
}

fn peer(seed: u32) -> App {
    let mut app = manual(client());
    app.insert_resource(Wan {
        up: Pipe {
            seed,
            ..Default::default()
        },
        down: Pipe {
            seed: !seed,
            ..Default::default()
        },
    })
    .add_systems(
        PostUpdate,
        upstream
            .after(ConnectionSystems::Send)
            .before(LinkSystems::Send),
    )
    .add_systems(
        PreUpdate,
        downstream
            .after(LinkSystems::Receive)
            .before(ConnectionSystems::Receive),
    );
    app
}

fn join(net: &mut Net, slot: usize, issued_at: u64) {
    let token = SeatToken::issue(
        &SEATS,
        Some(slot as u16),
        slot as u64 + 1,
        issued_at,
        u64::MAX,
    )
    .unwrap();
    let auth = credentials(addr(4000), KEY, &token).unwrap();
    join_local(&mut net.clients[slot], &mut net.server, auth).unwrap();
}

#[test]
fn sustained_wan_revoke_reissue_and_replay() {
    let mut net = Net {
        server: manual(server(hamlet(2), KEY, SEATS, None)),
        clients: [peer(1234), peer(5678)],
    };
    net.pump(SETTLE);
    join(&mut net, 0, 100);
    join(&mut net, 1, 100);
    net.until("both seats", |n| (0..2).all(|i| n.view(i).me().is_some()));

    // Release a long walk early. The second player crosses and returns
    // while the potter gathers materials and practises for the daily order.
    let walk = Move([0, 0, 75]);
    let seq = submit(&mut net.clients[1], walk, MAX_HOLD_TICKS).unwrap();
    net.until("moving", |n| {
        n.owner(1).is_some_and(|s| s.seq == seq && s.remaining > 0)
    });
    net.run(1, walk, 0);
    assert_eq!(net.zone().frames().last().unwrap().1[1], Move([0; 3]));
    net.walk(1, &[FAR_SOUTH]);
    submit(&mut net.clients[1], walk, 416).unwrap();
    net.walk(0, &[[14_950, 15_450]]);
    let pot = ItemKind::Pot;
    for count in 1..=6 {
        net.walk(0, &[CLAY_PIT]);
        net.work(0, Gather, Task::Gather);
        net.walk(0, &[REED_BED]);
        net.work(0, Gather, Task::Gather);
        net.work(0, Craft(pot), Task::Craft(pot));
        let owner = net.owner(0).unwrap();
        assert_eq!(owner.rejected, None);
        assert_eq!(owner.inventory.items().len(), count);
        assert!(owner.inventory.items().iter().all(|item| item.kind == pot));
        if count == 2 {
            assert_eq!(
                net.owner(1).unwrap().region,
                Some(RegionId { z: 1, ..HOME })
            );
            submit(&mut net.clients[1], Move([0, 0, -75]), 416).unwrap();
        }
    }
    assert_eq!(net.owner(1).unwrap().region, Some(HOME));
    for client in &net.clients {
        let wan = client.world().resource::<Wan>();
        wan.up.check();
        wan.down.check();
    }
    let inventory = net.owner(0).unwrap().inventory;
    let item = inventory.items()[5];
    assert!(net.owner(0).unwrap().commissions[0].unwrap().accepts(item));

    // Cancel an active hold before the next fixed tick. Keep sending from
    // the evicted link, without leave(), through the netcode timeout.
    let seq = submit(&mut net.clients[0], Gather, MAX_HOLD_TICKS).unwrap();
    net.until("held gather", |n| {
        n.owner(0).is_some_and(|s| s.seq == seq && s.remaining > 0)
    });
    let before = net.zone().atlas().save().unwrap();
    let position = net.zone().atlas().whereabouts(0).unwrap();
    let revoked_at = net.zone().atlas().tick();
    let runs = net.zone().frames().len();
    let gather_ticks = net.zone().frames().last().unwrap().0;
    assert_eq!(net.zone().frames().last().unwrap().1[0], Gather);
    assert!(ZoneServer::revoke_through(net.server.world_mut(), 1, 100));
    assert!(!ZoneServer::revoke_through(net.server.world_mut(), 1, 99));
    assert_eq!(net.zone().atlas().save().unwrap(), before);
    assert_eq!(net.zone().metrics().connected_clients, 1);
    assert!(!net.zone().visible_to(0).contains_key(&Who::Actor(0)));
    submit(&mut net.clients[0], walk, 90).unwrap();
    net.pump(60);
    // A stamp already in flight can arrive, but no new one may be sent.
    assert!(net.view(0).stamp.is_none_or(|s| s.tick <= revoked_at));
    assert!(net.view(1).stamp.unwrap().tick > revoked_at);
    net.pump(150);
    // A leaked tick can extend the final Gather run without adding a run.
    assert_eq!(net.zone().frames()[runs - 1].0, gather_ticks);
    assert!(
        net.zone().frames()[runs..]
            .iter()
            .all(|(_, inputs)| inputs[0] == Move([0; 3]))
    );
    assert_eq!(net.zone().atlas().whereabouts(0), Some(position));
    assert_eq!(net.zone().sim(0).unwrap().inventory(0), Some(&inventory));
    assert_eq!(net.zone().sim(0).unwrap().task(0), None);
    assert_eq!(net.zone().slot(PeerId::Netcode(1)), Some(0));

    net.server
        .world_mut()
        .resource_mut::<ZoneServer>()
        .pause(true);
    let saved = net.zone().atlas().save().unwrap();
    let frames = net.zone().frames().clone();
    net.clients[0] = peer(9012);
    join(&mut net, 0, 100);
    net.until("revoked reconnect", |n| n.zone().refused() == 1);
    net.pump(210);
    assert_eq!(
        net.zone().refusals().last(),
        Some(&(PeerId::Netcode(1), Refusal::Revoked))
    );
    assert!(net.view(0).owner.is_none() && net.view(0).stamp.is_none());
    assert!(!net.zone().connected(0));
    net.clients[0] = peer(3456);
    join(&mut net, 0, 101);
    net.until("replacement seat", |n| n.view(0).me().is_some());
    assert!(!ZoneServer::revoke_through(net.server.world_mut(), 1, 100));
    let back = net.owner(0).unwrap();
    assert_eq!((back.slot, back.seq, back.remaining), (0, 0, 0));
    assert_eq!(back.inventory, inventory);
    assert_eq!(back.body.position, position.1);
    assert_eq!(net.zone().atlas().save().unwrap(), saved);
    assert_eq!(net.zone().frames(), &frames);
    net.server
        .world_mut()
        .resource_mut::<ZoneServer>()
        .pause(false);

    net.approach_resident(0);
    let ren = common::source(HOME).unwrap().region.settlement.buildings[0]
        .resident
        .id;
    net.run(0, Gift(ren, 5), 1);
    let owner = net.owner(0).unwrap();
    assert_eq!(owner.rejected, None);
    assert_eq!(owner.inventory.items(), &inventory.items()[..5]);
    assert_eq!(owner.commissions[0], None);
    assert_eq!(owner.skills.xp(Skill::Pottery), 7);
    let routine = &net.zone().sim(0).unwrap().residents()[0].routine;
    assert_eq!(routine.people[&0].gifts, 1);
    assert_eq!(
        routine
            .episodes
            .iter()
            .filter(|e| e.event == Event::FilledCommission { from: 0, item })
            .count(),
        1
    );

    let m = net.zone().metrics();
    assert_eq!((m.connected_clients, m.samples), (2, 60));
    assert!(m.p50_us <= m.p95_us && m.p95_us <= m.max_us && m.max_us > 0);
    assert!(m.sent_bytes_per_second > 0 && m.received_bytes_per_second > 0);
    assert!(
        m.total_sent_bytes > m.sent_bytes_per_second
            && m.total_received_bytes > m.received_bytes_per_second
    );
    // Keep the faults enabled even as the final snapshot catches up.
    net.server
        .world_mut()
        .resource_mut::<ZoneServer>()
        .pause(true);
    let digest = net.zone().atlas().digest().unwrap();
    net.until("both digests and poses", |n| {
        (0..2).all(|slot| {
            let view = n.view(slot);
            view.stamp.is_some_and(|s| s.digest == digest)
                && view.poses == n.zone().visible_to(slot)
        })
    });
    assert_eq!(net.zone().fault(), None);
    let replayed = replay(hamlet(2), net.zone().frames()).unwrap();
    assert_eq!(replayed.digest().unwrap(), digest);
    assert_eq!(replayed.save().unwrap(), net.zone().atlas().save().unwrap());
}
