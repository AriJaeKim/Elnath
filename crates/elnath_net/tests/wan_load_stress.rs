//! Four real Lightyear clients on in-process links. One scenario per binary,
//! as in convergence.rs. Only the packet schedule and app clocks are simulated.
//! The first scenario drops one packet in eight and delays the rest by 0 to 4
//! ticks. The sustained profiles drop packets at random. Every stream is seeded
//! independently per seat and direction.
mod common;

use bevy_app::{App, PostUpdate, PreUpdate};
use bevy_ecs::prelude::*;
use common::{KEY, SEATS, hamlet, manual, token};
use elnath_net::*;
use elnath_sim::{ItemKind, RegionIntent::*, TICKS_PER_SECOND, Task};
use lightyear::prelude::{ConnectionSystems, Link, LinkSystems, client::Remote};
use lightyear_link::{RecvPayload, SendPayload};
use std::collections::BTreeMap;

const PLAYERS: usize = 4;
const SECOND: usize = TICKS_PER_SECOND as usize;
const LOAD_TICKS: usize = 8 * SECOND;
const RECOVERY_TICKS: usize = 5 * SECOND;
const BLACKOUT_TICKS: usize = 24;
// Regression ceiling per seat, per direction, including retransmissions.
const BUDGET_BYTES_PER_SECOND: u64 = 128 * 1024;
const SUSTAINED_TICKS: usize = 3 * SECOND;
const SOAK_TICKS: usize = 60 * SECOND;
// Caps in ticks, not wall time.
const ACK_CAP: usize = SECOND;
const REJOIN_CAP: usize = 3 * SECOND / 2;

#[derive(Clone, Copy, Default)]
enum Mode {
    #[default]
    Clean,
    Impaired,
    Sustained(Profile),
    Blackout,
}

/// Random loss, and a uniform delay of 0 to `jitter` ticks.
#[derive(Clone, Copy)]
struct Profile {
    loss_percent: usize,
    jitter: usize,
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
    /// xorshift32, an independent stream per seat and direction.
    fn random(&mut self) -> usize {
        self.seed ^= self.seed << 13;
        self.seed ^= self.seed >> 17;
        self.seed ^= self.seed << 5;
        self.seed as usize
    }

    fn advance(&mut self, mode: Mode, packets: impl Iterator<Item = P>) -> Vec<P> {
        self.tick += 1;
        let mut ready = Vec::new();
        for packet in packets {
            match mode {
                Mode::Clean => ready.push(packet),
                Mode::Blackout => self.blocked += 1,
                Mode::Impaired | Mode::Sustained(_) => {
                    self.bytes += packet.as_ref().len() as u64;
                    self.seen += 1;
                    let (lost, jitter) = match mode {
                        Mode::Sustained(p) => (self.random() % 100 < p.loss_percent, p.jitter),
                        _ => (self.seen.is_multiple_of(8), 4),
                    };
                    if lost {
                        self.dropped += 1;
                        continue;
                    }
                    let delay = self.random() % (jitter + 1);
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

impl Wan {
    fn new(slot: usize) -> Self {
        let mut wan = Self::default();
        wan.down.seed = 0x51ab_3000 + slot as u32;
        wan.up.seed = 0xaced_4000 + slot as u32;
        wan
    }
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

/// One seat's place in the sustained scenario.
#[derive(Clone, Copy)]
enum Phase {
    Playing,
    Leaving(usize),
    Joining(usize),
}

impl Load {
    fn new() -> Self {
        Self {
            server: manual(server(hamlet(PLAYERS), KEY, SEATS, None)),
            clients: std::array::from_fn(|slot| {
                let mut app = manual(client());
                app.insert_resource(Wan::new(slot))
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
        }
    }

    fn set_mode(&mut self, mode: Mode) {
        for client in &mut self.clients {
            client.world_mut().resource_mut::<Wan>().mode = mode;
        }
    }

    /// Hold random loss and jitter for the whole run while every seat walks
    /// back and forth and two seats leave and rejoin through the bad link.
    fn sustained(&mut self, profile: Profile, total: usize, history: &mut BTreeMap<u64, String>) {
        for (slot, client) in self.clients.iter_mut().enumerate() {
            client.insert_resource(Wan::new(slot));
        }
        self.set_mode(Mode::Sustained(profile));
        // Even the slowest allowed rejoin must end in time to submit again.
        let departures = [(total / 5, 1), (total / 3, 2)];
        assert!(
            departures
                .iter()
                .all(|(at, _)| at + REJOIN_CAP + ACK_CAP / 4 < total)
        );
        let mut windows: Vec<ServerMetrics> = Vec::new();
        let mut phase = [Phase::Playing; PLAYERS];
        let mut newest = [0; PLAYERS];
        let mut checked = [0; PLAYERS];
        // The submission each seat waits on, and the frame it was sent.
        let mut sent: [Option<(u32, usize)>; PLAYERS] = [None; PLAYERS];
        // The numbers a seat may resume from after it leaves.
        let mut numbers = [const { 0..=0 }; PLAYERS];
        let mut holds = [0; PLAYERS];
        let (mut acks, mut rejoins) = (Vec::new(), Vec::new());
        for frame in 0..total {
            if let Some(slot) = departures
                .iter()
                .find_map(|&(at, slot)| (at == frame).then_some(slot))
            {
                // The seat may or may not have accepted the submission in flight.
                let (last, _) = sent[slot].take().unwrap();
                numbers[slot] = self.owner(slot).seq..=last;
                leave(&mut self.clients[slot]);
                phase[slot] = Phase::Leaving(frame);
            }
            for slot in 0..PLAYERS {
                match phase[slot] {
                    Phase::Leaving(at) if !self.zone().connected(slot) => {
                        // Packets of the closed link must not reach the new one.
                        let mut wan = self.clients[slot].world_mut().resource_mut::<Wan>();
                        wan.down.pending.clear();
                        wan.up.pending.clear();
                        let auth = token(slot as u64 + 1, 4000);
                        join_local(&mut self.clients[slot], &mut self.server, auth).unwrap();
                        phase[slot] = Phase::Joining(at);
                    }
                    Phase::Joining(at) => {
                        let owner = self.clients[slot].world().resource::<Owner>();
                        if let Some(state) = &owner.state {
                            // The seat keeps its numbering across links.
                            assert_eq!(state.slot, slot as u16);
                            assert!(
                                numbers[slot].contains(&state.seq),
                                "seat {slot} resumed at {}, not in {:?}",
                                state.seq,
                                numbers[slot]
                            );
                            rejoins.push(frame - at);
                            (phase[slot], newest[slot]) = (Phase::Playing, 0);
                        } else {
                            assert!(frame - at <= REJOIN_CAP, "seat {slot} could not rejoin");
                        }
                    }
                    Phase::Playing => {
                        let owner = self.owner(slot);
                        assert_eq!(owner.rejected, None);
                        let (seq, idle) = (owner.seq, owner.remaining == 0);
                        if let Some((expected, at)) = sent[slot] {
                            if seq != expected {
                                assert!(frame - at <= ACK_CAP, "seat {slot} lost a submission");
                                continue;
                            }
                            if holds[slot] % 2 == 1 {
                                acks.push(frame - at);
                                holds[slot] += 1;
                            }
                        }
                        if idle {
                            let dz = if holds[slot] % 4 == 0 { 75 } else { -75 };
                            let seq = submit(&mut self.clients[slot], Move([0, 0, dz]), 20);
                            sent[slot] = Some((seq.unwrap(), frame));
                            holds[slot] += 1;
                        }
                    }
                    Phase::Leaving(at) => {
                        assert!(frame - at <= REJOIN_CAP, "seat {slot} never left");
                    }
                }
            }
            self.pump(1);
            let atlas = self.zone().atlas();
            history.insert(atlas.tick(), atlas.digest().unwrap());
            for slot in 0..PLAYERS {
                if !matches!(phase[slot], Phase::Playing) {
                    continue;
                }
                // Loss may delay a client, but every state it shows is one the
                // server really had, in order.
                let Some(stamp) = ZoneView::read(&mut self.clients[slot]).stamp else {
                    // Owner state can arrive before the first stamp of a new link.
                    assert_eq!(newest[slot], 0, "seat {slot} lost its stamp");
                    continue;
                };
                assert!(stamp.tick >= newest[slot], "seat {slot} went back in time");
                if let Some(digest) = history.get(&stamp.tick) {
                    assert_eq!(digest, &stamp.digest, "seat {slot} at tick {}", stamp.tick);
                    checked[slot] += usize::from(stamp.tick > newest[slot]);
                }
                newest[slot] = stamp.tick;
            }
            if (frame + 1).is_multiple_of(SECOND) {
                let m = self.zone().metrics();
                assert_eq!(m.samples, SECOND);
                assert!(m.p50_us <= m.p95_us && m.p95_us <= m.max_us);
                for rate in [m.sent_bytes_per_second, m.received_bytes_per_second] {
                    assert!((1..=BUDGET_BYTES_PER_SECOND * PLAYERS as u64).contains(&rate));
                }
                windows.push(m);
                for client in &mut self.clients {
                    let mut wan = client.world_mut().resource_mut::<Wan>();
                    wan.down.finish_second();
                    wan.up.finish_second();
                }
            }
        }
        self.set_mode(Mode::Clean);
        for _ in 0..ACK_CAP {
            let settled = |slot: usize| {
                let owner = self.owner(slot);
                owner.seq == sent[slot].unwrap().0 && owner.remaining == 0
            };
            if (0..PLAYERS).all(settled) {
                break;
            }
            self.pump(1);
        }
        self.pump(profile.jitter);
        self.check_seats(&[]);

        // Jitter lets newer stamps overtake older ones, which are then skipped.
        // At 10% loss about two in five show, and a seat may be away for half
        // of the default run.
        assert!(checked.iter().all(|&n| n >= total / 8), "{checked:?}");
        assert_eq!(rejoins.len(), 2);
        acks.sort_unstable();
        assert!(
            acks.len() >= total / SECOND * PLAYERS,
            "{} acks",
            acks.len()
        );
        let (mut seen, mut dropped, mut reordered, mut peak) = (0, 0, 0, 0);
        for client in &self.clients {
            let wan = client.world().resource::<Wan>();
            assert!(wan.down.pending.is_empty() && wan.up.pending.is_empty());
            seen += wan.down.seen + wan.up.seen;
            dropped += wan.down.dropped + wan.up.dropped;
            reordered += wan.down.reordered + wan.up.reordered;
            peak = peak
                .max(wan.down.peak_bytes_per_second)
                .max(wan.up.peak_bytes_per_second);
        }
        assert!(
            seen >= 4 * total && reordered > 0,
            "{seen} seen, {reordered} reordered"
        );
        let nominal = profile.loss_percent * seen;
        assert!((nominal / 2..=nominal * 3 / 2).contains(&(100 * dropped)));
        // These are host times, so a busy host can stall any one window. Judge
        // the best one: half its ticks must meet the 60 Hz deadline and p95 may
        // take four. A server that is always late still fails.
        let best = |f: fn(&ServerMetrics) -> u64| windows.iter().map(f).min().unwrap();
        let (p50, p95, max) = (best(|m| m.p50_us), best(|m| m.p95_us), best(|m| m.max_us));
        let tick_us = TICK.as_micros() as u64;
        assert!(
            p50 <= tick_us && p95 <= 4 * tick_us,
            "p50 {p50} p95 {p95} us, tick {tick_us} us"
        );
        eprintln!(
            "{}% loss, 0-{} tick jitter, {total} ticks: {seen} packets, {dropped} \
             dropped, {reordered} reordered, peak {peak} B/s per seat direction; ack ticks p50 {} \
             p95 {} max {}; rejoin ticks {rejoins:?}; best window us p50 {p50} p95 {p95} max \
             {max}, worst p95 {} max {}; server B/s tx {} rx {}; stamps {checked:?}",
            profile.loss_percent,
            profile.jitter,
            acks[acks.len() / 2],
            acks[acks.len() * 95 / 100],
            acks[acks.len() - 1],
            windows.iter().map(|m| m.p95_us).max().unwrap(),
            windows.iter().map(|m| m.max_us).max().unwrap(),
            windows
                .iter()
                .map(|m| m.sent_bytes_per_second)
                .max()
                .unwrap(),
            windows
                .iter()
                .map(|m| m.received_bytes_per_second)
                .max()
                .unwrap(),
        );
    }

    /// Step the journal again and compare every tick, not only the last one.
    fn replay_matches(&self, history: &BTreeMap<u64, String>) {
        let mut atlas = hamlet(PLAYERS);
        let mut matched = 0;
        for (ticks, inputs) in self.zone().frames() {
            for _ in 0..*ticks {
                atlas.step(inputs).unwrap();
                if let Some(digest) = history.get(&atlas.tick()) {
                    assert_eq!(&atlas.digest().unwrap(), digest, "tick {}", atlas.tick());
                    matched += 1;
                }
            }
        }
        assert_eq!(matched, history.len());
    }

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
        self.set_mode(Mode::Impaired);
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
                self.set_mode(Mode::Clean);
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
            rules_digest: replayed.rules_digest(),
            world_id: zone.world_id(),
            world_generation: zone.world_generation(),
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

// One default test: Lightyear apps do not share a process across test threads.
#[test]
fn sustained_loss_jitter_blackouts_and_seat_churn() {
    periodic_loss_blackouts_and_churn();
    profiles(SUSTAINED_TICKS);
}

/// Run alone: `cargo test -p elnath_net --test wan_load_stress -- --ignored`.
#[test]
#[ignore = "two simulated minutes of sustained loss"]
fn one_minute_soak_at_each_loss_rate() {
    profiles(SOAK_TICKS);
}

fn profiles(ticks: usize) {
    let (mut load, mut history) = (Load::new(), BTreeMap::new());
    load.join(&[0, 1, 2, 3].map(|slot| (slot, 0)));
    for (loss_percent, jitter) in [(5, 3), (10, 6)] {
        let profile = Profile {
            loss_percent,
            jitter,
        };
        load.sustained(profile, ticks, &mut history);
    }
    load.verify();
    load.replay_matches(&history);
    assert_eq!(history.len(), 2 * ticks);
}

fn periodic_loss_blackouts_and_churn() {
    let mut load = Load::new();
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
