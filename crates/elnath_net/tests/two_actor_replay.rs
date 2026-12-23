//! Seeded two-actor journals for a [`Simulation`] and an [`Atlas`]. Each run is
//! repeated from its journal with a save and a restore at arbitrary ticks, in
//! the middle of tasks, dodges and treks. Every digest and byte has to match.
mod common;

use common::{HOME, source};
use elnath_net::TICK;
use elnath_sim::{
    Atlas, DAY_SECONDS, Intent, ItemKind, ListingId, MM_PER_TICK, Outcome, RegionId,
    RegionIntent::{self, *},
    Simulation, Task, WorldBundle,
};

const SEEDS: u64 = 24;
const TICKS: usize = 600;
const IDLE: RegionIntent = Move([0; 3]);
const RAW: [ItemKind; 3] = [ItemKind::Reed, ItemKind::Clay, ItemKind::Ore];
const RECIPES: [ItemKind; 3] = [
    ItemKind::Pot,
    ItemKind::HerbalTonic,
    ItemKind::WayfarerRation,
];
/// East of the cottage wall, so that a walk south is clear.
const LANE_MM: i32 = 14_950;

/// The part of both authorities that this test needs.
trait World: Sized {
    /// `stocked` starts with a listing on the stall. Otherwise `seed` sets the
    /// clock, the weather and the residents.
    fn start(seed: u64, stocked: Option<&[u8]>) -> Self;
    fn check(&self, slot: usize, intent: RegionIntent) -> Result<(), &'static str>;
    /// Expedition replies by slot, and the number of borders crossed.
    fn step(&mut self, inputs: Pair) -> Result<([Option<Outcome>; 2], usize), &'static str>;
    fn save(&self) -> Vec<u8>;
    fn reload(&self, bytes: &[u8]) -> Self;
    fn digest(&self) -> String;
    /// The region where this actor stands.
    fn around(&self, slot: usize) -> &Simulation;
    /// Whether this actor stands in the starting region.
    fn at_home(&self, slot: usize) -> bool;
    /// Whether this world has expeditions and borders.
    const ROADS: bool;
}

type Pair = [RegionIntent; 2];

struct Village {
    bundle: WorldBundle,
    sim: Simulation,
}

impl World for Village {
    const ROADS: bool = false;

    fn start(seed: u64, stocked: Option<&[u8]>) -> Self {
        let seed = if stocked.is_some() { HOME.seed } else { seed };
        let bundle = source(RegionId { seed, ..HOME }).unwrap();
        let sim = match stocked {
            Some(bytes) => Simulation::restore(&bundle, bytes),
            None => Simulation::new(&bundle, 2),
        };
        let sim = sim.unwrap();
        Self { bundle, sim }
    }
    fn check(&self, slot: usize, intent: RegionIntent) -> Result<(), &'static str> {
        self.sim.check(slot, intent)
    }
    fn step(&mut self, inputs: Pair) -> Result<([Option<Outcome>; 2], usize), &'static str> {
        self.sim.step(&inputs).map(|()| ([None; 2], 0))
    }
    fn save(&self) -> Vec<u8> {
        self.sim.save().unwrap()
    }
    fn reload(&self, bytes: &[u8]) -> Self {
        let bundle = self.bundle.clone();
        let sim = Simulation::restore(&bundle, bytes).unwrap();
        Self { bundle, sim }
    }
    fn digest(&self) -> String {
        self.sim.digest().unwrap()
    }
    fn around(&self, _: usize) -> &Simulation {
        &self.sim
    }
    fn at_home(&self, _: usize) -> bool {
        true
    }
}

impl World for Atlas {
    const ROADS: bool = true;

    fn start(seed: u64, stocked: Option<&[u8]>) -> Self {
        match stocked {
            Some(bytes) => Atlas::restore(source, bytes),
            None => Atlas::new(seed, 2, source),
        }
        .unwrap()
    }
    fn check(&self, slot: usize, intent: RegionIntent) -> Result<(), &'static str> {
        Atlas::check(self, slot, intent)
    }
    fn step(&mut self, inputs: Pair) -> Result<([Option<Outcome>; 2], usize), &'static str> {
        let mut replies = [None; 2];
        let crossed = self.step_with_replies(&inputs, |slot, reply| replies[slot] = Some(reply))?;
        let crossed = crossed.iter().filter(|c| c.outcome.is_ok()).count();
        Ok((replies, crossed))
    }
    fn save(&self) -> Vec<u8> {
        Atlas::save(self).unwrap()
    }
    fn reload(&self, bytes: &[u8]) -> Self {
        Atlas::restore(source, bytes).unwrap()
    }
    fn digest(&self) -> String {
        Atlas::digest(self).unwrap()
    }
    fn around(&self, slot: usize) -> &Simulation {
        self.region(self.whereabouts(slot).unwrap().0).unwrap()
    }
    fn at_home(&self, slot: usize) -> bool {
        self.whereabouts(slot).unwrap().0 == [0, 0]
    }
}

/// What the seeds covered. A generator that stops doing one of these things
/// fails the test.
#[derive(Debug, Default)]
struct Tally {
    gathers: usize,
    barters: usize,
    crafts: usize,
    gifts: usize,
    sales: usize,
    dodges: usize,
    /// Both actors working on tasks in the same tick.
    together: usize,
    refused_frames: usize,
    splits: usize,
    splits_in_a_task: usize,
    splits_in_a_dodge: usize,
    crossings: usize,
    turns: usize,
    repeated_turns: usize,
    splits_away: usize,
}

#[derive(Clone, Copy, PartialEq)]
enum Trek {
    Out,
    Away(usize),
    Back,
}

struct Hold {
    intent: RegionIntent,
    left: u16,
    /// The hold lasts for the task's whole duration.
    whole: bool,
}

struct Run<'t, W> {
    world: W,
    random: u64,
    holds: [Hold; 2],
    treks: [Option<Trek>; 2],
    /// Expedition commands sent by each actor, with their first replies. The ID
    /// is the position plus one.
    turns: [Vec<(Intent, Outcome)>; 2],
    /// Walks are slow to replay, so only a few seeds leave town.
    route: &'static [Intent],
    frames: Vec<(Pair, [Option<Outcome>; 2])>,
    /// Digests after this many frames.
    splits: Vec<(usize, String)>,
    tally: &'t mut Tally,
}

fn task(intent: RegionIntent) -> Option<Task> {
    match intent {
        Gather => Some(Task::Gather),
        Craft(kind) => Some(Task::Craft(kind)),
        Barter { payment, wanted } => Some(Task::Barter { payment, wanted }),
        _ => None,
    }
}

impl<W: World> Run<'_, W> {
    fn draw(&mut self, limit: usize) -> usize {
        // The generator from `seeded_replay`.
        self.random = (self.random)
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1);
        (self.random >> 32) as usize % limit
    }

    fn stride(&mut self) -> i16 {
        let limit = MM_PER_TICK as usize;
        self.draw(2 * limit / 3) as i16 - (limit / 3) as i16
    }

    fn turn(&mut self, slot: usize) -> RegionIntent {
        let sent = self.turns[slot].len();
        if sent > 0 && self.draw(3) == 0 {
            let at = self.draw(sent);
            let action = self.turns[slot][at].0;
            return Expedition {
                id: at as u64 + 1,
                action,
            };
        }
        let action = if sent == 0 {
            Intent::Join
        } else {
            self.route[self.draw(self.route.len())]
        };
        Expedition {
            id: sent as u64 + 1,
            action,
        }
    }

    /// A legal intent for this actor, most advanced first.
    fn choose(&mut self, slot: usize) -> RegionIntent {
        match self.draw(10) {
            0 => return Move([self.stride(), 0, self.stride()]),
            1 => {
                let dodge = Dodge([self.stride(), 1 + self.stride().abs()]);
                if self.world.check(slot, dodge).is_ok() {
                    return dodge;
                }
            }
            2 | 3 if W::ROADS => {
                let turn = self.turn(slot);
                if self.world.check(slot, turn).is_ok() {
                    return turn;
                }
            }
            _ => {}
        }
        let sim = self.world.around(slot);
        let items = sim.inventory(slot).unwrap().items();
        let made = (0..items.len()).rfind(|&at| items[at].provenance.is_some());
        let listing = sim.market().first().and_then(|item| ListingId::of(*item));
        let residents: Vec<_> = sim.residents().iter().map(|r| r.profile.id).collect();
        let count = items.len();
        let mut options = Vec::new();
        if let Some(at) = made {
            options.extend(residents.iter().map(|&id| Gift(id, at)));
        }
        options.extend(listing.map(|listing| Buy {
            payment: [0, 1, 2],
            listing,
        }));
        options.extend(RECIPES.map(Craft));
        if count >= 2 {
            let first = self.draw(count);
            let second = (first + 1 + self.draw(count - 1)) % count;
            let wanted = RAW[self.draw(RAW.len())];
            options.push(Barter {
                payment: [first, second],
                wanted,
            });
        }
        options.push(Gather);
        for option in options {
            if self.world.check(slot, option).is_ok() && self.draw(4) > 0 {
                return option;
            }
        }
        IDLE
    }

    /// South over the border, a short stay, and back through the same seam.
    fn trek(&mut self, slot: usize) -> Option<RegionIntent> {
        const PACE: i16 = MM_PER_TICK as i16;
        let trek = self.treks[slot].as_mut()?;
        let home = self.world.at_home(slot);
        *trek = match *trek {
            Trek::Out if !home => Trek::Away(20),
            Trek::Away(0) => Trek::Back,
            Trek::Away(left) => Trek::Away(left - 1),
            other => other,
        };
        let x = self.world.around(slot).actor(slot).unwrap().0[0];
        Some(match *trek {
            Trek::Back if home => {
                self.treks[slot] = None;
                return None;
            }
            Trek::Back => Move([0, 0, -PACE]),
            Trek::Away(_) => IDLE,
            Trek::Out if x < LANE_MM => Move([(LANE_MM - x).min(i32::from(PACE)) as i16, 0, 0]),
            Trek::Out => Move([0, 0, PACE]),
        })
    }

    fn next(&mut self, slot: usize) -> RegionIntent {
        if let Some(walk) = self.trek(slot) {
            self.holds[slot].left = 0;
            return walk;
        }
        let Hold { intent, left, .. } = self.holds[slot];
        if left == 0 || self.world.check(slot, intent).is_err() {
            let intent = self.choose(slot);
            let full = match (intent, task(intent)) {
                (_, Some(task)) => self.world.around(slot).task_ticks(slot, task).unwrap(),
                (Move(_), _) => 1 + self.draw(12) as u16,
                _ => 1,
            };
            // Drop one task in five partway.
            let whole = full < 2 || self.draw(5) > 0;
            let left = if whole {
                full
            } else {
                1 + self.draw(usize::from(full) - 1) as u16
            };
            self.holds[slot] = Hold {
                intent,
                left,
                whole,
            };
        }
        self.holds[slot].left -= 1;
        self.holds[slot].intent
    }

    /// One bad slot refuses the whole frame and changes nothing.
    fn refuse(&mut self, inputs: Pair) {
        let slot = self.draw(2);
        let mut bad = inputs;
        bad[slot] = UseItem(usize::MAX);
        let before = self.world.digest();
        assert!(self.world.step(bad).is_err());
        assert_eq!(self.world.digest(), before, "a refused frame left a trace");
        self.tally.refused_frames += 1;
    }

    fn tick(&mut self) {
        let inputs = [self.next(0), self.next(1)];
        if self.draw(60) == 0 {
            self.refuse(inputs);
        }
        let (replies, crossed) = self.world.step(inputs).unwrap();
        self.frames.push((inputs, replies));
        self.tally.crossings += crossed;
        self.tally.together += usize::from(inputs.iter().all(|&i| task(i).is_some()));
        for slot in [0, 1] {
            let Hold { left, whole, .. } = self.holds[slot];
            let finished = usize::from(left == 0 && whole);
            match inputs[slot] {
                Gather => self.tally.gathers += finished,
                Craft(_) => self.tally.crafts += finished,
                Barter { .. } => self.tally.barters += finished,
                Gift(..) => self.tally.gifts += 1,
                Buy { .. } => self.tally.sales += 1,
                Dodge(_) => self.tally.dodges += 1,
                Expedition { id, action } => {
                    let reply = replies[slot].unwrap();
                    self.tally.turns += 1;
                    if let Some(&first) = self.turns[slot].get(id as usize - 1) {
                        assert_eq!((action, reply), first, "a repeat changed the reply");
                        self.tally.repeated_turns += 1;
                    } else {
                        self.turns[slot].push((action, reply));
                    }
                }
                _ => {}
            }
        }
        if self.draw(80) == 0 {
            self.split();
        }
    }

    fn split(&mut self) {
        self.splits.push((self.frames.len(), self.world.digest()));
        let any = |test: &dyn Fn(usize) -> bool| usize::from([0, 1].into_iter().any(test));
        let world = &self.world;
        self.tally.splits += 1;
        self.tally.splits_in_a_task += any(&|slot| world.around(slot).task(slot).is_some());
        self.tally.splits_in_a_dodge += any(&|slot| world.around(slot).dodge(slot).is_some());
        self.tally.splits_away += any(&|slot| !world.at_home(slot));
    }
}

fn run<W: World>(seed: u64, stocked: &[u8], tally: &mut Tally) {
    use Intent::*;
    let stocked = (seed % 2 == 1).then_some(stocked);
    let fresh = || W::start(seed, stocked);
    let idle = || Hold {
        intent: IDLE,
        left: 0,
        whole: false,
    };
    // Alone, the actor leaves a region that stays awake. Together they leave it
    // dormant, and it has to catch up.
    let treks = match seed % 6 {
        _ if !W::ROADS => [None; 2],
        0 => [Some(Trek::Out), None],
        3 => [None, Some(Trek::Out)],
        4 => [Some(Trek::Out); 2],
        _ => [None; 2],
    };
    let mut live = Run {
        world: fresh(),
        random: seed,
        holds: [idle(), idle()],
        treks,
        turns: [vec![], vec![]],
        route: if seed % 8 == 5 {
            &[Ridge, PickupAt(1), Home, DeliverAt(1), Release(1)]
        } else {
            &[Cache, Craft, Offer, Take, Cancel, PickupAt(1)]
        },
        frames: vec![],
        splits: vec![],
        tally,
    };
    for _ in 0..TICKS {
        live.tick();
    }
    let Run {
        world: live,
        frames,
        splits,
        ..
    } = live;

    let mut resumed = fresh();
    let mut splits = splits.into_iter().peekable();
    for (at, (inputs, replies)) in (1..).zip(frames) {
        let (again, _) = resumed.step(inputs).unwrap();
        assert_eq!(again, replies, "seed {seed} tick {at}");
        if let Some((_, digest)) = splits.next_if(|split| split.0 == at) {
            assert_eq!(resumed.digest(), digest, "seed {seed} tick {at}");
            let bytes = resumed.save();
            resumed = resumed.reload(&bytes);
            assert_eq!(resumed.digest(), digest, "restored seed {seed} tick {at}");
            assert_eq!(resumed.save(), bytes, "restored seed {seed} tick {at}");
        }
    }
    assert_eq!(splits.next(), None);
    assert_eq!(resumed.digest(), live.digest(), "seed {seed}");
    assert_eq!(resumed.save(), live.save(), "seed {seed}");
}

/// Idle until a resident puts a piece on the stall.
fn stocked<W: World>() -> Vec<u8> {
    let mut world = W::start(HOME.seed, None);
    let day = DAY_SECONDS * 1_000_000_000 / TICK.as_nanos() as u64;
    for _ in 0..day {
        if !world.around(0).market().is_empty() {
            return world.save();
        }
        world.step([IDLE; 2]).unwrap();
    }
    panic!("nothing for sale in the first day");
}

fn sweep<W: World>() -> Tally {
    let mut tally = Tally::default();
    let stocked = stocked::<W>();
    for seed in 0..SEEDS {
        run::<W>(seed, &stocked, &mut tally);
    }
    println!("{SEEDS} seeds of {TICKS} ticks: {tally:?}");
    let village = [
        tally.gathers,
        tally.barters,
        tally.crafts,
        tally.gifts,
        tally.sales,
        tally.dodges,
        tally.together,
        tally.refused_frames,
        tally.splits_in_a_task,
        tally.splits_in_a_dodge,
    ];
    assert!(village.iter().all(|&count| count > 0), "{tally:?}");
    assert!(tally.splits >= SEEDS as usize, "{tally:?}");
    tally
}

#[test]
fn a_region_resumes_two_actors_from_any_tick() {
    sweep::<Village>();
}

#[test]
fn an_atlas_resumes_two_actors_from_any_tick() {
    let tally = sweep::<Atlas>();
    let roads = [
        tally.crossings,
        tally.turns,
        tally.repeated_turns,
        tally.splits_away,
    ];
    assert!(roads.iter().all(|&count| count > 0), "{tally:?}");
}
