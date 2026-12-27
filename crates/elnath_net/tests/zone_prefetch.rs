//! Two players leave a region in opposite directions and come back after a
//! restart, on a server without prefetch, one whose worker never finishes in
//! time and one whose worker does. Only the warm one spares the tick every
//! generation, and nobody can tell the three apart by anything else.
//! One test per binary: see `convergence.rs`.
mod common;
#[path = "common/gate.rs"]
mod gate;

use bevy_app::App;
use common::{KEY, SEATS, manual, token};
use elnath_net::*;
use elnath_sim::*;
use elnath_worldgen::{RegionGenerator, SERVER_PREFETCH_WORKERS, generate};
use gate::{Gate, wait_until};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering::SeqCst},
};

/// Nine lots around a plaza, as in `elnath_sim/tests/atlas.rs`.
const SEED: u64 = 8;
const HOME: RegionCoord = [0, 0];
const EAST: RegionCoord = [1, 0];
const WEST: RegionCoord = [-1, 0];
const STRIDE: i16 = MM_PER_TICK as i16;
/// How long before a crossing the zone stops for a warm worker: 4.5 m.
const NOTICE: u64 = 60;
/// Frames for anything already sent to arrive.
const SETTLE: usize = 48;

/// Walks one actor along X, stepping aside along Z around what is in the way.
struct Walk {
    direction: i16,
    last_x: i64,
    stuck: u32,
    detour: u32,
    side: i16,
}

impl Walk {
    fn along(direction: i16) -> Self {
        Self {
            direction,
            last_x: i64::MAX,
            stuck: 0,
            detour: 0,
            side: STRIDE,
        }
    }

    fn next(&mut self, x: i64) -> [i16; 3] {
        self.stuck = if x == self.last_x && self.detour == 0 {
            self.stuck + 1
        } else {
            0
        };
        self.last_x = x;
        if self.stuck == 20 {
            (self.stuck, self.detour, self.side) = (0, 90, -self.side);
        }
        if self.detour > 0 {
            self.detour -= 1;
            return [0, 0, self.side];
        }
        [self.direction * STRIDE, 0, 0]
    }
}

/// What both players hold, in turn, until each has crossed one border.
struct Leg {
    /// A stride per player and the ticks they hold it. A zero stride is no input.
    holds: Vec<([[i16; 3]; 2], u16)>,
    /// The region each player reaches, and the tick of the leg it does so on.
    crossings: [(RegionCoord, u64); 2],
}

/// Walk the route on a plain atlas, with no server and no prefetch. Its ticks
/// are the control that every server must reproduce.
fn scout(atlas: &mut Atlas, directions: [i16; 2]) -> Leg {
    let mut walks = directions.map(Walk::along);
    let mut crossings = [None; 2];
    let mut strides = Vec::new();
    while crossings.contains(&None) {
        assert!(strides.len() < 120 * TICKS_PER_SECOND as usize, "no border");
        let stride = [0, 1].map(|who| match crossings[who] {
            Some(_) => [0; 3],
            None => walks[who].next(atlas.world_position(who).unwrap()[0]),
        });
        for (who, &stride) in stride.iter().enumerate() {
            assert_eq!(atlas.check(who, RegionIntent::Move(stride)), Ok(()));
        }
        let tick = strides.len() as u64;
        for crossing in atlas.step(&stride.map(RegionIntent::Move)).unwrap() {
            assert_eq!(crossing.outcome, Ok(()));
            crossings[crossing.actor] = Some((crossing.to, tick));
        }
        strides.push(stride);
    }
    let crossings = crossings.map(Option::unwrap);
    // Cut the holds where the server stops for its worker.
    let stops = crossings.map(|(_, tick)| tick.saturating_sub(NOTICE));
    let mut holds: Vec<([[i16; 3]; 2], u16)> = Vec::new();
    for (tick, stride) in strides.into_iter().enumerate() {
        match holds.last_mut() {
            Some((held, ticks))
                if *held == stride
                    && *ticks < MAX_HOLD_TICKS
                    && !stops.contains(&(tick as u64)) =>
            {
                *ticks += 1;
            }
            _ => holds.push((stride, 1)),
        }
    }
    Leg { holds, crossings }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Prefetch {
    /// `prefetch_regions` is never called.
    Off,
    /// The worker is stuck in the generator until the crossings are over.
    Cold,
    /// The zone stands still shortly before each border until the worker is done.
    Warm,
}

/// Everything that must be the same with and without prefetch.
#[derive(Debug, PartialEq)]
struct Outcome {
    /// After every hold.
    digests: Vec<String>,
    save: Vec<u8>,
    frames: Frames,
    views: [ZoneView; 2],
}

struct Net {
    server: App,
    clients: [App; 2],
    mode: Prefetch,
    /// Generations inside a tick, or while the atlas was built.
    inline: Arc<AtomicUsize>,
    /// Generations the worker has started and finished.
    asked: Arc<AtomicUsize>,
    made: Arc<AtomicUsize>,
    gate: Arc<Gate>,
}

fn counted(calls: &Arc<AtomicUsize>) -> impl Fn(RegionId) -> Result<WorldBundle, String> + use<> {
    let calls = Arc::clone(calls);
    move |id| {
        calls.fetch_add(1, SeqCst);
        generate(id).map_err(|error| error.to_string())
    }
}

impl Net {
    /// A paused server for a new world, or for `save`, with both players seated.
    fn start(mode: Prefetch, save: Option<&[u8]>) -> Self {
        let inline = Arc::default();
        let atlas = match save {
            Some(save) => Atlas::restore(counted(&inline), save),
            None => Atlas::new(SEED, 2, counted(&inline)),
        };
        let mut app = server(atlas.unwrap(), KEY, SEATS, None);
        let (asked, made, gate) = <(Arc<AtomicUsize>, Arc<AtomicUsize>, Arc<Gate>)>::default();
        if mode == Prefetch::Warm {
            gate.open();
        }
        if mode != Prefetch::Off {
            let generator = RegionGenerator::default();
            let (asked, made, gate) = (asked.clone(), made.clone(), gate.clone());
            prefetch_regions(&mut app, SERVER_PREFETCH_WORKERS, move |id| {
                asked.fetch_add(1, SeqCst);
                gate.pass();
                let bundle = generator.generate(id).map_err(|error| error.to_string());
                made.fetch_add(1, SeqCst);
                bundle
            });
        }
        let mut net = Self {
            server: manual(app),
            clients: [manual(client()), manual(client())],
            mode,
            inline,
            asked,
            made,
            gate,
        };
        net.pause(true);
        for who in 0..2 {
            let auth = token(who as u64 + 1, 4000);
            join_local(&mut net.clients[who], &mut net.server, auth).unwrap();
            net.until("a seat", |net| net.view(who).me().is_some());
        }
        net
    }

    fn pump(&mut self, frames: usize) {
        for _ in 0..frames {
            for client in &mut self.clients {
                client.update();
            }
            self.server.update();
        }
    }

    fn until(&mut self, what: &str, mut done: impl FnMut(&mut Net) -> bool) {
        // Twice the longest hold.
        for _ in 0..2 * MAX_HOLD_TICKS {
            if done(self) {
                return;
            }
            self.pump(1);
        }
        panic!("timed out waiting for {what}");
    }

    fn zone(&self) -> &ZoneServer {
        self.server.world().resource::<ZoneServer>()
    }

    fn atlas(&self) -> &Atlas {
        self.zone().atlas()
    }

    fn pause(&mut self, paused: bool) {
        let world = self.server.world_mut();
        world.resource_mut::<ZoneServer>().pause(paused);
    }

    fn view(&mut self, who: usize) -> ZoneView {
        ZoneView::read(&mut self.clients[who])
    }

    /// Submit while the zone stands still, so that both holds start on the same
    /// tick in every mode, then run exactly that many ticks.
    fn hold(&mut self, strides: [[i16; 3]; 2], ticks: u16) {
        for (who, stride) in strides.into_iter().enumerate() {
            if stride == [0; 3] {
                continue;
            }
            let hold = RegionIntent::Move(stride);
            let seq = submit(&mut self.clients[who], hold, ticks).unwrap();
            self.until("a submission", |net| {
                net.view(who).owner.is_some_and(|owner| owner.seq == seq)
            });
        }
        let end = self.atlas().tick() + u64::from(ticks);
        self.pause(false);
        self.until("a hold", |net| net.atlas().tick() == end);
        self.pause(true);
        assert_eq!(self.zone().fault(), None);
    }

    /// Play a leg. Returns what it left behind and the generations its ticks made.
    fn play(&mut self, leg: &Leg) -> (Outcome, usize) {
        let before = self.inline.load(SeqCst);
        let mut digests = Vec::new();
        let mut tick = 0;
        for &(strides, ticks) in &leg.holds {
            for (to, at) in leg.crossings {
                if self.mode == Prefetch::Warm && at.saturating_sub(NOTICE) == tick {
                    wait_until("a warm neighbour", || {
                        self.pump(1);
                        let atlas = self.atlas();
                        atlas.region(to).is_some() || atlas.prefetched().any(|at| at == to)
                    });
                }
            }
            self.hold(strides, ticks);
            tick += u64::from(ticks);
            digests.push(self.atlas().digest().unwrap());
        }
        for (who, (to, _)) in leg.crossings.into_iter().enumerate() {
            assert_eq!(self.atlas().whereabouts(who).unwrap().0, to);
        }
        let inline = self.inline.load(SeqCst) - before;
        if self.mode == Prefetch::Cold {
            // Both borders are behind the players and the worker still sits in
            // its first region, so no tick has waited for it.
            assert_eq!((self.asked.load(SeqCst), self.made.load(SeqCst)), (1, 0));
            assert_eq!(self.atlas().prefetched().count(), 0);
            // What it finishes now is late, and is dropped.
            self.gate.open();
            wait_until("the late regions", || {
                self.pump(1);
                self.made.load(SeqCst) == leg.regions()
            });
        }
        self.pump(SETTLE);
        assert_eq!(self.atlas().prefetched().count(), 0);
        let mut views = [self.view(0), self.view(1)];
        let zone = self.zone();
        let digest = zone.atlas().digest().unwrap();
        for (slot, view) in views.iter().enumerate() {
            let owner = view.owner.as_ref().unwrap();
            assert_eq!(owner.rejected, None);
            assert_eq!(
                owner.body,
                zone.sim(slot).unwrap().actor_body(slot).unwrap()
            );
            assert_eq!(view.poses, zone.visible_to(slot));
            assert_eq!(view.stamp.as_ref().unwrap().digest, digest);
        }
        // Each server draws its own world id, whatever the worker does.
        let world = zone.world_id();
        for view in &mut views {
            let ids = [
                &mut view.owner.as_mut().unwrap().world_id,
                &mut view.stamp.as_mut().unwrap().world_id,
            ];
            assert_eq!(ids.map(std::mem::take), [world; 2]);
        }
        let outcome = Outcome {
            digests,
            save: zone.atlas().save().unwrap(),
            frames: zone.frames().clone(),
            views,
        };
        (outcome, inline)
    }
}

impl Leg {
    /// Different regions entered.
    fn regions(&self) -> usize {
        let [(a, _), (b, _)] = self.crossings;
        if a == b { 1 } else { 2 }
    }
}

#[test]
fn a_warm_worker_spares_both_players_every_generation_and_changes_nothing() {
    let unused = Arc::default();
    let mut control = Atlas::new(SEED, 2, counted(&unused)).unwrap();
    let out = scout(&mut control, [1, -1]);
    assert_eq!(out.crossings.map(|(to, _)| to), [EAST, WEST]);
    let away = control.save().unwrap();
    let mut control = Atlas::restore(counted(&unused), &away).unwrap();
    // The restart left the empty region as a delta, so coming back needs its
    // terrain again.
    assert!(control.region(HOME).is_none());
    let back = scout(&mut control, [-1, 1]);
    assert_eq!(back.crossings.map(|(to, _)| to), [HOME; 2]);
    let home = control.save().unwrap();

    let run = |mode| {
        let mut net = Net::start(mode, None);
        assert_eq!(net.inline.load(SeqCst), 1, "the spawn region");
        let (left, out_calls) = net.play(&out);
        drop(net);
        let mut net = Net::start(mode, Some(&left.save));
        assert_eq!(net.inline.load(SeqCst), 2, "the occupied regions");
        let (returned, back_calls) = net.play(&back);
        println!("{mode:?}: {out_calls} generations inside ticks out, {back_calls} back");
        ([left, returned], [out_calls, back_calls])
    };
    let (off, off_calls) = run(Prefetch::Off);
    let (cold, cold_calls) = run(Prefetch::Cold);
    let (warm, warm_calls) = run(Prefetch::Warm);

    // The second player home finds the region the first one brought back.
    assert_eq!(off_calls, [2, 1]);
    assert_eq!(cold_calls, [2, 1]);
    assert_eq!(warm_calls, [0, 0]);
    assert_eq!(off, cold);
    assert_eq!(off, warm);

    // The servers also agree with an atlas that never met one, and with a
    // replay of their journals.
    let [left, returned] = &warm;
    assert_eq!((&left.save, &returned.save), (&away, &home));
    for (from, end) in [
        (Atlas::new(SEED, 2, counted(&unused)), left),
        (Atlas::restore(counted(&unused), &away), returned),
    ] {
        let replayed = replay(from.unwrap(), &end.frames).unwrap();
        assert_eq!(replayed.save().unwrap(), end.save);
        assert_eq!(Some(&replayed.digest().unwrap()), end.digests.last());
    }
}
