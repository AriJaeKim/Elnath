//! Two clients and one authoritative zone server in one process, joined by
//! channel pairs under real netcode handshakes. One test per binary: Lightyear
//! apps do not share a process across test threads.
mod common;

use RegionIntent::*;
use bevy_app::{App, PreUpdate};
use bevy_ecs::prelude::*;
use common::{HOME, KEY, SEATS, hamlet, manual, token};
use elnath_net::*;
use elnath_sim::*;
use lightyear::prelude::{ConnectionSystems, Link, LinkSystems};
use lightyear_link::RecvPayload;

/// South of the cottage wall: clay underfoot, the cottage within reach.
const CLAY_PIT: [i32; 2] = [11_000, 15_450];
/// One and a half metres east of the clay: reeds, the cottage still within reach.
const REED_BED: [i32; 2] = [12_500, 15_450];
/// Open ground two cells south of the cottage, outside its area of interest.
const FAR_SOUTH: [i32; 2] = [14_950, 26_000];
/// Frames for anything already sent to arrive.
const SETTLE: usize = 12;

/// Impair encrypted packets before netcode sees them. Release a delayed
/// packet only behind a newer one, with a clean tail for reliable retries.
#[derive(Resource, Default)]
struct Faults {
    enabled: bool,
    seen: usize,
    dropped: usize,
    reordered: usize,
    held: Option<RecvPayload>,
}

fn impair(mut links: Query<&mut Link>, mut faults: ResMut<Faults>) {
    if !faults.enabled {
        return;
    }
    for mut link in &mut links {
        let packets: Vec<_> = link.recv.drain().collect();
        for packet in packets {
            faults.seen += 1;
            if let Some(older) = faults.held.take() {
                link.recv.push_raw(packet);
                link.recv.push_raw(older);
                faults.reordered += 1;
            } else if faults.seen.is_multiple_of(13) {
                faults.dropped += 1;
            } else if faults.seen.is_multiple_of(7) {
                faults.held = Some(packet);
            } else {
                link.recv.push_raw(packet);
            }
        }
    }
}

/// The server and both clients. Each frame advances every app by one tick of
/// manual time, so nothing here depends on the wall clock.
struct Net {
    server: App,
    clients: [App; 2],
}

impl Net {
    fn pump(&mut self, frames: usize) {
        for _ in 0..frames {
            for client in &mut self.clients {
                client.update();
            }
            self.server.update();
        }
    }

    fn zone(&self) -> &ZoneServer {
        self.server.world().resource::<ZoneServer>()
    }

    fn view(&mut self, who: usize) -> ZoneView {
        ZoneView::read(&mut self.clients[who])
    }

    fn owner(&mut self, who: usize) -> Option<OwnerState> {
        self.view(who).owner
    }

    /// Pump until `done`, or fail after ten seconds of frames.
    fn until(&mut self, what: &str, mut done: impl FnMut(&mut Net) -> bool) {
        for _ in 0..10 * TICKS_PER_SECOND {
            if done(self) {
                return;
            }
            self.pump(1);
        }
        panic!("timed out waiting for {what}");
    }

    fn join(&mut self, who: usize) {
        join_local(
            &mut self.clients[who],
            &mut self.server,
            token(who as u64 + 1, 4000),
        )
        .unwrap();
        self.until("a seat", |net| {
            let view = net.view(who);
            view.me().is_some() && view.stamp.is_some()
        });
    }

    /// Submit and pump until the server has run the whole hold.
    fn run(&mut self, who: usize, intent: RegionIntent, ticks: u16) -> u32 {
        let seq = submit(&mut self.clients[who], intent, ticks).unwrap();
        self.until("a submission to finish", |net| {
            net.owner(who)
                .is_some_and(|owner| owner.seq == seq && owner.remaining == 0)
        });
        self.pump(SETTLE);
        seq
    }

    fn me(&mut self, who: usize) -> [i32; 3] {
        self.view(who).me().expect("own body replicated").0
    }

    /// Walk in straight segments from replicated positions alone.
    fn walk(&mut self, who: usize, route: &[[i32; 2]]) {
        for &[x, z] in route {
            for _ in 0..40 {
                let [px, _, pz] = self.me(who);
                let (dx, dz) = (i64::from(x - px), i64::from(z - pz));
                let distance = (dx * dx + dz * dz).isqrt() + 1;
                if distance <= 40 {
                    break;
                }
                let stride = distance.min(i64::from(MM_PER_TICK));
                let step = [
                    (dx * stride / distance) as i16,
                    0,
                    (dz * stride / distance) as i16,
                ];
                let ticks = (distance / i64::from(MM_PER_TICK)).clamp(1, 120) as u16;
                self.run(who, Move(step), ticks);
            }
            let [px, _, pz] = self.me(who);
            assert!(
                (px - x).abs() <= 40 && (pz - z).abs() <= 40,
                "client {who} stuck at {:?} on the way to {:?}",
                [px, pz],
                [x, z]
            );
        }
    }

    /// Hold a task intent for exactly as long as the task takes.
    fn work(&mut self, who: usize, intent: RegionIntent, task: Task) {
        let ticks = self.zone().sim(who).unwrap().task_ticks(who, task).unwrap();
        self.run(who, intent, ticks);
    }

    fn cross_under_loss(&mut self, who: usize, dz: i16, destination: RegionId) {
        let before = self.owner(who).unwrap();
        let mut region = before.region.unwrap();
        let mut prediction =
            Prediction::new(&common::source(region).unwrap().region, &before).unwrap();
        let metrics = self.zone().metrics();
        let client = &mut self.clients[who];
        client.insert_resource(Faults {
            enabled: true,
            ..Default::default()
        });
        let walk = Move([0, 0, dz]);
        let seq = submit(client, walk, 416).unwrap();
        prediction.submitted(seq, walk, 416);
        for frame in 0..600 {
            self.pump(1);
            if frame == 360 {
                let mut faults = self.clients[who].world_mut().resource_mut::<Faults>();
                faults.enabled = false;
                if faults.held.take().is_some() {
                    faults.dropped += 1;
                }
                assert!(faults.dropped > 10 && faults.reordered > 10);
            }
            let owner = self.owner(who).unwrap();
            if owner.region != Some(region) {
                region = owner.region.unwrap();
                assert_eq!(region, destination);
                // Match the desktop's terrain replacement at the seam.
                prediction =
                    Prediction::new(&common::source(region).unwrap().region, &owner).unwrap();
            }
            prediction.frame(TICK, &owner);
            if owner.seq == seq && owner.remaining == 0 {
                break;
            }
        }
        let views = self.settled();
        let owner = views[who].owner.as_ref().unwrap();
        assert_eq!(
            (owner.seq, owner.remaining, owner.region),
            (seq, 0, Some(destination))
        );
        assert_eq!(owner.boosts, before.boosts);
        assert_eq!(owner.inventory, before.inventory);
        let zone = self.zone();
        assert_eq!(zone.fault(), None);
        assert_eq!(owner.body, zone.sim(who).unwrap().actor_body(who).unwrap());
        for _ in 0..60 {
            prediction.frame(TICK, owner);
        }
        assert_eq!(prediction.frame(TICK, owner), owner.body.position);
        for (slot, view) in views.iter().enumerate() {
            assert_eq!(view.poses, zone.visible_to(slot));
            assert_eq!(
                view.stamp.as_ref().unwrap().digest,
                zone.atlas().digest().unwrap()
            );
        }
        let after = zone.metrics();
        assert_eq!((after.connected_clients, after.samples), (2, 60));
        assert!(after.p50_us <= after.p95_us && after.p95_us <= after.max_us);
        assert!(
            after.total_sent_bytes > metrics.total_sent_bytes && after.sent_bytes_per_second > 0
        );
        assert!(
            after.total_received_bytes > metrics.total_received_bytes
                && after.received_bytes_per_second > 0
        );
    }

    /// Stop the simulation, let the wire drain and hand back what everyone holds.
    fn settled(&mut self) -> [ZoneView; 2] {
        self.server
            .world_mut()
            .resource_mut::<ZoneServer>()
            .pause(true);
        self.pump(4 * SETTLE);
        let views = [self.view(0), self.view(1)];
        self.server
            .world_mut()
            .resource_mut::<ZoneServer>()
            .pause(false);
        views
    }

    /// Replicated bodies a client holds, counting duplicates.
    fn bodies(&mut self, who: usize) -> usize {
        let world = self.clients[who].world_mut();
        world.query::<&Who>().iter(world).count()
    }
}

fn kinds(owner: &OwnerState) -> Vec<ItemKind> {
    owner
        .inventory
        .items()
        .iter()
        .map(|item| item.kind)
        .collect()
}

#[test]
fn two_clients_converge_on_the_authoritative_zone_through_a_reconnect() {
    let ren = common::source(HOME).unwrap().region.settlement.buildings[0]
        .resident
        .id;
    let sim = hamlet(2);
    let mut net = Net {
        server: manual(server(sim, KEY, SEATS, None)),
        clients: [manual(client()), manual(client())],
    };
    for client in &mut net.clients {
        client.init_resource::<Faults>().add_systems(
            PreUpdate,
            impair
                .after(LinkSystems::Receive)
                .before(ConnectionSystems::Receive),
        );
    }
    net.pump(SETTLE);

    // No v4 to v8 build can take a seat in a v9 zone, and a v9
    // connection without a seat token is refused once it connects.
    net.server
        .world_mut()
        .resource_mut::<ZoneServer>()
        .pause(true);
    let manual_token = |protocol_id| Authentication::Manual {
        server_addr: common::addr(4000),
        client_id: 3,
        private_key: KEY,
        protocol_id,
    };
    for version in [
        0x454C_4E41_5448_0004,
        0x454C_4E41_5448_0005,
        0x454C_4E41_5448_0006,
        0x454C_4E41_5448_0007,
        0x454C_4E41_5448_0008,
    ] {
        let mut legacy = manual(client());
        join_local(&mut legacy, &mut net.server, manual_token(version)).unwrap();
        for _ in 0..60 {
            legacy.update();
            net.pump(1);
        }
        assert_eq!(net.zone().slot(PeerId::Netcode(3)), None);
        assert!(ZoneView::read(&mut legacy).owner.is_none());
        assert_eq!(net.zone().refused(), 0);
    }
    let mut unsigned = manual(client());
    join_local(&mut unsigned, &mut net.server, manual_token(PROTOCOL_ID)).unwrap();
    for _ in 0..60 {
        unsigned.update();
        net.pump(1);
    }
    assert_eq!(net.zone().slot(PeerId::Netcode(3)), None);
    assert!(ZoneView::read(&mut unsigned).owner.is_none());
    assert_eq!(
        net.zone().refusals().collect::<Vec<_>>(),
        [&(PeerId::Netcode(3), Refusal::Missing)]
    );
    leave(&mut unsigned);
    unsigned.update();
    net.server
        .world_mut()
        .resource_mut::<ZoneServer>()
        .pause(false);

    // Each client is seated on the seat its token names and sees the other.
    net.join(0);
    net.join(1);
    net.pump(SETTLE);
    assert_eq!(net.owner(0).unwrap().slot, 0);
    assert_eq!(net.owner(1).unwrap().slot, 1);
    assert_eq!(net.zone().slot(PeerId::Netcode(1)), Some(0));
    assert_eq!(net.zone().slot(PeerId::Netcode(2)), Some(1));
    let [a, b] = net.settled();
    assert!(a.poses.contains_key(&Who::Actor(1)), "{a:?}");
    assert!(b.poses.contains_key(&Who::Actor(0)), "{b:?}");

    // A jump by one client is seen in the air by the other.
    let ground = a.poses[&Who::Actor(1)].0[1];
    submit(&mut net.clients[1], Move([0, 75, 0]), 1).unwrap();
    let seen = |net: &mut Net| net.view(0).poses[&Who::Actor(1)].0[1];
    net.until("the other client to see the jump", |net| {
        seen(net) > ground + 500
    });
    // The capsule comes to rest within a few millimetres of where it stood.
    net.until("the landing", |net| seen(net) <= ground + 5);

    // A refused intent is reported to its sender alone and moves nothing.
    let before = net.me(1);
    let refused = net.run(1, Gift(ren, 0), 30);
    let rejected = net.owner(1).unwrap().rejected.expect("rejection reported");
    assert_eq!(rejected.seq, refused);
    assert_eq!(rejected.reason, "Outside interaction range");
    assert_eq!(net.me(1), before);
    assert_eq!(net.owner(0).unwrap().rejected, None);

    // Both move at once: one leaves for the far south while the other walks to
    // the clay, gathers twice and fires a pot beside the cottage.
    let leaving = submit(&mut net.clients[1], Move([0, 0, 75]), 187).unwrap();
    net.walk(0, &[[14_950, 15_450], CLAY_PIT]);
    net.work(0, Gather, Task::Gather);
    net.walk(0, &[REED_BED]);
    net.work(0, Gather, Task::Gather);
    assert_eq!(
        kinds(&net.owner(0).unwrap()),
        [ItemKind::Clay, ItemKind::Reed]
    );
    net.work(0, Craft(ItemKind::Pot), Task::Craft(ItemKind::Pot));
    let pot = net.owner(0).unwrap().inventory;
    assert_eq!(kinds(&net.owner(0).unwrap()), [ItemKind::Pot]);
    assert_eq!(pot.items()[0].provenance.unwrap().maker_id, 0);
    net.until("the walk south", |net| {
        net.owner(1)
            .is_some_and(|owner| owner.seq == leaving && owner.remaining == 0)
    });
    net.walk(1, &[FAR_SOUTH]);

    // Two cells apart, neither client is sent the other, and the far client is
    // sent no residents. Each holds exactly what the server's rule allows.
    let [a, b] = net.settled();
    assert!(!a.poses.contains_key(&Who::Actor(1)), "{a:?}");
    assert!(a.poses.contains_key(&Who::Resident(0)), "{a:?}");
    assert_eq!(b.poses.keys().collect::<Vec<_>>(), [&Who::Actor(1)]);
    assert_eq!(a.poses, net.zone().visible_to(0));
    assert_eq!(b.poses, net.zone().visible_to(1));
    assert_eq!(a.stamp, b.stamp);
    assert_ne!(a.digest().unwrap(), b.digest().unwrap());

    // Cross the 24 m cell boundary repeatedly. Check actual replicated entities
    // as well as the map, which would conceal duplicate identities.
    for z in [23_900, 24_100].repeat(4) {
        net.walk(1, &[[FAR_SOUTH[0], z]]);
        for (slot, view) in net.settled().into_iter().enumerate() {
            assert_eq!(view.poses, net.zone().visible_to(slot));
            assert_eq!(net.bodies(slot), view.poses.len());
            assert_eq!(
                view.poses.contains_key(&Who::Actor(1 - slot as u16)),
                z < 24_000
            );
        }
    }

    // The potter disconnects. The seat and the pot stay, the zone keeps
    // running and the other client keeps receiving it.
    leave(&mut net.clients[0]);
    net.until("the server to notice", |net| !net.zone().connected(0));
    assert_eq!(net.zone().slot(PeerId::Netcode(1)), Some(0));
    let tick = net.view(1).stamp.unwrap().tick;
    net.pump(TICKS_PER_SECOND as usize);
    assert!(net.view(1).stamp.unwrap().tick >= tick + u64::from(TICKS_PER_SECOND) - 5);
    assert!(net.zone().connected(1));

    // The same id gets the same seat back, pot and position included.
    net.join(0);
    net.pump(SETTLE);
    let back = net.owner(0).unwrap();
    assert_eq!((back.slot, &back.inventory), (0, &pot));
    assert_eq!(net.zone().slot(PeerId::Netcode(1)), Some(0));
    assert!(net.zone().connected(0));
    let [x, _, z] = net.me(0);
    assert!((x - REED_BED[0]).abs() <= 40 && (z - REED_BED[1]).abs() <= 40);

    // Reclaim the occupied seat repeatedly while an input is still held. Its
    // numbering continues, so each new submission is newer than the last link's.
    for _ in 0..8 {
        let seq = net.owner(0).unwrap().seq + 1;
        assert_eq!(
            submit(&mut net.clients[0], Gather, MAX_HOLD_TICKS),
            Some(seq)
        );
        net.until("active hold", |net| {
            net.owner(0).is_some_and(|s| s.remaining > 0)
        });
        leave(&mut net.clients[0]);
        net.until("seat release", |net| !net.zone().connected(0));
        net.join(0);
        let [owner, other] = net.settled();
        let state = owner.owner.unwrap();
        assert_eq!((state.slot, state.seq, state.remaining), (0, seq, 0));
        assert_eq!(state.inventory, pot);
        assert_eq!(state.task, None);
        assert_eq!(other.owner.unwrap().slot, 1);
        assert_eq!(net.bodies(0), owner.poses.len());
        assert_eq!(owner.poses, net.zone().visible_to(0));
    }
    // The returned client can cook and consume a ration without changing
    // the other seat's work rate or the pot's inventory slot.
    for _ in 0..2 {
        net.work(0, Gather, Task::Gather);
    }
    let ration = ItemKind::WayfarerRation;
    net.work(0, Craft(ration), Task::Craft(ration));
    assert_eq!(kinds(&net.owner(0).unwrap()), [ItemKind::Pot, ration]);
    net.run(0, UseItem(1), 1);
    let owner = net.owner(0).unwrap();
    assert_eq!(owner.inventory, pot);
    assert_eq!(owner.boosts.crafts, 3);
    assert_eq!(owner.work_ticks[1], 60);
    assert_eq!(net.owner(1).unwrap().work_ticks[1], 120);
    assert_eq!(
        owner.commissions[0],
        net.zone().sim(0).unwrap().commission(0)
    );
    assert!(owner.commissions[0].is_some());

    // Rejoin while buffed with an undelivered crafted item and an open order.
    leave(&mut net.clients[0]);
    net.until("buffed disconnect", |net| !net.zone().connected(0));
    net.join(0);
    let back = net.owner(0).unwrap();
    assert_eq!(back.inventory, pot);
    assert_eq!(back.boosts, owner.boosts);
    assert_eq!(back.commissions, owner.commissions);
    assert_eq!(back.work_ticks, owner.work_ticks);

    // The returned client catches the potter and gives the pot away.
    let resident = net.zone().sim(0).unwrap().slot(ren).unwrap();
    for _ in 0..200 {
        let [px, _, pz] = net.me(0);
        let [x, _, z] = net.view(0).poses[&Who::Resident(resident as u16)].0;
        let (dx, dz) = (i64::from(x - px), i64::from(z - pz));
        if (dx * dx + dz * dz).isqrt() <= 1_200 {
            break;
        }
        let distance = (dx * dx + dz * dz).isqrt() + 1;
        let step = [(dx * 75 / distance) as i16, 0, (dz * 75 / distance) as i16];
        net.run(0, Move(step), 10);
    }
    net.run(0, Gift(ren, 0), 1);
    let owner = net.owner(0).unwrap();
    assert_eq!(owner.rejected, None);
    assert!(owner.inventory.items().is_empty());
    let routine = &net.zone().sim(0).unwrap().residents()[resident].routine;
    assert_eq!(routine.people[&0].gifts, 1);
    assert!(!routine.people.contains_key(&1));

    let seq = net.run(0, Help(ren), 1);
    let owner = net.owner(0).unwrap();
    assert_eq!(owner.seq, seq);
    assert_eq!(
        owner.help,
        Some(HelpReply {
            resident: resident as u16,
            line: HelpLine::Offer(owner.commissions[resident].unwrap()),
        })
    );
    assert_eq!(net.owner(1).unwrap().help, None);
    net.run(1, Help(ren), 1);
    assert_eq!(net.owner(1).unwrap().help, None);
    net.run(0, Move([0; 3]), 0);
    assert_eq!(net.owner(0).unwrap().help, None);

    // The far client walks back into the same cell as the potter.
    let [x, _, z] = net.me(0);
    let inward =
        |at: i32| at + 800 * (at.div_euclid(AOI_CELL_MM) * AOI_CELL_MM + 4_000 - at).signum();
    net.walk(1, &[[14_950, 16_500], [inward(x), inward(z).max(16_000)]]);

    // Convergence. With the simulation stopped, both clients hold the server's
    // tick and BLAKE3 digest, the same bodies at the same positions, and a
    // replay of the server's journal reproduces that digest.
    let [a, b] = net.settled();
    let zone = net.zone();
    assert_eq!(zone.fault(), None);
    let stamp = ZoneStamp {
        bridge: zone.atlas().bridge(),
        tick: zone.atlas().tick(),
        digest: zone.atlas().digest().unwrap(),
        rules_digest: zone.atlas().rules_digest(),
    };
    assert_eq!(a.stamp.as_ref(), Some(&stamp));
    assert_eq!(b.stamp.as_ref(), Some(&stamp));
    let replayed = replay(hamlet(2), zone.frames()).unwrap();
    assert_eq!(replayed.tick(), stamp.tick);
    assert_eq!(replayed.digest().unwrap(), stamp.digest);
    assert_eq!(a.poses, zone.visible_to(0));
    assert_eq!(b.poses, zone.visible_to(1));
    assert_eq!(a.poses, b.poses);
    assert_eq!(a.poses.len(), 4, "{a:?}");
    assert_eq!(a.digest().unwrap(), b.digest().unwrap());
    for (who, at) in &a.poses {
        let truth = match *who {
            Who::Actor(slot) => zone.sim(0).unwrap().actor(slot as usize).unwrap(),
            Who::Resident(slot) => zone.sim(0).unwrap().residents()[slot as usize].position(),
            Who::Wildlife(_) => panic!("no wildlife was spawned"),
        };
        assert_eq!(*at, truth, "{who:?}");
    }
    // The reconnect left no stale copies behind.
    assert_eq!(net.bodies(0), 4);
    assert_eq!(net.bodies(1), 4);

    // Equal local cells across a border must not share a room, even with
    // identical resident indices. Inspect raw replicas as well as ZoneView.
    let south = RegionId { z: 1, ..HOME };
    for who in [0, 1] {
        net.walk(who, &[[14_950, 16_500], FAR_SOUTH]);
    }
    net.cross_under_loss(1, 75, south);
    let [a, b] = net.settled();
    assert_eq!(a.owner.unwrap().region, Some(HOME));
    assert_eq!(b.owner.unwrap().region, Some(south));
    assert_eq!(cell(PositionMm(net.me(0))), cell(PositionMm(net.me(1))));
    for (slot, poses) in [a.poses, b.poses].iter().enumerate() {
        assert_eq!(*poses, net.zone().visible_to(slot));
        assert_eq!(poses.len(), net.bodies(slot));
        assert!(!poses.contains_key(&Who::Actor((1 - slot) as u16)));
    }
    net.cross_under_loss(0, 75, south);
    let stopped = net.zone().atlas().region([0, 0]).unwrap().tick();
    net.pump(2 * TICKS_PER_SECOND as usize);
    assert_eq!(
        net.zone().atlas().status([0, 0]),
        Some(RegionStatus::Dormant { since: stopped })
    );
    let saved = net.zone().atlas().save().unwrap();
    let restored = Atlas::restore(common::source, &saved).unwrap();
    assert_eq!(restored.save().unwrap(), saved);
    assert!(restored.region([0, 0]).is_none());
    net.cross_under_loss(0, -75, HOME);
    let [a, b] = net.settled();
    let zone = net.zone();
    assert_eq!(a.owner.unwrap().region, Some(HOME));
    assert_eq!(b.owner.unwrap().region, Some(south));
    assert_eq!(a.poses, zone.visible_to(0));
    assert_eq!(b.poses, zone.visible_to(1));
    assert_eq!(zone.sim(0).unwrap().tick(), zone.atlas().tick());
    assert_eq!(
        zone.sim(0).unwrap().residents()[resident].routine.people[&0].gifts,
        1
    );
    assert_eq!(
        replay(hamlet(2), zone.frames()).unwrap().save().unwrap(),
        zone.atlas().save().unwrap()
    );
    // Compare a return from the stored delta with the still-loaded world.
    let mut skip = restored.tick();
    let remaining = zone
        .frames()
        .iter()
        .filter_map(|(ticks, intents)| {
            let used = skip.min(u64::from(*ticks));
            skip -= used;
            let left = *ticks - used as u32;
            (left > 0).then(|| (left, intents.clone()))
        })
        .collect();
    let resumed = replay(restored, &remaining).unwrap();
    assert_eq!(resumed.save().unwrap(), zone.atlas().save().unwrap());
}
