//! Four real Lightyear clients on in-process links. One scenario per binary,
//! as in convergence.rs. Only the packet schedule and app clocks are simulated.
//! Loss is periodic (one packet in eight). Jitter is seeded independently
//! per seat and direction and delays surviving packets by 0 to 4 ticks.
mod common;

use bevy_app::{App, PostUpdate, PreUpdate};
use bevy_ecs::prelude::*;
use common::{KEY, SEATS, hamlet, manual, token};
use elnath_net::*;
use elnath_sim::{ItemKind, RegionIntent::*, TICKS_PER_SECOND, Task};
use lightyear::prelude::{ConnectionSystems, Link, LinkSystems, client::Remote};
use lightyear_link::{RecvPayload, SendPayload};

const PLAYERS: usize = 4;
const SECOND: usize = TICKS_PER_SECOND as usize;
const LOAD_TICKS: usize = 8 * SECOND;
const RECOVERY_TICKS: usize = 5 * SECOND;
const BLACKOUT_TICKS: usize = 24;
// Regression ceiling per seat, per direction, including retransmissions.
const BUDGET_BYTES_PER_SECOND: u64 = 128 * 1024;

#[derive(Clone, Copy, Default)]
enum Mode {
    #[default]
    Clean,
    Impaired,
    Blackout,
}

#[derive(Default)]
struct Pipe<P> {
    seed: u32,
    tick: usize,
    seen: usize,
    dropped: usize,
    reordered: usize,
    latest: usize,
    blocked: usize,
    bytes: u64,
    peak_bytes_per_second: u64,
    // Release tick, original packet number and encrypted payload.
    pending: Vec<(usize, usize, P)>,
}

impl<P: AsRef<[u8]> + Default> Pipe<P> {
    fn advance(&mut self, mode: Mode, packets: impl Iterator<Item = P>) -> Vec<P> {
        self.tick += 1;
        let mut ready = Vec::new();
        for packet in packets {
            match mode {
                Mode::Clean => ready.push(packet),
                Mode::Blackout => self.blocked += 1,
                Mode::Impaired => {
                    self.bytes += packet.as_ref().len() as u64;
                    self.seen += 1;
                    if self.seen.is_multiple_of(8) {
                        self.dropped += 1;
                        continue;
                    }
                    // xorshift32, independent stream per seat and direction.
                    self.seed ^= self.seed << 13;
                    self.seed ^= self.seed >> 17;
                    self.seed ^= self.seed << 5;
                    let delay = self.seed as usize % 5;
                    self.pending.push((self.tick + delay, self.seen, packet));
                }
            }
        }
        self.pending.retain_mut(|(due, number, packet)| {
            if *due > self.tick {
                return true;
            }
            if *number < self.latest {
                self.reordered += 1;
            }
            self.latest = self.latest.max(*number);
            ready.push(std::mem::take(packet));
            false
        });
        ready
    }

    fn finish_second(&mut self) {
        let bytes = std::mem::take(&mut self.bytes);
        assert!(
            (1..=BUDGET_BYTES_PER_SECOND).contains(&bytes),
            "{bytes} B/s"
        );
        self.peak_bytes_per_second = self.peak_bytes_per_second.max(bytes);
    }

    fn check(&self) {
        assert!(self.seen >= 100 && self.reordered > 0);
        assert!((10 * self.seen..=15 * self.seen).contains(&(100 * self.dropped)));
        assert!(self.pending.is_empty());
    }
}

#[derive(Resource, Default)]
struct Wan {
    mode: Mode,
    down: Pipe<RecvPayload>,
    up: Pipe<SendPayload>,
}

fn receive(mut links: Query<&mut Link>, mut wan: ResMut<Wan>) {
    let mode = wan.mode;
    for mut link in &mut links {
        for packet in wan.down.advance(mode, link.recv.drain()) {
            link.recv.push_raw(packet);
        }
    }
}

fn send(mut links: Query<&mut Link>, mut wan: ResMut<Wan>) {
    let mode = wan.mode;
    for mut link in &mut links {
        for packet in wan.up.advance(mode, link.send.drain()) {
            link.send.push(packet);
        }
    }
}

struct Load {
    server: App,
    clients: [App; PLAYERS],
}

impl Load {
    fn zone(&self) -> &ZoneServer {
        self.server.world().resource()
    }

    fn owner(&self, slot: usize) -> &OwnerState {
        self.clients[slot]
            .world()
            .resource::<Owner>()
            .state
            .as_ref()
            .unwrap()
    }

    fn pump(&mut self, ticks: usize) {
        for _ in 0..ticks {
            for client in &mut self.clients {
                client.update();
            }
            self.server.update();
            assert_eq!(self.zone().fault(), None);
        }
    }

    /// Each slot with the newest submission its seat has accepted.
    fn join(&mut self, seats: &[(usize, u32)]) {
        for &(slot, _) in seats {
            join_local(
                &mut self.clients[slot],
                &mut self.server,
                token(slot as u64 + 1, 4000),
            )
            .unwrap();
        }
        self.pump(20);
        self.check_seats(&[]);
        for &(slot, seq) in seats {
            let state = self.owner(slot);
            assert_eq!(
                (state.slot, state.seq, state.remaining),
                (slot as u16, seq, 0)
            );
        }
    }

    fn check_seats(&mut self, absent: &[usize]) {
        let zone = self.zone();
        assert_eq!(zone.refused(), 0);
        assert_eq!(zone.metrics().connected_clients, PLAYERS - absent.len());
        for slot in 0..PLAYERS {
            assert_eq!(zone.connected(slot), !absent.contains(&slot));
            assert_eq!(zone.slot(PeerId::Netcode(slot as u64 + 1)), Some(slot));
        }
        let world = self.server.world_mut();
        let mut actors: Vec<_> = world
            .query::<&Who>()
            .iter(world)
            .filter_map(|who| {
                if let Who::Actor(i) = who {
                    Some(*i as usize)
                } else {
                    None
                }
            })
            .collect();
        actors.sort_unstable();
        assert_eq!(
            actors,
            (0..PLAYERS)
                .filter(|i| !absent.contains(i))
                .collect::<Vec<_>>()
        );
    }

    fn impaired(&mut self) {
        for client in &mut self.clients {
            client.world_mut().resource_mut::<Wan>().mode = Mode::Impaired;
        }
        let start = self.zone().atlas().tick();
        // Two travelers head across opposite borders. A third stops two
        // cells south of the potter, still in the home region.
        for (slot, dz, ticks) in [(1, 75, 380), (2, -75, 310), (3, 75, 187)] {
            submit(&mut self.clients[slot], Move([0, 0, dz]), ticks).unwrap();
        }
        // From the cottage's east wall, walk south, then west to the clay.
        // A late retry must never let a new submission cut the previous hold short.
        let [gather, craft] = self.owner(0).work_ticks;
        let route = [
            (Move([0, 0, 75]), 46),
            (Move([-75, 0, 0]), 53),
            (Gather, gather),
            (Move([75, 0, 0]), 20),
            (Gather, gather),
            (Craft(ItemKind::Pot), craft),
        ];
        let mut route = route.into_iter();
        let mut seq = self.owner(0).seq;
        for frame in 0..LOAD_TICKS + RECOVERY_TICKS {
            if frame == LOAD_TICKS {
                assert_eq!(self.zone().atlas().tick() - start, LOAD_TICKS as u64);
                eprintln!("{LOAD_TICKS} impaired ticks: {:?}", self.zone().metrics());
                for client in &mut self.clients {
                    client.world_mut().resource_mut::<Wan>().mode = Mode::Clean;
                }
            }
            let owner = self.owner(0);
            if owner.seq == seq && owner.remaining == 0 {
                assert_eq!(owner.rejected, None);
                if let Some((intent, ticks)) = route.next() {
                    seq = submit(&mut self.clients[0], intent, ticks).unwrap();
                } else if frame >= LOAD_TICKS {
                    break;
                }
            }
            self.pump(1);
            if frame < LOAD_TICKS && (frame + 1).is_multiple_of(SECOND) {
                self.budget();
            }
        }
        assert_eq!(route.len(), 0, "potter route timed out");
        assert_eq!((self.owner(0).seq, self.owner(0).remaining), (seq, 0));
        let zone = self.zone();
        let positions =
            std::array::from_fn::<_, PLAYERS, _>(|i| zone.atlas().whereabouts(i).unwrap());
        assert_eq!(positions.map(|p| p.0), [[0, 0], [0, 1], [0, -1], [0, 0]]);
        assert!(!in_interest(cell(positions[0].1), cell(positions[3].1)));
        let inventory = zone.sim(0).unwrap().inventory(0).unwrap().items();
        assert_eq!(inventory.len(), 1);
        assert_eq!(inventory[0].kind, ItemKind::Pot);
        self.verify();
        for (slot, client) in self.clients.iter().enumerate() {
            let wan = client.world().resource::<Wan>();
            wan.down.check();
            wan.up.check();
            eprintln!(
                "seat {slot} down/up packets {}/{}, drops {}/{}, reordered {}/{}, peak B/s {}/{}",
                wan.down.seen,
                wan.up.seen,
                wan.down.dropped,
                wan.up.dropped,
                wan.down.reordered,
                wan.up.reordered,
                wan.down.peak_bytes_per_second,
                wan.up.peak_bytes_per_second
            );
        }
    }

    fn budget(&mut self) {
        let m = self.zone().metrics();
        assert_eq!((m.connected_clients, m.samples), (PLAYERS, SECOND));
        assert!(m.p50_us <= m.p95_us && m.p95_us <= m.max_us);
        for rate in [m.sent_bytes_per_second, m.received_bytes_per_second] {
            assert!((1..=BUDGET_BYTES_PER_SECOND * PLAYERS as u64).contains(&rate));
        }
        for client in &mut self.clients {
            let mut wan = client.world_mut().resource_mut::<Wan>();
            wan.down.finish_second();
            wan.up.finish_second();
        }
    }

    fn blackout(&mut self, slots: &[usize]) {
        let gathers: Vec<_> = slots
            .iter()
            .map(|&slot| {
                let seq = submit(&mut self.clients[slot], Gather, MAX_HOLD_TICKS);
                (slot, seq.unwrap())
            })
            .collect();
        self.pump(10);
        for &slot in slots {
            assert!(self.owner(slot).remaining > BLACKOUT_TICKS as u16);
            let client = &mut self.clients[slot];
            client.world_mut().resource_mut::<Wan>().mode = Mode::Blackout;
            // The release must be lost, leaving the gather active until disconnect.
            submit(client, Move([0; 3]), 0).unwrap();
        }
        let start = self.zone().atlas().tick();
        self.pump(BLACKOUT_TICKS);
        assert_eq!(self.zone().atlas().tick() - start, BLACKOUT_TICKS as u64);
        self.check_seats(&[]);
        for &slot in slots {
            assert_eq!(
                self.zone().sim(slot).unwrap().task(slot).unwrap().0,
                Task::Gather
            );
            let client = &mut self.clients[slot];
            assert!(ZoneView::read(client).stamp.unwrap().tick <= start);
            let mut wan = client.world_mut().resource_mut::<Wan>();
            assert!(wan.up.blocked > 0 && wan.down.blocked > 0);
            wan.mode = Mode::Clean;
            leave(client);
        }
        self.pump(10);
        self.check_seats(slots);
        for &slot in slots {
            assert_eq!(self.zone().sim(slot).unwrap().task(slot), None);
        }
        // The lost release never reached the seat. Its numbering resumes there.
        self.join(&gathers);
    }

    fn verify(&mut self) {
        self.server
            .world_mut()
            .resource_mut::<ZoneServer>()
            .pause(true);
        self.pump(48);
        let zone = self.zone();
        let replayed = replay(hamlet(PLAYERS), zone.frames()).unwrap();
        assert_eq!(replayed.save().unwrap(), zone.atlas().save().unwrap());
        let stamp = ZoneStamp {
            tick: replayed.tick(),
            digest: replayed.digest().unwrap(),
            bridge: replayed.bridge(),
        };
        assert_eq!(stamp.digest, zone.atlas().digest().unwrap());
        eprintln!("Replay matched at tick {}: {}", stamp.tick, stamp.digest);
        for slot in 0..PLAYERS {
            let view = ZoneView::read(&mut self.clients[slot]);
            let owner = view.owner.unwrap();
            let (region, position) = replayed.whereabouts(slot).unwrap();
            let id = owner.region.unwrap();
            assert_eq!(id.seed, replayed.seed());
            assert_eq!([id.x, id.z], region);
            assert_eq!(view.poses.get(&Who::Actor(slot as u16)), Some(&position));
            assert_eq!(owner.body.position, position);
            assert_eq!(owner.remaining, 0);
            assert_eq!(owner.rejected, None);
            assert_eq!(owner.task, None);
            assert_eq!(
                &owner.inventory,
                replayed.region(region).unwrap().inventory(slot).unwrap()
            );
            assert_eq!(view.stamp.as_ref(), Some(&stamp));
            assert_eq!(view.poses, self.zone().visible_to(slot));
            let world = self.clients[slot].world_mut();
            assert_eq!(world.query::<&Who>().iter(world).count(), view.poses.len());
        }
        self.server
            .world_mut()
            .resource_mut::<ZoneServer>()
            .pause(false);
    }
}

#[test]
fn sustained_loss_jitter_blackouts_and_seat_churn() {
    let mut load = Load {
        server: manual(server(hamlet(PLAYERS), KEY, SEATS, None)),
        clients: std::array::from_fn(|slot| {
            let mut app = manual(client());
            let mut wan = Wan::default();
            wan.down.seed = 0x51ab_3000 + slot as u32;
            wan.up.seed = 0xaced_4000 + slot as u32;
            app.insert_resource(wan)
                .add_systems(
                    PreUpdate,
                    receive
                        .after(LinkSystems::Receive)
                        .before(ConnectionSystems::Receive),
                )
                .add_systems(
                    PostUpdate,
                    send.after(ConnectionSystems::Send)
                        .before(LinkSystems::Send),
                );
            app
        }),
    };
    load.join(&[0, 1, 2, 3].map(|slot| (slot, 0)));
    load.impaired();
    load.blackout(&[0, 1]);
    load.blackout(&[2, 3]);
    load.verify();
    for client in &mut load.clients {
        leave(client);
    }
    load.pump(10);
    load.check_seats(&[0, 1, 2, 3]);
    let world = load.server.world_mut();
    assert_eq!(world.query::<&Link>().iter(world).count(), 0);
    for (slot, client) in load.clients.iter_mut().enumerate() {
        let world = client.world_mut();
        assert_eq!(
            world.query::<&Remote>().iter(world).count(),
            0,
            "seat {slot}"
        );
    }
}
