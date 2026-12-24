//! Races the older searches skip: one crate carried from its claim to its credit
//! in an [`Atlas`], restores inside a held task and around a border crossing, and
//! seeded two-actor sequences that shrink to a minimal failure. `race.rs` and
//! `elnath_net/tests/race_model_check.rs` cover the single trades. This file
//! borrows their explorer. Production code runs every frame.
#[path = "../../elnath_net/tests/common/explorer.rs"]
#[allow(dead_code)]
mod explorer;
#[path = "support/village.rs"]
#[allow(dead_code)]
mod village;

use elnath_sim::{
    Actor::{self, A, B},
    Atlas, Command, Effect, Game, Intent, Item, ItemKind, MM_PER_TICK, Maker, Memory, Outcome,
    RegionCoord, RegionIntent, Repair, Simulation, Skill, Task,
};
use explorer::{Authority, Budget, Frame, Identity, Op, Outcomes, explore};
use std::{
    cell::RefCell,
    collections::{BTreeMap, HashMap, HashSet, VecDeque},
    sync::LazyLock,
    thread,
};
use village::village;

const ACTORS: [Actor; 2] = [A, B];
const NAMES: [&str; 2] = ["A", "B"];
const WORLD_SEED: u64 = 3;
/// The potter's resident slot in every village.
const REN: usize = 0;
const ROAD: RegionCoord = [0, 0];
const IDLE: RegionIntent = RegionIntent::Move([0; 3]);
const SOUTH: RegionIntent = RegionIntent::Move([0, 0, MM_PER_TICK as i16]);
const NORTH: RegionIntent = RegionIntent::Move([0, 0, -(MM_PER_TICK as i16)]);

type Pair = [RegionIntent; 2];

fn ensure(holds: bool, reason: &str) -> Result<(), String> {
    holds.then_some(()).ok_or_else(|| reason.to_string())
}

fn load(bytes: &[u8]) -> Atlas {
    Atlas::restore(village, bytes).unwrap()
}

fn save(atlas: &Atlas) -> Vec<u8> {
    atlas.save().unwrap()
}

/// The region where this actor stands.
fn around(atlas: &Atlas, slot: usize) -> &Simulation {
    atlas.region(atlas.whereabouts(slot).unwrap().0).unwrap()
}

fn order(command: Command) -> RegionIntent {
    RegionIntent::Expedition {
        id: command.id,
        action: command.action,
    }
}

/// A restore of these bytes has the same bytes and the same BLAKE3 digest, and
/// the cached digest is the recomputed one.
fn audit_restore(bytes: &[u8]) -> Result<Atlas, String> {
    let atlas = Atlas::restore(village, bytes)?;
    let digest = atlas.digest().unwrap();
    ensure(save(&atlas) == bytes, "a restore changed the save")?;
    ensure(
        digest == atlas.digest_uncached().unwrap(),
        "a restore cached a wrong digest",
    )?;
    Ok(atlas)
}

// ------------------------------------------------------- one crate, one credit

/// Both runners stand at the depot. A claims the crate, walks home and delivers
/// while B claims the same crate. Requests arrive in any order, some of them in
/// one tick, repeated or after a restart that lost the reply.
struct Crate {
    start: Vec<u8>,
    ops: Vec<Op>,
    commands: Vec<Command>,
    /// Restored worlds by save. Each walk in the log costs about 30 ms in a
    /// debug build, so a frame takes the world its audit restored.
    ready: RefCell<HashMap<Vec<u8>, Atlas>>,
    /// The save after a frame of first deliveries only.
    clean: RefCell<HashMap<FrameKey, Vec<u8>>>,
    /// Fault: whoever reads a delivery receipt again credits the runner again.
    pays_every_receipt: bool,
    /// Who carries the crate at the start.
    carrier: Option<Actor>,
    /// Journal turns at the start.
    turns: usize,
    shares_ticks: bool,
}

/// A save and the operations delivered to it in one frame.
type FrameKey = (Vec<u8>, Vec<usize>);
/// Actor, label in a trace, operation ID and intent.
type Order = (Actor, &'static str, u64, Intent);

const TO_DEPOT: [Order; 4] = [
    (A, "join", 1, Intent::Join),
    (B, "join", 1, Intent::Join),
    (A, "ridge", 2, Intent::Ridge),
    (B, "ridge", 2, Intent::Ridge),
];
/// Both claims use one number, so only `(actor, id)` tells them apart.
const CLAIM_A: Order = (A, "claim", 50, Intent::PickupAt(1));
const CLAIM_B: Order = (B, "claim", 50, Intent::PickupAt(1));
const HOME: Order = (A, "home", 51, Intent::Home);
const DELIVER: Order = (A, "deliver", 52, Intent::DeliverAt(1));

impl Crate {
    /// `walked` runs first, one order per tick, and each must succeed.
    fn new(walked: &[Order], raced: &[Order]) -> Self {
        let mut atlas = load(&STOCKED);
        for &(actor, _, id, action) in walked {
            let mut inputs = [IDLE; 2];
            inputs[actor as usize] = order(Command { actor, id, action });
            let mut reply = None;
            atlas
                .step_with_replies(&inputs, |_, outcome| reply = Some(outcome))
                .unwrap();
            assert!(matches!(reply, Some(Ok(_))), "{action:?}: {reply:?}");
        }
        let (ops, commands) = raced
            .iter()
            .map(|&(actor, label, id, action)| {
                let slot = actor as usize;
                (Op { actor: slot, label }, Command { actor, id, action })
            })
            .unzip();
        Self {
            start: save(&atlas),
            ops,
            commands,
            ready: RefCell::default(),
            clean: RefCell::default(),
            pays_every_receipt: false,
            carrier: match atlas.bridge().repair {
                Repair::Carrying { carrier, .. } => Some(carrier),
                _ => None,
            },
            turns: atlas.expedition_revision(),
            shares_ticks: true,
        }
    }

    /// The first reply to an operation.
    fn reply<'a>(&self, done: &'a Outcomes, label: &str, actor: Actor) -> Option<&'a str> {
        let mut ops = self.ops.iter().zip(done);
        ops.find(|(op, _)| op.label == label && op.actor == actor as usize)?
            .1
            .as_deref()
    }

    fn take(&self, bytes: &[u8]) -> Atlas {
        let kept = self.ready.borrow_mut().remove(bytes);
        kept.unwrap_or_else(|| load(bytes))
    }

    fn inputs(&self, ops: impl IntoIterator<Item = usize>) -> Pair {
        let mut inputs = [IDLE; 2];
        for op in ops {
            inputs[self.ops[op].actor] = order(self.commands[op]);
        }
        inputs
    }

    /// The save after these first deliveries, with no repeat in the frame.
    fn clean(&self, bytes: &[u8], fresh: Vec<usize>) -> Result<Vec<u8>, String> {
        let key = (bytes.to_vec(), fresh);
        if let Some(saved) = self.clean.borrow().get(&key) {
            return Ok(saved.clone());
        }
        let mut atlas = self.take(bytes);
        atlas.step(&self.inputs(key.1.iter().copied()))?;
        let saved = save(&atlas);
        self.clean.borrow_mut().insert(key, saved.clone());
        Ok(saved)
    }
}

/// The road journal in the save, replayed by the terminal's own [`Game`]. It
/// shows the potter's memory and credit, which an [`Atlas`] keeps to itself.
fn terminal(bytes: &[u8]) -> Game {
    let saved: serde_json::Value = serde_json::from_slice(bytes).unwrap();
    let log = saved[1]["expedition"]["commands"].clone();
    let log: Vec<Command> = serde_json::from_value(log).unwrap();
    let mut game = Game::new().unwrap();
    for command in log {
        let _ = game.submit(command);
    }
    game
}

/// Favours the potter of the starting village holds for this actor.
fn favours(atlas: &Atlas, slot: usize) -> u32 {
    let people = &atlas.region(ROAD).unwrap().residents()[REN].routine.people;
    people.get(&slot).map_or(0, |person| person.favours)
}

impl Authority for Crate {
    type Node = Vec<u8>;

    fn identity(&self) -> Identity {
        Identity::Operation
    }
    fn ops(&self) -> &[Op] {
        &self.ops
    }
    fn start(&self) -> Vec<u8> {
        self.start.clone()
    }
    fn shares_ticks(&self) -> bool {
        self.shares_ticks
    }

    fn frame(
        &self,
        bytes: &Vec<u8>,
        done: &Outcomes,
        ops: &[usize],
    ) -> Result<Frame<Vec<u8>>, String> {
        let mut atlas = self.take(bytes);
        let mut seats: [Option<Outcome>; 2] = [None; 2];
        let inputs = self.inputs(ops.iter().copied());
        atlas.step_with_replies(&inputs, |slot, outcome| seats[slot] = Some(outcome))?;
        let (mut outcomes, mut replies) = (done.clone(), Vec::new());
        for &op in ops {
            let slot = self.ops[op].actor;
            let outcome = seats[slot].ok_or("no reply for a seated command")?;
            let reply = format!("{outcome:?}");
            if self.pays_every_receipt
                && done[op].is_some()
                && matches!(outcome, Ok(Effect::Repaired(_)))
            {
                let ren = atlas.region(ROAD).unwrap().residents()[REN].profile.id;
                let mut credit = [IDLE; 2];
                credit[slot] = RegionIntent::Help(ren);
                atlas.step(&credit)?;
            }
            outcomes[op].get_or_insert_with(|| reply.clone());
            replies.push(reply);
        }
        let mut node = save(&atlas);
        let fresh: Vec<_> = ops.iter().copied().filter(|&o| done[o].is_none()).collect();
        if fresh.len() == ops.len() {
            let key = (bytes.clone(), fresh);
            self.clean.borrow_mut().insert(key, node.clone());
        } else {
            let repeats_only = fresh.is_empty();
            let same = self.clean(bytes, fresh)? == node;
            // The fault leaves its payment for the audit to find.
            let paid = self.pays_every_receipt && !same;
            ensure(same || paid, "a repeated command changed the saved world")?;
            // World time passes in a frame of repeats too. Drop that idle tick.
            if repeats_only && !paid {
                node.clone_from(bytes);
            }
        }
        Ok(Frame {
            node,
            replies,
            outcomes,
        })
    }

    fn audit(&self, bytes: &Vec<u8>, done: &Outcomes) -> Result<(), String> {
        let atlas = audit_restore(bytes)?;
        let turns = self.turns + done.iter().flatten().count();
        ensure(
            atlas.expedition_revision() == turns,
            "not one journal turn per operation",
        )?;
        let game = terminal(bytes);
        let valley = game.valley();
        let claimed = |&actor: &Actor| self.reply(done, "claim", actor) == Some("Ok(Progress)");
        let winners: Vec<_> = (self.carrier.into_iter())
            .chain(ACTORS.into_iter().filter(claimed))
            .collect();
        ensure(winners.len() <= 1, "two actors hold one claim")?;
        let winner = winners.first().copied();
        let repair = atlas.bridge().repair;
        ensure(repair == valley.repair, "the two front ends disagree")?;
        // The crate is at the depot, with its one carrier or in the bridge.
        let delivered = match repair {
            Repair::Seeking => {
                ensure(winner.is_none(), "a claimed crate was lost")?;
                None
            }
            Repair::Carrying { carrier, .. } => {
                ensure(winner == Some(carrier), "the crate has another carrier")?;
                None
            }
            Repair::Open(receipt) => {
                let reply = format!("{:?}", Ok::<_, &str>(Effect::Repaired(receipt)));
                ensure(winner == Some(receipt.carrier), "another actor delivered")?;
                let kept = self.reply(done, "deliver", receipt.carrier);
                ensure(kept == Some(&reply), "no reply for the delivery")?;
                Some(receipt)
            }
        };
        let witnessed: Vec<_> = delivered
            .into_iter()
            .map(Memory::WitnessedDelivery)
            .collect();
        ensure(
            valley.potter().memories == witnessed,
            "not one memory per delivery",
        )?;
        for actor in ACTORS {
            let slot = actor as usize;
            let known = valley.potter_routine.people.get(&slot);
            let credit = known.map_or(0, |person| person.favours) + favours(&atlas, slot);
            let earned = delivered.is_some_and(|receipt| receipt.carrier == actor);
            ensure(credit == u32::from(earned), "not one credit per delivery")?;
        }
        self.ready.borrow_mut().insert(bytes.clone(), atlas);
        Ok(())
    }

    fn ending(&self, bytes: &Vec<u8>, _: &Outcomes) -> Result<String, String> {
        Ok(match self.take(bytes).bridge().repair {
            Repair::Seeking => "at the depot".into(),
            Repair::Carrying { carrier, .. } => format!("carried by {carrier:?}"),
            Repair::Open(receipt) => format!("delivered by {:?}", receipt.carrier),
        })
    }
}

const CRATE_BUDGET: Budget = Budget {
    crashes: 1,
    duplicates: 1,
    restarts: 0,
    checkpoints: 0,
    saves_on_exit: false,
    states: 60_000,
    depth: 40,
    cut: None,
};

fn race(name: &str, world: &Crate, states: usize, endings: &[&str]) {
    let found = explore(world, CRATE_BUDGET).unwrap();
    println!("{name}: {found:?}");
    assert_eq!(found.states, states);
    let reached: Vec<_> = found.endings.iter().map(String::as_str).collect();
    assert_eq!(reached, endings);
}

#[test]
fn one_crate_has_one_carrier_when_both_claim_it() {
    let world = Crate::new(&TO_DEPOT, &[CLAIM_A, CLAIM_B]);
    race("claim", &world, 299, &["carried by A", "carried by B"]);
}

#[test]
fn a_haul_earns_one_credit_while_a_rival_claims_the_crate() {
    let walked = [&TO_DEPOT[..], &[CLAIM_A]].concat();
    let mut world = Crate::new(&walked, &[HOME, DELIVER, CLAIM_B]);
    // The search above covers shared ticks. They would double the walks here.
    world.shares_ticks = false;
    race("haul", &world, 3_002, &["carried by A", "delivered by A"]);
}

/// Both searches above in one, with every order of all four requests.
#[test]
#[ignore = "over a minute in a debug build and about 4 s with --release"]
fn the_whole_crate_race_has_one_carrier_and_one_credit() {
    let world = Crate::new(&TO_DEPOT, &[CLAIM_A, CLAIM_B, HOME, DELIVER]);
    let budget = Budget {
        states: 100_000,
        ..CRATE_BUDGET
    };
    let found = explore(&world, budget).unwrap();
    println!("whole race: {found:?}");
    assert_eq!(found.states, 86_749);
    let endings: Vec<_> = found.endings.iter().map(String::as_str).collect();
    assert_eq!(endings, ["carried by A", "carried by B", "delivered by A"]);
}

#[test]
fn a_receipt_that_pays_twice_is_reported_with_its_shortest_trace() {
    let walked = [&TO_DEPOT[..], &[CLAIM_A, HOME]].concat();
    let mut world = Crate::new(&walked, &[DELIVER]);
    let budget = Budget {
        duplicates: 0,
        ..CRATE_BUDGET
    };
    explore(&world, budget).expect("the real handler pays once");
    world.pays_every_receipt = true;
    let expected = "[Deliver(A.deliver), Crash, Retry(A.deliver), Deliver(A.deliver)]: \
                    not one credit per delivery";
    for _ in 0..2 {
        assert_eq!(explore(&world, budget).unwrap_err(), expected);
    }
    let cut = Some(3);
    explore(&world, Budget { cut, ..budget }).expect("a shorter counterexample");
}

// ------------------------------------------------------------- tick by tick

/// What one actor carries and is doing, and what is known of them where they stand.
#[derive(Clone, Debug, PartialEq)]
struct Seat {
    at: RegionCoord,
    task: Option<(Task, u16)>,
    /// Kind, maker and tick of making, oldest first.
    pack: Vec<(ItemKind, Option<(Maker, u64)>)>,
    /// Practice per skill, except [`Skill::Athletics`], which walking trains.
    practice: [u32; PRACTICE.len()],
    /// Favours and gifts the residents of `at` remember.
    credit: [u32; 2],
}

const PRACTICE: [Skill; 5] = [
    Skill::Foraging,
    Skill::Smithing,
    Skill::Pottery,
    Skill::Alchemy,
    Skill::Cooking,
];

fn stub(item: &Item) -> (ItemKind, Option<(Maker, u64)>) {
    let made = item.provenance;
    (
        item.kind,
        made.map(|made| (made.maker_id, made.tick_crafted)),
    )
}

fn credit(sim: &Simulation, slot: usize) -> [u32; 2] {
    let known = sim
        .residents()
        .iter()
        .filter_map(|r| r.routine.people.get(&slot));
    known.fold([0; 2], |[favours, gifts], person| {
        [favours + person.favours, gifts + person.gifts]
    })
}

impl Seat {
    fn of(atlas: &Atlas, slot: usize) -> Self {
        let sim = around(atlas, slot);
        let skills = sim.skills(slot).unwrap();
        Self {
            at: atlas.whereabouts(slot).unwrap().0,
            task: sim.task(slot),
            pack: sim
                .inventory(slot)
                .unwrap()
                .items()
                .iter()
                .map(stub)
                .collect(),
            practice: PRACTICE.map(|skill| skills.xp(skill)),
            credit: credit(sim, slot),
        }
    }

    fn practise(&mut self, skill: Skill) {
        let known = PRACTICE.iter().position(|&s| s == skill).unwrap();
        self.practice[known] += 1;
    }

    fn spend(&mut self, kind: ItemKind) {
        let oldest = self.pack.iter().position(|item| item.0 == kind).unwrap();
        self.pack.remove(oldest);
    }

    /// The seat after one accepted tick of `intent`. A hold pays out on its last
    /// tick only, and anything else drops it. `filled` is whether an earlier
    /// seat filled the potter's order in this tick.
    fn after(
        mut self,
        atlas: &Atlas,
        slot: usize,
        intent: RegionIntent,
        filled: &mut bool,
    ) -> Self {
        let sim = around(atlas, slot);
        let task = match intent {
            RegionIntent::Gather => Task::Gather,
            RegionIntent::Craft(kind) => Task::Craft(kind),
            RegionIntent::Barter { payment, wanted } => Task::Barter { payment, wanted },
            _ => {
                self.task = None;
                match intent {
                    RegionIntent::Help(_) => self.credit[0] += 1,
                    RegionIntent::Gift(id, given) => {
                        self.credit[1] += 1;
                        self.pack.remove(given);
                        let item = sim.inventory(slot).unwrap().items()[given];
                        let order = sim.commission(sim.slot(id).unwrap());
                        if !*filled && order.is_some_and(|order| order.accepts(item)) {
                            *filled = true;
                            self.practise(item.kind.recipe().unwrap().skill);
                        }
                    }
                    _ => {}
                }
                return self;
            }
        };
        let spent = match self.task {
            Some((held, ticks)) if held == task => ticks + 1,
            _ => 1,
        };
        if spent < sim.task_ticks(slot, task).unwrap() {
            self.task = Some((task, spent));
            return self;
        }
        self.task = None;
        match task {
            Task::Gather => {
                let ground = sim.material(sim.actor(slot).unwrap());
                self.pack.push((ground, None));
                self.practise(Skill::Foraging);
            }
            Task::Craft(kind) => {
                let recipe = kind.recipe().unwrap();
                recipe
                    .inputs
                    .into_iter()
                    .for_each(|input| self.spend(input));
                let stamp = (Maker::Actor(slot), sim.tick());
                self.pack.push((kind, Some(stamp)));
                self.practise(recipe.skill);
            }
            Task::Barter {
                payment: [a, b],
                wanted,
            } => {
                self.pack.remove(a.max(b));
                self.pack.remove(a.min(b));
                self.pack.push((wanted, None));
            }
        }
        self
    }
}

/// As in the zone server, a refused intent idles its own slot.
fn allowed(atlas: &Atlas, mut inputs: Pair) -> Pair {
    for (slot, input) in inputs.iter_mut().enumerate() {
        if atlas.check(slot, *input).is_err() {
            *input = IDLE;
        }
    }
    inputs
}

/// One frame under the rules every frame keeps: each seat gains and loses exactly
/// what [`Seat::after`] says, and a pack exists in one region only. Returns the
/// replies by slot and the number of crossings.
fn tick(atlas: &mut Atlas, inputs: Pair) -> Result<([Option<Outcome>; 2], usize), String> {
    let inputs = allowed(atlas, inputs);
    let mut filled = HashMap::new();
    let expected = [0, 1].map(|slot| {
        let seat = Seat::of(atlas, slot);
        let filled = filled.entry(seat.at).or_insert(false);
        seat.after(atlas, slot, inputs[slot], filled)
    });
    let (before, turns) = (atlas.tick(), atlas.expedition_revision());
    let mut replies = [None; 2];
    let crossings = atlas.step_with_replies(&inputs, |slot, reply| replies[slot] = Some(reply))?;
    ensure(atlas.tick() == before + 1, "a frame is not one tick")?;
    ensure(
        atlas.expedition_revision() <= turns + replies.iter().flatten().count(),
        "the road journal grew by itself",
    )?;
    for (slot, mut want) in expected.into_iter().enumerate() {
        let left = atlas.region(want.at).ok_or("an occupied region vanished")?;
        let kept = credit(left, slot) == want.credit;
        ensure(kept, "a frame credited the wrong amount")?;
        let mut moves = crossings.iter().filter(|c| c.actor == slot);
        if let Some(crossing) = moves.next() {
            crossing.outcome?;
            want.at = crossing.to;
        }
        let got = Seat::of(atlas, slot);
        want.credit = got.credit;
        if got != want {
            let name = NAMES[slot];
            return Err(format!("{name} has {got:?} instead of {want:?}"));
        }
        for region in atlas.visited().filter(|&region| region != got.at) {
            let empty = atlas.region(region).is_none_or(|sim| {
                sim.inventory(slot).unwrap().items().is_empty() && sim.task(slot).is_none()
            });
            ensure(empty, "one actor left a pack behind")?;
        }
    }
    let crossed = crossings.len();
    Ok((replies, crossed))
}

/// Every schedule of both actors over a few ticks, with a restart of the world
/// after any subset of them. A state is the save the world last started from and
/// the ticks it ran since, because nothing older can reach a restored world.
struct Schedule {
    start: Vec<u8>,
    choices: [Vec<(&'static str, RegionIntent)>; 2],
    ticks: usize,
    /// Fault: a restored world drops what the actors were holding.
    forgets_holds: bool,
}

#[derive(Clone, Copy)]
enum Move {
    Tick(usize),
    Restore,
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct Run {
    origin: usize,
    since: Vec<usize>,
}

#[derive(Debug, PartialEq)]
struct Search {
    states: usize,
    transitions: usize,
    /// Distinct saves.
    nodes: usize,
    crossings: usize,
    /// The packs, regions and positions reachable at the last tick, ignoring how.
    endings: usize,
}

impl Schedule {
    fn new(
        start: Vec<u8>,
        a: &[(&'static str, RegionIntent)],
        b: &[(&'static str, RegionIntent)],
        ticks: usize,
    ) -> Self {
        Self {
            start,
            choices: [a.to_vec(), b.to_vec()],
            ticks,
            forgets_holds: false,
        }
    }

    fn joint(&self, choice: usize) -> [(&'static str, RegionIntent); 2] {
        let [a, b] = &self.choices;
        [a[choice / b.len()], b[choice % b.len()]]
    }

    fn describe(&self, action: Move) -> String {
        match action {
            Move::Restore => "Restore".into(),
            Move::Tick(choice) => {
                let [a, b] = self.joint(choice);
                format!("A.{}+B.{}", a.0, b.0)
            }
        }
    }

    /// The live world of this run, rebuilt from its origin. [`tick`] checked each
    /// of these frames when the search first took it.
    fn world(&self, nodes: &[Vec<u8>], run: &Run) -> Atlas {
        let mut atlas = load(&nodes[run.origin]);
        for (i, &choice) in run.since.iter().enumerate() {
            let inputs = allowed(&atlas, self.inputs(run, i, choice));
            atlas.step(&inputs).unwrap();
        }
        atlas
    }

    fn inputs(&self, run: &Run, at: usize, choice: usize) -> Pair {
        let forgotten = self.forgets_holds && run.origin != 0 && at == 0;
        if forgotten {
            [IDLE; 2]
        } else {
            self.joint(choice).map(|(_, intent)| intent)
        }
    }

    /// Visit every run, breadth first, so an error carries a shortest trace.
    /// `cut` leaves states at that depth unexpanded.
    fn explore(&self, cut: Option<usize>) -> Result<Search, String> {
        let choices = self.choices[0].len() * self.choices[1].len();
        let mut nodes = vec![self.start.clone()];
        let mut index = HashMap::from([(self.start.clone(), 0)]);
        // Any two worlds with equal saves must agree on the next save, whether
        // they were restored or ran through. That covers every later tick.
        let mut next: HashMap<(usize, usize), usize> = HashMap::new();
        let first = Run {
            origin: 0,
            since: Vec::new(),
        };
        // Per state: the run, its save, ticks so far, parent and depth.
        let mut states = vec![(first.clone(), 0, 0, None::<(usize, Move)>, 0)];
        let mut seen = HashSet::from([first]);
        let mut queue = VecDeque::from([0]);
        let (mut transitions, mut crossings) = (0, 0);
        let (mut audited, mut endings) = (HashSet::new(), HashSet::new());
        while let Some(at) = queue.pop_front() {
            let (run, node, ticks, _, depth) = states[at].clone();
            if cut == Some(depth) {
                continue;
            }
            let ticking = (ticks < self.ticks).then_some(0..choices);
            let restore = (!run.since.is_empty()).then_some(Move::Restore);
            for action in ticking.into_iter().flatten().map(Move::Tick).chain(restore) {
                transitions += 1;
                let mut step = || -> Result<(Run, usize, usize), String> {
                    let choice = match action {
                        Move::Restore => {
                            if audited.insert(node) {
                                audit_restore(&nodes[node])?;
                            }
                            let run = Run {
                                origin: node,
                                since: Vec::new(),
                            };
                            return Ok((run, node, ticks));
                        }
                        Move::Tick(choice) => choice,
                    };
                    let mut atlas = self.world(&nodes, &run);
                    let inputs = self.inputs(&run, run.since.len(), choice);
                    crossings += tick(&mut atlas, inputs)?.1;
                    let bytes = save(&atlas);
                    let id = *index.entry(bytes).or_insert_with_key(|bytes| {
                        nodes.push(bytes.clone());
                        nodes.len() - 1
                    });
                    let agreed = *next.entry((node, choice)).or_insert(id) == id;
                    ensure(agreed, "a restored world took another path")?;
                    if ticks + 1 == self.ticks {
                        let seats =
                            [0, 1].map(|slot| (Seat::of(&atlas, slot), atlas.whereabouts(slot)));
                        endings.insert(format!("{seats:?}"));
                    }
                    let mut run = run.clone();
                    run.since.push(choice);
                    Ok((run, id, ticks + 1))
                };
                let (run, node, ticks) = step().map_err(|reason| {
                    let mut path = vec![self.describe(action)];
                    let mut parent = states[at].3;
                    while let Some((from, action)) = parent {
                        path.push(self.describe(action));
                        parent = states[from].3;
                    }
                    path.reverse();
                    format!("[{}]: {reason}", path.join(", "))
                })?;
                if seen.insert(run.clone()) {
                    queue.push_back(states.len());
                    states.push((run, node, ticks, Some((at, action)), depth + 1));
                }
            }
        }
        Ok(Search {
            states: states.len(),
            transitions,
            nodes: nodes.len(),
            crossings,
            endings: endings.len(),
        })
    }
}

/// Both actors beside the cottage and the potter. Each carries a pot fit for the
/// potter's open order and two reeds.
static STOCKED: LazyLock<Vec<u8>> = LazyLock::new(|| {
    let mut atlas = Atlas::new(WORLD_SEED, 2, village).unwrap();
    let both = |atlas: &mut Atlas, act| Trial::default().step(atlas, [act; 2], HOLD_TICKS).unwrap();
    let ready = |atlas: &Atlas, slot| {
        let sim = around(atlas, slot);
        let order = sim.commission(REN);
        let mut pack = sim.inventory(slot).unwrap().items().iter();
        order.is_some_and(|order| pack.any(|&item| order.accepts(item)))
    };
    while !(ready(&atlas, 0) && ready(&atlas, 1)) {
        for act in [Act::Gather, Act::Gather, Act::Gather, Act::Barter, POT] {
            both(&mut atlas, act);
        }
    }
    for _ in 0..2 {
        both(&mut atlas, Act::Gather);
    }
    let away = |atlas: &Atlas, slot| {
        let help = Act::Help.intent(atlas, slot).unwrap();
        atlas.check(slot, help).is_err()
    };
    while away(&atlas, 0) || away(&atlas, 1) {
        atlas.step(&[IDLE; 2]).unwrap();
    }
    save(&atlas)
});

/// Two ticks before the first actor to walk south from [`STOCKED`] crosses.
fn at_border(walks: Pair) -> Vec<u8> {
    let mut atlas = load(&STOCKED);
    let mut saves = VecDeque::new();
    while atlas.whereabouts(0).unwrap().0 == ROAD {
        saves.push_back(save(&atlas));
        if saves.len() > 2 {
            saves.pop_front();
        }
        atlas.step(&walks).unwrap();
    }
    saves.pop_front().unwrap()
}

/// Hold both intents until each needs two more ticks.
fn nearly(start: &[u8], intents: Pair, tasks: [Task; 2]) -> Vec<u8> {
    let mut atlas = load(start);
    let left = |atlas: &Atlas, slot: usize| {
        let sim = around(atlas, slot);
        let spent = sim.task(slot).map_or(0, |(_, ticks)| ticks);
        sim.task_ticks(slot, tasks[slot]).unwrap() - spent
    };
    while [0, 1].iter().any(|&slot| left(&atlas, slot) > 2) {
        let inputs = [0, 1].map(|slot| {
            let other = left(&atlas, 1 - slot);
            // The shorter hold starts later, so that both end together.
            let waits = left(&atlas, slot) < other;
            if waits { IDLE } else { intents[slot] }
        });
        tick(&mut atlas, inputs).unwrap();
    }
    save(&atlas)
}

const RATION: RegionIntent = RegionIntent::Craft(ItemKind::WayfarerRation);
const GATHERS: [(&str, RegionIntent); 2] = [("gather", RegionIntent::Gather), ("idle", IDLE)];

fn gathering() -> Schedule {
    let start = nearly(&STOCKED, [RegionIntent::Gather; 2], [Task::Gather; 2]);
    Schedule::new(start, &GATHERS, &GATHERS, 5)
}

/// States, saves, crossings and endings.
fn pin(found: &Search, counts: [usize; 4]) {
    let Search {
        states,
        nodes,
        crossings,
        endings,
        ..
    } = *found;
    assert_eq!([states, nodes, crossings, endings], counts);
}

#[test]
fn two_gathers_pay_once_each_under_every_schedule_and_restart() {
    let found = gathering().explore(None).unwrap();
    println!("gather: {found:?}");
    pin(&found, [4_345, 169, 0, 81]);
}

#[test]
fn a_craft_and_a_gather_survive_a_restart_at_every_tick() {
    let start = nearly(
        &STOCKED,
        [RATION, RegionIntent::Gather],
        [Task::Craft(ItemKind::WayfarerRation), Task::Gather],
    );
    let crafts = [
        ("craft", RATION),
        ("gather", RegionIntent::Gather),
        ("idle", IDLE),
    ];
    let found = Schedule::new(start, &crafts, &GATHERS, 4)
        .explore(None)
        .unwrap();
    println!("craft: {found:?}");
    pin(&found, [4_111, 139, 0, 77]);
}

#[test]
fn a_border_crossing_survives_a_restart_at_every_tick() {
    let walks = [("south", SOUTH), ("north", NORTH)];
    let other = [("south", SOUTH), ("gather", RegionIntent::Gather)];
    let found = Schedule::new(at_border([SOUTH; 2]), &walks, &other, 4);
    let found = found.explore(None).unwrap();
    println!("border: {found:?}");
    pin(&found, [1_192, 136, 464, 77]);
}

#[test]
fn a_restart_that_drops_a_hold_is_reported_with_its_shortest_trace() {
    let mut world = gathering();
    world.forgets_holds = true;
    let expected = "[A.gather+B.gather, Restore, A.gather+B.gather]: \
                    a restored world took another path";
    for _ in 0..2 {
        assert_eq!(world.explore(None).unwrap_err(), expected);
    }
    world.explore(Some(2)).expect("a shorter counterexample");
}

// --------------------------------------------- seeded sequences and shrinking

/// The longest hold: an untrained craft.
const HOLD_TICKS: usize = 120;
/// A hold cut short, so that a restart can fall inside it.
const PART_TICKS: usize = 7;
const WALK_TICKS: usize = 4;
/// Halfway down a region of the village.
const BORDER_MIDDLE_MM: i32 = 16_000;
const SEEDS: u64 = 8;
const STEPS: usize = 40;
const POT: Act = Act::Craft(ItemKind::Pot);
/// What each actor asks of the road, in this order, under a new ID each time.
const ERRAND: [Intent; 5] = [
    Intent::Join,
    Intent::Ridge,
    Intent::PickupAt(1),
    Intent::Home,
    Intent::DeliverAt(1),
];

#[derive(Clone, Copy, Debug, PartialEq)]
enum Act {
    Idle,
    Walk([i16; 2]),
    /// Walk at the nearest north or south border.
    Border,
    Gather,
    Barter,
    Craft(ItemKind),
    Gift,
    Help,
    /// The next line of [`ERRAND`].
    Ask,
    /// The last errand line again, under its old ID.
    Retry,
}

impl Act {
    /// The intent for one tick, or `None` without the goods. An ask needs the
    /// actor's own record, so [`Trial::step`] supplies it.
    fn intent(self, atlas: &Atlas, slot: usize) -> Option<RegionIntent> {
        let items = around(atlas, slot).inventory(slot).unwrap().items();
        let held = |kind| (0..items.len()).filter(move |&i| items[i].kind == kind);
        let ren = around(atlas, slot).residents()[REN].profile.id;
        Some(match self {
            Act::Idle | Act::Ask | Act::Retry => IDLE,
            Act::Walk([x, z]) => {
                let pace = MM_PER_TICK as i16;
                RegionIntent::Move([x * pace, 0, z * pace])
            }
            Act::Border => {
                let sim = around(atlas, slot);
                let north = sim.actor(slot).unwrap().0[2] < BORDER_MIDDLE_MM;
                if north { NORTH } else { SOUTH }
            }
            Act::Gather => RegionIntent::Gather,
            Act::Barter => {
                let mut reeds = held(ItemKind::Reed);
                RegionIntent::Barter {
                    payment: [reeds.next()?, reeds.next()?],
                    wanted: ItemKind::Clay,
                }
            }
            Act::Craft(kind) => RegionIntent::Craft(kind),
            Act::Gift => {
                let order = around(atlas, slot).commission(REN);
                let fits = |&i: &usize| order.is_some_and(|order| order.accepts(items[i]));
                let fitting = held(ItemKind::Pot).find(fits);
                RegionIntent::Gift(ren, fitting.or_else(|| held(ItemKind::Pot).next())?)
            }
            Act::Help => RegionIntent::Help(ren),
        })
    }

    /// Whether this act ends after `ticks` of it.
    fn ends(self, atlas: &Atlas, slot: usize, ticks: usize) -> bool {
        match self {
            Act::Gather | Act::Barter | Act::Craft(_) => around(atlas, slot).task(slot).is_none(),
            Act::Walk(_) | Act::Border => ticks >= WALK_TICKS,
            _ => true,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Step {
    /// One act per actor, for at most this many ticks.
    Acts([Act; 2], usize),
    /// Save the world, end it and go on from the save.
    Restore,
}

fn describe(steps: &[Step]) -> String {
    let steps = steps.iter().map(|step| match step {
        Step::Restore => "Restore".into(),
        Step::Acts([a, b], ticks) => format!("A.{a:?}+B.{b:?} x{ticks}"),
    });
    format!("[{}]", steps.collect::<Vec<String>>().join(", "))
}

/// What the two clients remember, and what happened so far.
#[derive(Default)]
struct Trial {
    asked: [usize; 2],
    last: [Option<(Command, Outcome)>; 2],
    tally: BTreeMap<&'static str, usize>,
    /// Fault: a retry of a successful order earns the potter's thanks.
    pays_retries: bool,
}

impl Trial {
    fn count(&mut self, what: &'static str, times: usize) {
        *self.tally.entry(what).or_default() += times;
    }

    fn step(&mut self, atlas: &mut Atlas, acts: [Act; 2], limit: usize) -> Result<(), String> {
        let mut done = [false; 2];
        for ticks in 0..limit {
            let mut sent = [None; 2];
            let mut inputs = [IDLE; 2];
            for slot in (0..2).filter(|&slot| !done[slot]) {
                sent[slot] = match acts[slot] {
                    Act::Ask => ERRAND.get(self.asked[slot]).map(|&action| Command {
                        actor: ACTORS[slot],
                        id: self.asked[slot] as u64 + 1,
                        action,
                    }),
                    Act::Retry => self.last[slot].map(|(command, _)| command),
                    _ => None,
                };
                let act = acts[slot].intent(atlas, slot);
                inputs[slot] = sent[slot].map(order).or(act).unwrap_or(IDLE);
            }
            self.tick(atlas, acts, inputs, sent)?;
            for slot in 0..2 {
                done[slot] |= acts[slot].ends(atlas, slot, ticks + 1);
            }
            if done == [true; 2] {
                break;
            }
        }
        Ok(())
    }

    fn tick(
        &mut self,
        atlas: &mut Atlas,
        acts: [Act; 2],
        inputs: Pair,
        sent: [Option<Command>; 2],
    ) -> Result<(), String> {
        let look = |atlas: &Atlas| [0, 1].map(|slot| Seat::of(atlas, slot));
        let packs = |atlas: &Atlas| [0, 1].map(|slot| atlas.expedition_pack(slot));
        let athletics = |atlas: &Atlas, slot| {
            let skills = around(atlas, slot).skills(slot).unwrap();
            skills.xp(Skill::Athletics)
        };
        let wants_pot = |atlas: &Atlas| atlas.region(ROAD).unwrap().commission(REN).is_some();
        let (seats, trained) = (look(atlas), [0, 1].map(|slot| athletics(atlas, slot)));
        let (road, turns) = (packs(atlas), atlas.expedition_revision());
        let wanted = wants_pot(atlas);

        let (replies, crossed) = tick(atlas, inputs)?;
        self.count("crossed", crossed);
        self.count("filled the order", usize::from(wanted && !wants_pot(atlas)));
        let mut asks = 0;
        for slot in 0..2 {
            // Without a reply the actor stood in a region without the road.
            let (Some(command), Some(reply)) = (sent[slot], replies[slot]) else {
                continue;
            };
            if acts[slot] == Act::Ask {
                asks += 1;
                self.asked[slot] += 1;
                self.last[slot] = Some((command, reply));
                self.count(if reply.is_ok() { "asked" } else { "refused" }, 1);
                continue;
            }
            let first = self.last[slot].map(|(_, first)| first);
            ensure(first == Some(reply), "a retry changed the receipt")?;
            self.count("retried", 1);
            if self.pays_retries && reply.is_ok() {
                let mut credit = [IDLE; 2];
                credit[slot] = Act::Help.intent(atlas, slot).unwrap();
                if atlas.check(slot, credit[slot]).is_ok() {
                    atlas.step(&credit)?;
                }
            }
        }
        let turned = atlas.expedition_revision() - turns;
        ensure(turned == asks, "not one journal turn per order")?;
        ensure(asks > 0 || packs(atlas) == road, "a retry moved the road")?;
        for (slot, (was, is)) in seats.into_iter().zip(look(atlas)).enumerate() {
            ensure(
                athletics(atlas, slot) >= trained[slot],
                "an actor lost practice",
            )?;
            if acts[slot] == Act::Retry {
                ensure(is.credit == was.credit, "a retry earned credit")?;
            }
            let gain = |now: u32, then: u32| now.saturating_sub(then) as usize;
            if is.at == was.at {
                self.count("helped", gain(is.credit[0], was.credit[0]));
                self.count("gave", gain(is.credit[1], was.credit[1]));
            }
            self.count("gathered", gain(is.practice[0], was.practice[0]));
            let made = |seat: &Seat| {
                let stamped = seat.pack.iter().filter(|item| item.1.is_some());
                stamped.map(|item| item.1.unwrap().1).max()
            };
            self.count("crafted", usize::from(made(&is) > made(&was)));
        }
        Ok(())
    }
}

/// Run the steps and return the digest after each, or the failing step. Without
/// `restores`, a [`Step::Restore`] leaves the live world alone.
fn run(
    start: &[u8],
    steps: &[Step],
    restores: bool,
    trial: &mut Trial,
) -> Result<(Vec<u8>, Vec<String>), (usize, String)> {
    let mut atlas = load(start);
    let mut digests = Vec::new();
    for (at, &step) in steps.iter().enumerate() {
        let result = match step {
            Step::Acts(acts, ticks) => trial.step(&mut atlas, acts, ticks),
            Step::Restore if restores => {
                let held = (0..2).filter(|&slot| around(&atlas, slot).task(slot).is_some());
                trial.count("restored in a hold", held.count());
                audit_restore(&save(&atlas)).map(|restored| atlas = restored)
            }
            Step::Restore => Ok(()),
        };
        result.map_err(|reason| (at, reason))?;
        digests.push(atlas.digest().unwrap());
    }
    Ok((save(&atlas), digests))
}

/// Every check on one sequence. It runs twice with its restarts and once without.
fn verify(start: &[u8], steps: &[Step], pays_retries: bool) -> Result<Trial, (usize, String)> {
    let trial = || Trial {
        pays_retries,
        ..Trial::default()
    };
    let last = steps.len().saturating_sub(1);
    let mut first = trial();
    let (bytes, digests) = run(start, steps, true, &mut first)?;
    for (restores, reason) in [
        (true, "a second run took another path"),
        (false, "a restart changed a digest"),
    ] {
        let (_, again) = run(start, steps, restores, &mut trial())?;
        if let Some(at) = (0..digests.len()).find(|&at| digests[at] != again[at]) {
            return Err((at, reason.into()));
        }
    }
    // The terminal agrees that one delivery earned one credit, and nothing else did.
    let valley = terminal(&bytes);
    for (slot, actor) in ACTORS.into_iter().enumerate() {
        let known = valley.valley().potter_routine.people.get(&slot);
        let credit = known.map_or(0, |person| person.favours);
        let delivered = matches!(first.last[slot], Some((_, Ok(Effect::Repaired(receipt))))
            if receipt.carrier == actor);
        first.count("delivered", usize::from(delivered));
        let paid = ensure(
            credit == u32::from(delivered),
            "not one credit per delivery",
        );
        paid.map_err(|reason| (last, reason))?;
    }
    Ok(first)
}

/// Shrink a failing sequence until no single step can go, no single act can turn
/// idle and no step can last one tick. Returns it with its own failure.
fn shrink(
    mut steps: Vec<Step>,
    fails: impl Fn(&[Step]) -> Option<(usize, String)>,
) -> (Vec<Step>, String) {
    let (at, mut reason) = fails(&steps).expect("a failing sequence");
    steps.truncate(at + 1);
    // Every accepted change removes a step, an act or ticks, so this ends.
    loop {
        let before = steps.clone();
        for at in (0..steps.len()).rev() {
            let removed = [&steps[..at], &steps[at + 1..]].concat();
            if let Some((_, found)) = fails(&removed) {
                (steps, reason) = (removed, found);
                continue;
            }
            for simplify in [
                |[_, b], ticks| Step::Acts([Act::Idle, b], ticks),
                |[a, _], ticks| Step::Acts([a, Act::Idle], ticks),
                |acts, _| Step::Acts(acts, 1),
            ] as [fn([Act; 2], usize) -> Step; 3]
            {
                let Step::Acts(acts, ticks) = steps[at] else {
                    break;
                };
                let mut simpler = steps.clone();
                simpler[at] = simplify(acts, ticks);
                if simpler != steps
                    && let Some((_, found)) = fails(&simpler)
                {
                    (steps, reason) = (simpler, found);
                }
            }
        }
        if steps == before {
            return (steps, reason);
        }
    }
}

/// The same generator as `two_actor_replay.rs`.
struct Random(u64);

impl Random {
    fn below(&mut self, limit: usize) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1);
        (self.0 >> 32) as usize % limit
    }

    fn act(&mut self) -> Act {
        const ACTS: [Act; 16] = [
            Act::Idle,
            Act::Border,
            Act::Border,
            Act::Gather,
            Act::Gather,
            Act::Gather,
            Act::Barter,
            Act::Craft(ItemKind::WayfarerRation),
            POT,
            Act::Gift,
            Act::Help,
            Act::Ask,
            Act::Ask,
            Act::Ask,
            Act::Retry,
            Act::Retry,
        ];
        match self.below(ACTS.len() + 1) {
            16 => Act::Walk([0, 1].map(|_| self.below(3) as i16 - 1)),
            at => ACTS[at],
        }
    }

    fn steps(&mut self) -> Vec<Step> {
        let step = |_| {
            if self.below(8) == 0 {
                return Step::Restore;
            }
            let ticks = [PART_TICKS, HOLD_TICKS][self.below(2)];
            Step::Acts([self.act(), self.act()], ticks)
        };
        (0..STEPS).map(step).collect()
    }
}

/// Both actors by the potter on even seeds. On odd seeds A is at the border.
fn starts() -> [Vec<u8>; 2] {
    [STOCKED.clone(), at_border([SOUTH, IDLE])]
}

/// One thread per seed, results in seed order.
fn each_seed<T: Send>(work: impl Fn(u64) -> T + Sync) -> Vec<T> {
    thread::scope(|scope| {
        let seeds = (0..SEEDS).map(|seed| {
            let work = &work;
            scope.spawn(move || work(seed))
        });
        let seeds: Vec<_> = seeds.collect();
        seeds.into_iter().map(|seed| seed.join().unwrap()).collect()
    })
}

#[test]
fn seeded_sequences_conserve_goods_and_replay_to_equal_digests() {
    let starts = starts();
    let check = |seed: u64| {
        let start = &starts[seed as usize % 2];
        let steps = Random(seed).steps();
        verify(start, &steps, false).unwrap_or_else(|_| {
            let (steps, reason) = shrink(steps, |steps| verify(start, steps, false).err());
            panic!("seed {seed}: {}: {reason}", describe(&steps));
        })
    };
    let mut tally = BTreeMap::new();
    for (what, times) in each_seed(|seed| check(seed).tally).into_iter().flatten() {
        *tally.entry(what).or_insert(0) += times;
    }
    println!("seeded: {tally:?}");
    for what in [
        "asked",
        "refused",
        "retried",
        "delivered",
        "gathered",
        "crafted",
        "helped",
        "gave",
        "filled the order",
        "crossed",
        "restored in a hold",
    ] {
        assert!(tally.get(what).is_some_and(|&n| n > 0), "never {what}");
    }
}

#[test]
fn a_retry_that_pays_shrinks_to_the_order_and_its_retry() {
    let start = &STOCKED;
    let fails = |steps: &[Step]| {
        let mut trial = Trial {
            pays_retries: true,
            ..Trial::default()
        };
        run(start, steps, true, &mut trial).err()
    };
    let found = each_seed(|seed| {
        let steps = Random(seed).steps();
        fails(&steps)?;
        let (steps, reason) = shrink(steps, fails);
        Some(format!("{}: {reason}", describe(&steps)))
    });
    // The other seeds never retry an accepted order within the potter's reach.
    let by_a = "[A.Ask+B.Idle x1, A.Retry+B.Idle x1]: a retry earned credit";
    let by_b = "[A.Idle+B.Ask x1, A.Idle+B.Retry x1]: a retry earned credit";
    println!("shrunk: {found:?}");
    let found: Vec<_> = found.iter().flatten().map(String::as_str).collect();
    assert_eq!(found, [by_b, by_b, by_a, by_b, by_b]);
}
