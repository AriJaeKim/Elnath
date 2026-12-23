//! Exhaustive two-actor races over production code: the terminal [`Game`], the
//! [`Atlas`] expedition, village trades in an [`Atlas`] and the delivery store.
//! The network reorders and repeats messages. The authority restarts between a
//! commit and its reply. For region trades one client's link disconnects, or the
//! whole server restarts from its last save. `explorer` owns that model.
mod common;
#[path = "common/explorer.rs"]
mod explorer;

use common::{hamlet, source};
use elnath_net::tx_store::{
    Account, Delivery, FileTransactionalStore, StoreError, TransactionalStore,
};
use elnath_sim::{
    Actor::{self, A, B},
    Atlas, BARTER_COST, BUY_COST, BridgeState, Command, DAY_SECONDS, Effect, Event, ExpeditionPack,
    Game, Intent, Item, ItemKind, ListingId, Maker, Memory, Outcome, Receipt, RegionIntent, Repair,
    Simulation, Skill, TICKS_PER_SECOND, Task, digest,
};
use explorer::{Authority, Budget, Frame, Identity, Op, Outcomes, Report, explore};
use std::{
    cell::RefCell,
    collections::{BTreeMap, HashMap},
    fs,
    hash::{Hash, Hasher},
    path::PathBuf,
    process,
    sync::LazyLock,
};

const ACTORS: [Actor; 2] = [A, B];
/// Both actors use the same numbers, so only `(actor, id)` tells them apart.
const FIRST_ID: u64 = 50;

const BUDGET: Budget = Budget {
    crashes: 1,
    duplicates: 1,
    restarts: 0,
    checkpoints: 0,
    saves_on_exit: false,
    states: 60_000,
    depth: 40,
    cut: None,
};

/// The server is killed once, before or after its one checkpoint.
const RESTART: Budget = Budget {
    crashes: 0,
    duplicates: 0,
    restarts: 1,
    checkpoints: 1,
    ..BUDGET
};

fn ensure(holds: bool, reason: &str) -> Result<(), String> {
    holds.then_some(()).ok_or_else(|| reason.to_string())
}

/// Number each actor's operations in the order that actor sent them.
fn commands(plan: &[(Actor, &'static str, Intent)]) -> (Vec<Op>, Vec<Command>) {
    let mut next = [FIRST_ID; 2];
    plan.iter()
        .map(|&(actor, label, action)| {
            let id = next[actor as usize];
            next[actor as usize] += 1;
            let op = Op {
                actor: actor as usize,
                label,
            };
            (op, Command { actor, id, action })
        })
        .unzip()
}

/// Explore, then pin the search size and the exact set of endings. A smaller
/// search or a winner that can no longer win is a failure, not a pass.
fn check(
    name: &str,
    world: &impl Authority,
    budget: Budget,
    states: usize,
    endings: &[&str],
) -> Report {
    let clock = std::time::Instant::now();
    let found = explore(world, budget).unwrap_or_else(|trace| panic!("{name}: {trace}"));
    println!(
        "{name}: {} states, {} transitions, {} interleavings, depth {}, \
         {} durable states, {} production frames, \
         restarts {} kept and {} rolled back, {:?}",
        found.states,
        found.transitions,
        found.interleavings,
        found.depth,
        found.nodes,
        found.frames,
        found.kept,
        found.rolled_back,
        clock.elapsed(),
    );
    let reached: Vec<_> = found.endings.iter().map(String::as_str).collect();
    assert_eq!(reached, endings, "{name}");
    assert_eq!(found.states, states, "{name} explored a different space");
    found
}

/// The same shortest trace on every run, and nothing wrong one action earlier.
fn counterexample(world: &impl Authority, budget: Budget, actions: usize, expected: &str) {
    for _ in 0..2 {
        assert_eq!(explore(world, budget).unwrap_err(), expected);
    }
    let cut = Some(actions - 1);
    explore(world, Budget { cut, ..budget }).expect("a shorter counterexample");
}

// ---------------------------------------------------------------- Game

/// The terminal fixture. Only the command log survives a crash. The audit
/// replays that log into a new [`Game`] once per state.
struct Valley {
    setup: Vec<Command>,
    ops: Vec<Op>,
    commands: Vec<Command>,
    /// Games already in a known state with known replies. A walk costs about
    /// 25 ms in a debug build, so the next frame from there takes one of these.
    ready: RefCell<HashMap<(String, Outcomes), Vec<Game>>>,
    /// Fault: a retry misses its stored reply and is applied as a new operation.
    forgets_replies: bool,
}

/// The log and the state it leads to. Two orders that end in the same state with
/// the same replies have the same future, so they count as one.
#[derive(Clone)]
struct Trip {
    log: Vec<usize>,
    print: String,
    /// Part of `print`, kept readable to name the ending.
    repair: Repair,
}

impl PartialEq for Trip {
    fn eq(&self, other: &Self) -> bool {
        self.print == other.print
    }
}
impl Eq for Trip {}
impl Hash for Trip {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.print.hash(state);
    }
}

fn fingerprint(game: &Game) -> String {
    // The v1 valley hash skips the reconstructed routine, which holds the credit.
    digest(&(game.valley(), &game.valley().potter_routine)).unwrap()
}

impl Valley {
    fn new(setup: &[(Actor, Intent)], plan: &[(Actor, &'static str, Intent)]) -> Self {
        let (ops, commands) = commands(plan);
        let setup = (1..)
            .zip(setup)
            .map(|(id, &(actor, action))| Command { actor, id, action })
            .collect();
        Self {
            setup,
            ops,
            commands,
            ready: RefCell::default(),
            forgets_replies: false,
        }
    }

    /// Both runners wait at the depot for the same crate. A may drop it again.
    fn claim() -> Self {
        use Intent::*;
        Self::new(
            &[(A, Join), (B, Join), (A, Ridge), (B, Ridge)],
            &[
                (A, "pickup", PickupAt(1)),
                (A, "release", Release(1)),
                (B, "pickup", PickupAt(1)),
            ],
        )
    }

    /// Both runners prepare in town, where nothing walks.
    fn town() -> Self {
        use Intent::*;
        Self::new(
            &[(A, Join), (B, Join)],
            &[
                (A, "cache", Cache),
                (A, "craft", Craft),
                (B, "cache", Cache),
            ],
        )
    }

    /// A brings the crate home over the ford with B's seal, then sends both a
    /// release and a delivery. B waits at the depot for the renewed claim.
    fn handoff() -> Self {
        use Intent::*;
        Self::new(
            &[
                (A, Join),
                (B, Join),
                (B, Cache),
                (B, Craft),
                (B, Offer),
                (A, Take),
                (A, Ford),
                (A, Wait(90)),
                (A, Wade),
                (B, Ridge),
                (A, PickupAt(1)),
                (A, Home),
            ],
            &[
                (A, "release", Release(1)),
                (A, "deliver", DeliverAt(1)),
                (B, "pickup", PickupAt(2)),
            ],
        )
    }

    fn replay(&self, log: &[usize]) -> Game {
        let mut game = Game::new().unwrap();
        for &command in &self.setup {
            assert_eq!(game.submit(command), Ok(Effect::Progress), "{command:?}");
        }
        for &op in log {
            let _ = game.submit(self.commands[op]);
        }
        game
    }

    fn keep(&self, print: &str, done: &Outcomes, game: Game) {
        let key = (print.to_string(), done.clone());
        self.ready.borrow_mut().entry(key).or_default().push(game);
    }
}

impl Authority for Valley {
    type Node = Trip;

    fn identity(&self) -> Identity {
        Identity::Operation
    }
    fn ops(&self) -> &[Op] {
        &self.ops
    }
    fn start(&self) -> Trip {
        let game = self.replay(&[]);
        Trip {
            log: Vec::new(),
            print: fingerprint(&game),
            repair: game.valley().repair,
        }
    }

    fn frame(&self, trip: &Trip, done: &Outcomes, ops: &[usize]) -> Result<Frame<Trip>, String> {
        let key = (trip.print.clone(), done.clone());
        let kept = self.ready.borrow_mut().get_mut(&key).and_then(Vec::pop);
        let mut game = kept.unwrap_or_else(|| self.replay(&trip.log));
        let mut faulty = false;
        let (mut node, mut outcomes, mut replies) = (trip.clone(), done.clone(), Vec::new());
        for &op in ops {
            let mut command = self.commands[op];
            if self.forgets_replies && done[op].is_some() {
                command.id += 100;
                faulty = true;
            }
            let reply = format!("{:?}", game.submit(command));
            let print = fingerprint(&game);
            if done[op].is_none() || print != node.print {
                node.log.push(op);
            }
            let other = Command {
                action: Intent::Wait(1),
                ..command
            };
            ensure(
                game.submit(other) == Err("Operation ID already used for a different action")
                    && fingerprint(&game) == print,
                "an operation ID accepted a second payload",
            )?;
            node.print = print;
            outcomes[op].get_or_insert_with(|| reply.clone());
            replies.push(reply);
        }
        node.repair = game.valley().repair;
        // A faulty game holds a reply that `outcomes` does not list.
        if !faulty {
            self.keep(&node.print, &outcomes, game);
        }
        Ok(Frame {
            node,
            replies,
            outcomes,
        })
    }

    fn audit(&self, trip: &Trip, done: &Outcomes) -> Result<(), String> {
        let game = self.replay(&trip.log);
        ensure(fingerprint(&game) == trip.print, "replay changed the state")?;
        for (op, first) in done.iter().enumerate() {
            let Some(first) = first else { continue };
            let stored = game.retry(self.commands[op]).map(|o| format!("{o:?}"));
            ensure(stored.as_ref() == Some(first), "replay changed a receipt")?;
        }
        let valley = game.valley();
        let credit = |actor: Actor| {
            let known = valley.potter_routine.people.get(&(actor as usize));
            known.map_or(0, |person| person.favours)
        };
        let memories = valley.potter().memories;
        if let Repair::Open(receipt) = valley.repair {
            for actor in ACTORS {
                let earned = receipt.carrier == actor || receipt.maker == Some(actor);
                ensure(credit(actor) == u32::from(earned), "not one credit each")?;
            }
            let witnessed = memories == [Memory::WitnessedDelivery(receipt)];
            ensure(witnessed, "not one delivery memory")?;
        } else {
            ensure(credit(A) + credit(B) == 0, "credit without a delivery")?;
            ensure(memories.is_empty(), "memory without a delivery")?;
        }
        for claim in [1, 2] {
            let won = |op: &usize| {
                self.commands[*op].action == Intent::PickupAt(claim)
                    && done[*op].as_deref() == Some("Ok(Progress)")
            };
            let winners = (0..self.ops.len()).filter(won).count();
            ensure(winners <= 1, "two actors hold one claim")?;
        }
        self.keep(&trip.print, done, game);
        Ok(())
    }

    fn ending(&self, trip: &Trip, _: &Outcomes) -> Result<String, String> {
        Ok(match trip.repair {
            Repair::Seeking => "unclaimed".into(),
            Repair::Carrying { carrier, .. } => format!("carried by {carrier:?}"),
            Repair::Open(Receipt { carrier, maker, .. }) => {
                format!("delivered by {carrier:?}, seal {maker:?}")
            }
        })
    }
}

#[test]
fn a_crate_has_one_carrier() {
    let endings = ["carried by A", "carried by B", "unclaimed"];
    check("claim", &Valley::claim(), BUDGET, 2_230, &endings);
}

#[test]
fn a_released_crate_is_credited_once_or_claimed_again() {
    let endings = ["carried by B", "delivered by A, seal Some(B)", "unclaimed"];
    check("handoff", &Valley::handoff(), BUDGET, 1_918, &endings);
}

#[test]
fn a_forgotten_reply_is_reported_as_a_changed_receipt() {
    let mut world = Valley::town();
    world.forgets_replies = true;
    let budget = Budget {
        duplicates: 0,
        ..BUDGET
    };
    let expected = "[Deliver(A.cache), Crash, Retry(A.cache), Deliver(A.cache)]: \
                    retry changed the receipt: Ok(Progress) then \
                    Err(\"Unavailable here. Read the board for your next step.\")";
    counterexample(&world, budget, 4, expected);
}

// --------------------------------------------------------------- Atlas

/// A race for one river seal through the zone's frame, where both commands can
/// share a tick. Every frame starts from the saved bytes.
struct Road {
    start: Vec<u8>,
    ops: Vec<Op>,
    commands: Vec<Command>,
    /// Fault: a tick that repeats an operation also advances the world once more.
    /// The expedition itself does not change.
    drifts: bool,
}

/// B's operation in [`Road`].
const TAKE: usize = 2;

/// A server started from this atlas save.
fn load(bytes: &[u8]) -> Atlas {
    Atlas::restore(source, bytes).unwrap()
}

fn region_intent(command: Command) -> RegionIntent {
    RegionIntent::Expedition {
        id: command.id,
        action: command.action,
    }
}

impl Road {
    /// A holds the only seal and offers it. B still holds its own ingredients.
    const SETUP: [(Actor, u64, Intent); 6] = [
        (A, 1, Intent::Join),
        (B, 1, Intent::Join),
        (A, 2, Intent::Cache),
        (B, 2, Intent::Cache),
        (A, 3, Intent::Craft),
        (A, 4, Intent::Offer),
    ];

    /// A withdraws the offer and makes it again while B takes the seal.
    fn new() -> Self {
        use Intent::*;
        let mut atlas = hamlet(2);
        for (actor, id, action) in Self::SETUP {
            let mut inputs = [RegionIntent::Move([0; 3]); 2];
            inputs[actor as usize] = region_intent(Command { actor, id, action });
            let mut reply = None;
            let keep = |_, outcome| reply = Some(outcome);
            atlas.step_with_replies(&inputs, keep).unwrap();
            assert_eq!(reply, Some(Ok(Effect::Progress)), "{action:?}");
        }
        let (ops, commands) = commands(&[
            (A, "cancel", Cancel),
            (A, "offer", Offer),
            (B, "take", Take),
        ]);
        Self {
            start: atlas.save().unwrap(),
            ops,
            commands,
            drifts: false,
        }
    }

    fn view(atlas: &Atlas) -> (BridgeState, [Option<ExpeditionPack>; 2], usize) {
        let packs = [0, 1].map(|slot| atlas.expedition_pack(slot));
        (atlas.bridge(), packs, atlas.expedition_revision())
    }
}

impl Authority for Road {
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
        true
    }

    fn frame(
        &self,
        bytes: &Vec<u8>,
        done: &Outcomes,
        ops: &[usize],
    ) -> Result<Frame<Vec<u8>>, String> {
        let mut atlas = load(bytes);
        let mut inputs = [RegionIntent::Move([0; 3]); 2];
        // The same tick with every repeated command left out.
        let mut control = inputs;
        for &op in ops {
            let (slot, intent) = (self.ops[op].actor, region_intent(self.commands[op]));
            inputs[slot] = intent;
            if done[op].is_none() {
                control[slot] = intent;
            }
        }
        let mut seats: [Option<Outcome>; 2] = [None; 2];
        atlas.step_with_replies(&inputs, |slot, outcome| seats[slot] = Some(outcome))?;
        let (mut outcomes, mut replies) = (done.clone(), Vec::new());
        for &op in ops {
            let outcome = seats[self.ops[op].actor].ok_or("no reply for a seated command")?;
            let reply = format!("{outcome:?}");
            outcomes[op].get_or_insert_with(|| reply.clone());
            replies.push(reply);
        }
        if self.drifts && inputs != control {
            atlas.step(&[RegionIntent::Move([0; 3]); 2])?;
        }
        let mut node = atlas.save().map_err(|e| e.to_string())?;
        if inputs != control {
            let mut idle = load(bytes);
            idle.step(&control)?;
            let same = idle.save().map_err(|e| e.to_string())? == node;
            ensure(same, "a repeated command changed the saved world")?;
        }
        // World time also passes in a frame of duplicates. Drop that tick, now
        // that the save is known to differ from `bytes` by an idle tick only.
        if ops.iter().all(|&op| done[op].is_some()) {
            node.clone_from(bytes);
        }
        Ok(Frame {
            node,
            replies,
            outcomes,
        })
    }

    fn audit(&self, bytes: &Vec<u8>, done: &Outcomes) -> Result<(), String> {
        let atlas = load(bytes);
        ensure(atlas.save().unwrap() == *bytes, "restore changed the save")?;
        let (bridge, packs, revision) = Self::view(&atlas);
        let turns = Self::SETUP.len() + done.iter().flatten().count();
        ensure(revision == turns, "not one journal turn per operation")?;
        let [a, b] = packs.map(Option::unwrap);
        let taken = done[TAKE].as_deref() == Some("Ok(Progress)");
        let seals = if taken {
            (None, Some(A))
        } else {
            (Some(A), None)
        };
        ensure(
            (a.seal, b.seal) == seals,
            "the seal disagrees with the receipt",
        )?;
        ensure(!(taken && a.offering), "an offer without a seal")?;
        let kept = (a.ingredients, b.ingredients) == (false, true);
        ensure(kept, "ingredients were lost or created")?;
        ensure(
            bridge.repair == Repair::Seeking,
            "a seal trade moved the crate",
        )
    }

    fn ending(&self, bytes: &Vec<u8>, _: &Outcomes) -> Result<String, String> {
        let (_, [a, b], _) = Self::view(&load(bytes));
        let offered = a.unwrap().offering;
        let holder = if b.unwrap().seal.is_some() { B } else { A };
        Ok(format!("held by {holder:?}, offered {offered}"))
    }
}

#[test]
fn an_atlas_restart_keeps_every_expedition_receipt() {
    let endings = [
        "held by A, offered false",
        "held by A, offered true",
        "held by B, offered false",
    ];
    check("atlas seal", &Road::new(), BUDGET, 4_546, &endings);
}

#[test]
fn an_atlas_change_outside_the_expedition_is_reported() {
    let mut world = Road::new();
    world.drifts = true;
    let budget = Budget {
        duplicates: 0,
        ..BUDGET
    };
    let expected = "[Deliver(A.cancel), Crash, Retry(A.cancel), Deliver(A.cancel)]: \
                    a repeated command changed the saved world";
    counterexample(&world, budget, 4, expected);
}

// --------------------------------------------------------------- Store

/// The delivery store, on a real file. The durable state is its bytes.
struct Ledger {
    dir: PathBuf,
    ops: Vec<Op>,
    packets: Vec<Delivery>,
    /// Fault: a retry is committed again under a new operation and crate, and
    /// answered with the receipt that the client expects.
    reapplies: bool,
}

/// A receipt that the production game issued.
fn approved(carrier: Actor, maker: Option<Actor>) -> Receipt {
    use Intent::*;
    let mut route = vec![(carrier, Join)];
    if let Some(maker) = maker {
        route.extend([(maker, Join), (maker, Cache), (maker, Craft)]);
        route.extend([(maker, Offer), (carrier, Take), (carrier, Ford)]);
        route.extend([(carrier, Wait(90)), (carrier, Wade)]);
    } else {
        route.push((carrier, Ridge));
    }
    route.extend([(carrier, Pickup), (carrier, Home)]);
    let mut game = Game::new().unwrap();
    for (id, (actor, action)) in (1..).zip(route) {
        let outcome = game.submit(Command { actor, id, action });
        assert_eq!(outcome, Ok(Effect::Progress));
    }
    let deliver = Command {
        actor: carrier,
        id: FIRST_ID,
        action: Deliver,
    };
    match game.submit(deliver) {
        Ok(Effect::Repaired(receipt)) => receipt,
        other => panic!("{other:?}"),
    }
}

impl Ledger {
    /// Both actors deliver crate 17, and A also delivers crate 18. A's first
    /// crate carries B's seal.
    fn new(name: &str, reapplies: bool) -> Self {
        let dir = std::env::temp_dir().join(format!("elnath-race-{}-{name}", process::id()));
        fs::create_dir(&dir).unwrap();
        let (ops, commands) = commands(&[
            (A, "crate17", Intent::Deliver),
            (A, "crate18", Intent::Deliver),
            (B, "crate17", Intent::Deliver),
        ]);
        let receipts = [approved(A, Some(B)), approved(A, None), approved(B, None)];
        let packets = (commands.into_iter().zip(receipts).zip([17, 18, 17]))
            .map(|((command, receipt), crate_id)| Delivery {
                command,
                crate_id,
                receipt,
            })
            .collect();
        Self {
            dir,
            ops,
            packets,
            reapplies,
        }
    }

    fn file(&self) -> PathBuf {
        self.dir.join("world")
    }

    /// Restart: put these bytes on disk and open them.
    fn open(&self, bytes: &[u8]) -> FileTransactionalStore {
        if bytes.is_empty() {
            let _ = fs::remove_file(self.file());
        } else {
            fs::write(self.file(), bytes).unwrap();
        }
        FileTransactionalStore::open(self.file()).unwrap()
    }
}

impl Drop for Ledger {
    fn drop(&mut self) {
        let _ = fs::remove_file(self.file());
        let _ = fs::remove_file(self.file().with_extension("lock"));
        let _ = fs::remove_dir(&self.dir);
    }
}

impl Authority for Ledger {
    type Node = Vec<u8>;

    fn identity(&self) -> Identity {
        Identity::Operation
    }
    fn ops(&self) -> &[Op] {
        &self.ops
    }
    fn start(&self) -> Vec<u8> {
        Vec::new()
    }

    fn frame(
        &self,
        bytes: &Vec<u8>,
        done: &Outcomes,
        ops: &[usize],
    ) -> Result<Frame<Vec<u8>>, String> {
        let store = self.open(bytes);
        let (mut outcomes, mut replies) = (done.clone(), Vec::new());
        for &op in ops {
            let mut packet = self.packets[op];
            if self.reapplies && done[op].is_some() {
                packet.command.id += 100;
                packet.crate_id += 100;
            }
            let reply = match store.commit(packet) {
                Ok(receipt) => format!("{receipt:?}"),
                Err(StoreError::CrateAlreadyConsumed) => "crate already consumed".into(),
                Err(other) => return Err(format!("{other:?}")),
            };
            outcomes[op].get_or_insert_with(|| reply.clone());
            replies.push(reply);
        }
        Ok(Frame {
            node: fs::read(self.file()).map_err(|e| e.to_string())?,
            replies,
            outcomes,
        })
    }

    fn audit(&self, bytes: &Vec<u8>, done: &Outcomes) -> Result<(), String> {
        let snapshot = self.open(bytes).snapshot().unwrap();
        // The balances that the replies promised, and nothing else.
        let mut credits = BTreeMap::new();
        let mut crates = BTreeMap::new();
        for (packet, reply) in self.packets.iter().zip(done) {
            if reply.as_ref() != Some(&format!("{:?}", packet.receipt)) {
                continue;
            }
            let Receipt { carrier, maker, .. } = packet.receipt;
            for actor in [Some(carrier), maker].into_iter().flatten() {
                *credits.entry(actor).or_insert(0) += 1;
            }
            let reused = crates.insert(packet.crate_id, packet.receipt).is_some();
            ensure(!reused, "two receipts for one crate")?;
        }
        let paid = snapshot.actor_credits == credits;
        ensure(paid, "credits differ from the receipts")?;
        let consumed = snapshot.consumed_crates.keys().eq(crates.keys())
            && snapshot.operations.len() == crates.len();
        ensure(consumed, "crates differ from the receipts")?;
        for (id, receipt) in crates {
            let open = snapshot.bridges.get(&id) == Some(&Repair::Open(receipt));
            ensure(open, "a bridge differs from its receipt")?;
        }
        let mut balance = BTreeMap::new();
        for posting in &snapshot.postings {
            *balance.entry(posting.tx_id).or_insert(0) += posting.amount;
        }
        ensure(balance.values().all(|&sum| sum == 0), "unbalanced postings")?;
        for actor in ACTORS {
            let account = Account::Contributor(actor);
            let posted = snapshot.postings.iter().filter(|p| p.account == account);
            let credit = credits.get(&actor).copied().unwrap_or(0);
            let posted: i64 = posted.map(|p| p.amount).sum();
            ensure(posted == credit as i64, "postings differ from the credits")?;
        }
        Ok(())
    }

    fn ending(&self, bytes: &Vec<u8>, _: &Outcomes) -> Result<String, String> {
        let snapshot = self.open(bytes).snapshot().unwrap();
        let owner = |id| match snapshot.bridges.get(&id) {
            Some(Repair::Open(receipt)) => format!("{:?}", receipt.carrier),
            other => format!("{other:?}"),
        };
        Ok(format!("17 {}, 18 {}", owner(17), owner(18)))
    }
}

#[test]
fn a_stored_delivery_pays_once_across_crashes() {
    let endings = ["17 A, 18 A", "17 B, 18 A"];
    check(
        "store",
        &Ledger::new("clean", false),
        BUDGET,
        2_378,
        &endings,
    );
}

#[test]
fn a_double_credit_behind_a_correct_receipt_is_reported() {
    let budget = Budget {
        duplicates: 0,
        ..BUDGET
    };
    let expected = "[Deliver(A.crate17), Crash, Retry(A.crate17), Deliver(A.crate17)]: \
                    credits differ from the receipts";
    counterexample(&Ledger::new("fault", true), budget, 4, expected);
}

// ------------------------------------------------------------- Village

/// Region trades. They carry no operation ID and leave no stored reply, so the
/// owner's pack is the only receipt.
#[derive(Clone)]
struct Village {
    start: Vec<u8>,
    packs: [Vec<Item>; 2],
    ops: Vec<Op>,
    intents: Vec<RegionIntent>,
    identity: Identity,
    trade: Trade,
    seats: SavedSeats,
}

/// What a restarted server gets back from `<save>.seats`.
#[derive(Clone, Copy)]
enum SavedSeats {
    /// The numbers saved with the atlas.
    Paired,
    /// Fault: nothing, as before the file existed.
    Missing,
    /// Fault: the newest numbers, whichever atlas they belong to.
    Unpaired,
}

#[derive(Clone, Copy)]
enum Trade {
    Market(ListingId),
    Workshop,
    Commission,
}

/// The potter's resident slot in the hamlet.
const REN: usize = 0;
const CLAY: RegionIntent = RegionIntent::Barter {
    payment: [0, 1],
    wanted: ItemKind::Clay,
};
const POT: RegionIntent = RegionIntent::Craft(ItemKind::Pot);

fn count(items: &[Item], kind: ItemKind) -> usize {
    items.iter().filter(|item| item.kind == kind).count()
}

/// Nobody leaves the hamlet.
fn home(atlas: &Atlas) -> &Simulation {
    atlas.region([0, 0]).unwrap()
}

fn pack(sim: &Simulation, slot: usize) -> &[Item] {
    sim.inventory(slot).unwrap().items()
}

fn duration(sim: &Simulation, slot: usize, intent: RegionIntent) -> u16 {
    let task = match intent {
        RegionIntent::Gather => Task::Gather,
        RegionIntent::Craft(kind) => Task::Craft(kind),
        RegionIntent::Barter { payment, wanted } => Task::Barter { payment, wanted },
        _ => return 1,
    };
    sim.task_ticks(slot, task).unwrap()
}

/// Both actors hold the same task to its end.
fn both(atlas: &mut Atlas, intent: RegionIntent) {
    for _ in 0..duration(home(atlas), 0, intent) {
        atlas.step(&[intent; 2]).unwrap();
    }
}

fn wait_until(atlas: &mut Atlas, ready: impl Fn(&Simulation) -> bool) {
    while !ready(home(atlas)) {
        assert!(atlas.tick() < DAY_SECONDS * u64::from(TICKS_PER_SECOND));
        atlas.step(&[]).unwrap();
    }
}

/// Each village takes about a second to prepare in a debug build, so the tests in
/// one process share it.
impl Village {
    fn new(
        reeds: usize,
        identity: Identity,
        setup: impl FnOnce(&mut Atlas) -> (Trade, Vec<(&'static str, RegionIntent)>),
    ) -> Self {
        let mut atlas = hamlet(2);
        for _ in 0..reeds {
            both(&mut atlas, RegionIntent::Gather);
        }
        let (trade, plan) = setup(&mut atlas);
        let (ops, intents) = [0, 1]
            .into_iter()
            .flat_map(|actor| {
                let plan = plan.iter();
                plan.map(move |&(label, intent)| (Op { actor, label }, intent))
            })
            .unzip();
        Self {
            start: atlas.save().unwrap(),
            packs: [0, 1].map(|slot| pack(home(&atlas), slot).to_vec()),
            ops,
            intents,
            identity,
            trade,
            seats: SavedSeats::Paired,
        }
    }

    /// Both actors want the only listing, and both turn two reeds into clay. The
    /// reeds would also cover a second barter, so a repeat could not hide behind
    /// an empty pack.
    fn market() -> Self {
        static WORLD: LazyLock<Village> = LazyLock::new(Village::build_market);
        WORLD.clone()
    }

    fn build_market() -> Self {
        Self::new(BUY_COST + 2 * BARTER_COST, Identity::Seat, |atlas| {
            wait_until(atlas, |sim| !sim.market().is_empty());
            let listing = ListingId::of(home(atlas).market()[0]).unwrap();
            let buy = RegionIntent::Buy {
                payment: [0, 1, 2],
                listing,
            };
            (Trade::Market(listing), vec![("buy", buy), ("barter", CLAY)])
        })
    }

    /// Each actor barters for clay, then crafts a pot at the same cottage.
    fn workshop() -> Self {
        static WORLD: LazyLock<Village> = LazyLock::new(Village::build_workshop);
        WORLD.clone()
    }

    fn build_workshop() -> Self {
        Self::new(3, Identity::Seat, |_| {
            (Trade::Workshop, vec![("barter", CLAY), ("craft", POT)])
        })
    }

    /// Each actor holds several pots good enough for the potter's one open
    /// order, and gives the first of them.
    fn commission() -> Self {
        static WORLD: LazyLock<Village> = LazyLock::new(Village::build_commission);
        WORLD.clone()
    }

    fn build_commission() -> Self {
        Self::new(0, Identity::Seat, |atlas| {
            let good = |sim: &Simulation, slot| {
                let order = sim.commission(REN).unwrap();
                let pots = pack(sim, slot).iter();
                pots.filter(|&&pot| order.accepts(pot)).count() >= 2
            };
            while !(good(home(atlas), 0) && good(home(atlas), 1)) {
                let pots = pack(home(atlas), 0).len();
                for _ in 0..3 {
                    both(atlas, RegionIntent::Gather);
                }
                let payment = [pots, pots + 1];
                let wanted = ItemKind::Clay;
                both(atlas, RegionIntent::Barter { payment, wanted });
                both(atlas, POT);
            }
            let sim = home(atlas);
            let order = sim.commission(REN).unwrap();
            let slot = pack(sim, 0).iter().position(|&pot| order.accepts(pot));
            let gift = RegionIntent::Gift(sim.residents()[REN].profile.id, slot.unwrap());
            wait_until(atlas, |sim| {
                [0, 1].iter().all(|&s| sim.check(s, gift).is_ok())
            });
            (Trade::Commission, vec![("gift", gift)])
        })
    }

    /// What the owner can tell from the pack alone.
    fn evidence(&self, sim: &Simulation, op: usize) -> Option<String> {
        let slot = self.ops[op].actor;
        let pack = pack(sim, slot);
        let made = count(pack, ItemKind::Pot);
        let seen = match self.intents[op] {
            RegionIntent::Buy { listing, .. } => {
                let bought = |&&item: &&Item| ListingId::of(item) == Some(listing);
                pack.iter().filter(bought).count()
            }
            // The clay is still here, or it is in a pot.
            RegionIntent::Barter { .. } => match self.trade {
                Trade::Workshop => count(pack, ItemKind::Clay) + made,
                _ => count(pack, ItemKind::Clay),
            },
            RegionIntent::Craft(_) => made,
            RegionIntent::Gift(..) => self.packs[slot].len() - pack.len(),
            other => unreachable!("{other:?}"),
        };
        (seen > 0).then(|| format!("x{seen}"))
    }

    /// The potter's memory of gifts and orders, as `(giver, item)`.
    fn gifts(sim: &Simulation) -> [Vec<(usize, Item)>; 2] {
        let (mut given, mut filled) = (Vec::new(), Vec::new());
        for episode in &sim.residents()[REN].routine.episodes {
            match episode.event {
                Event::ReceivedGift { from, item } => given.push((from, item)),
                Event::FilledCommission { from, item } => filled.push((from, item)),
                _ => {}
            }
        }
        [given, filled]
    }

    fn sales(sim: &Simulation, listing: ListingId) -> Vec<(usize, ItemKind)> {
        let episodes = sim.residents().iter().flat_map(|r| &r.routine.episodes);
        episodes
            .filter_map(|episode| match episode.event {
                Event::SoldAtMarket {
                    buyer,
                    item,
                    payment,
                } if ListingId::of(item) == Some(listing) => Some((buyer, payment)),
                _ => None,
            })
            .collect()
    }
}

impl Authority for Village {
    type Node = Vec<u8>;

    fn identity(&self) -> Identity {
        self.identity
    }
    fn ops(&self) -> &[Op] {
        &self.ops
    }
    fn start(&self) -> Vec<u8> {
        self.start.clone()
    }
    fn shares_ticks(&self) -> bool {
        true
    }

    /// Hold each task to its end. As in the zone server, a refused intent idles
    /// its own slot and drops the hold, and the other slot carries on.
    fn frame(
        &self,
        bytes: &Vec<u8>,
        _: &Outcomes,
        ops: &[usize],
    ) -> Result<Frame<Vec<u8>>, String> {
        const IDLE: RegionIntent = RegionIntent::Move([0; 3]);
        let mut atlas = load(bytes);
        let mut holds = [(IDLE, 0); 2];
        for &op in ops {
            let (slot, intent) = (self.ops[op].actor, self.intents[op]);
            holds[slot] = (intent, duration(home(&atlas), slot, intent));
        }
        let mut stepped = false;
        loop {
            let inputs = [0, 1].map(|slot| {
                let (intent, left) = &mut holds[slot];
                if *left == 0 || atlas.check(slot, *intent).is_err() {
                    *left = 0;
                    return IDLE;
                }
                *left -= 1;
                *intent
            });
            if inputs == [IDLE; 2] {
                break;
            }
            atlas.step(&inputs)?;
            stepped = true;
        }
        let outcomes = std::array::from_fn(|op| {
            (op < self.ops.len())
                .then(|| self.evidence(home(&atlas), op))
                .flatten()
        });
        Ok(Frame {
            node: if stepped {
                atlas.save().map_err(|e| e.to_string())?
            } else {
                bytes.clone()
            },
            replies: vec!["seen".into(); ops.len()],
            outcomes,
        })
    }

    fn audit(&self, bytes: &Vec<u8>, _: &Outcomes) -> Result<(), String> {
        let atlas = load(bytes);
        ensure(atlas.save().unwrap() == *bytes, "restore changed the save")?;
        let sim = home(&atlas);
        match self.trade {
            Trade::Market(listing) => {
                let is_piece = |item: &&Item| ListingId::of(**item) == Some(listing);
                let sales = Self::sales(sim, listing);
                let mut copies = sim.market().iter().filter(is_piece).count();
                for (slot, before) in self.packs.iter().enumerate() {
                    let pack = pack(sim, slot);
                    let bought = pack.iter().filter(is_piece).count();
                    let clay = count(pack, ItemKind::Clay);
                    let reeds = count(pack, ItemKind::Reed);
                    let paid = sales.iter().filter(|sale| sale.0 == slot).count();
                    copies += bought;
                    ensure(clay <= 1, "one barter paid out twice")?;
                    ensure(paid == bought, "a sale without its piece")?;
                    ensure(pack.len() == reeds + clay + bought, "an unexplained item")?;
                    let spent = before.len() == reeds + BARTER_COST * clay + BUY_COST * bought;
                    ensure(spent, "materials were lost or created")?;
                }
                ensure(copies == 1, "the listing is not in exactly one place")?;
                ensure(sales.iter().all(|s| s.1 == ItemKind::Reed), "wrong payment")
            }
            Trade::Workshop => {
                for slot in [0, 1] {
                    let pack = pack(sim, slot);
                    let [reeds, clay, pots] = [ItemKind::Reed, ItemKind::Clay, ItemKind::Pot]
                        .map(|kind| count(pack, kind));
                    let whole = [(3, 0, 0), (1, 1, 0), (0, 0, 1)].contains(&(reeds, clay, pots));
                    ensure(whole, "materials were lost or created")?;
                    let own = |item: &Item| {
                        (item.provenance).is_none_or(|made| made.maker_id == Maker::Actor(slot))
                    };
                    ensure(pack.iter().all(own), "a pot with another maker")?;
                    let practice = sim.skills(slot).unwrap().xp(Skill::Pottery);
                    ensure(practice as usize == pots, "practice without a pot")?;
                }
                Ok(())
            }
            Trade::Commission => {
                let [given, filled] = Self::gifts(sim);
                let first = !given.is_empty();
                ensure(
                    filled.len() == usize::from(first),
                    "not one order per first gift",
                )?;
                ensure(
                    sim.commission(REN).is_none() == first,
                    "the order is open and filled",
                )?;
                ensure(
                    filled.iter().all(|fill| given.contains(fill)),
                    "an order filled without its gift",
                )?;
                let known = &sim.residents()[REN].routine.people;
                for (slot, before) in self.packs.iter().enumerate() {
                    let gifts = given.iter().filter(|gift| gift.0 == slot);
                    let kept = pack(sim, slot).iter().copied();
                    let mut after: Vec<_> = kept.chain(gifts.clone().map(|g| g.1)).collect();
                    after.sort_by_key(|item| item.provenance.unwrap().tick_crafted);
                    ensure(after == *before, "a pot was lost or copied")?;
                    let credit = known.get(&slot).map_or(0, |person| person.gifts);
                    ensure(credit as usize == gifts.count(), "credit without a gift")?;
                }
                Ok(())
            }
        }
    }

    fn ending(&self, bytes: &Vec<u8>, _: &Outcomes) -> Result<String, String> {
        let atlas = load(bytes);
        let sim = home(&atlas);
        let packs = [0, 1].map(|slot| {
            let kinds: Vec<_> = (pack(sim, slot).iter())
                .map(|item| format!("{:?}", item.kind))
                .collect();
            kinds.join(" ")
        });
        Ok(match self.trade {
            Trade::Market(listing) => {
                let sale = match Self::sales(sim, listing).first() {
                    Some(&(buyer, _)) => format!("sold to {:?}", ACTORS[buyer]),
                    None => "unsold".into(),
                };
                let clay = [0, 1].map(|slot| count(pack(sim, slot), ItemKind::Clay));
                format!("{sale}, clay {clay:?}")
            }
            Trade::Workshop => packs.join(" | "),
            Trade::Commission => {
                let [given, filled] = Self::gifts(sim);
                let givers = |slot| given.iter().filter(|gift| gift.0 == slot).count();
                ensure([0, 1].map(givers) == [1, 1], "a gift was lost")?;
                format!("{} gifts, filled by {:?}", given.len(), ACTORS[filled[0].0])
            }
        })
    }

    fn restored_seats(&self, saved: [u8; 2], newest: [u8; 2]) -> [u8; 2] {
        match self.seats {
            SavedSeats::Paired => saved,
            SavedSeats::Missing => [0; 2],
            SavedSeats::Unpaired => newest,
        }
    }
}

#[test]
fn a_listing_sells_once_and_every_material_is_accounted_for() {
    // A barter that overtakes its buy makes the seat drop the buy, and the other
    // way round after a reconnect. With one disconnect, only one of two dropped
    // actions can be sent again.
    let endings = [
        "sold to A, clay [0, 1]",
        "sold to A, clay [1, 0]",
        "sold to A, clay [1, 1]",
        "sold to B, clay [0, 1]",
        "sold to B, clay [1, 0]",
        "sold to B, clay [1, 1]",
        "unsold, clay [1, 1]",
    ];
    check("market", &Village::market(), BUDGET, 17_547, &endings);
}

#[test]
fn a_craft_uses_its_own_materials_once() {
    // A craft that overtakes its barter is refused, and the seat drops the barter.
    // Clay without a pot needs a reconnect to send that barter again, so with one
    // disconnect both actors cannot end that way.
    let endings = [
        "Pot | Pot",
        "Pot | Reed Clay",
        "Pot | Reed Reed Reed",
        "Reed Clay | Pot",
        "Reed Clay | Reed Reed Reed",
        "Reed Reed Reed | Pot",
        "Reed Reed Reed | Reed Clay",
        "Reed Reed Reed | Reed Reed Reed",
    ];
    check("workshop", &Village::workshop(), BUDGET, 17_093, &endings);
}

#[test]
fn a_commission_is_filled_once_and_a_resent_gift_gives_once() {
    let mut world = Village::commission();
    let endings = ["2 gifts, filled by A", "2 gifts, filled by B"];
    check("commission", &world, BUDGET, 237, &endings);

    // A client that repeats its gift under the old number without reading its
    // pack. The seat keeps that number across the disconnect, so the gift runs
    // once whether or not the first copy arrived.
    world.identity = Identity::SeatResend;
    check("commission resend", &world, BUDGET, 372, &endings);
}

#[test]
fn a_gift_submitted_again_under_a_new_number_gives_twice() {
    // Production behaviour, not an injected fault. A new number is a new action,
    // so a client must resend or read its pack instead of submitting again.
    let mut world = Village::commission();
    world.identity = Identity::SeatBlind;
    let budget = Budget {
        duplicates: 0,
        ..BUDGET
    };
    let expected = "[Deliver(A.gift), Disconnect(A), Retry(A.gift), Deliver(A.gift)]: \
                    one submission applied twice";
    counterexample(&world, budget, 4, expected);
}

/// A client that repeats its gift under the old number after every restart.
fn resent_gifts() -> Village {
    Village {
        identity: Identity::SeatResend,
        ..Village::commission()
    }
}

const FILLED: [&str; 2] = ["2 gifts, filled by A", "2 gifts, filled by B"];

#[test]
fn a_saved_gift_resent_after_a_server_restart_gives_nothing_more() {
    // Every restart begins from a save that holds each gift given so far.
    let budget = Budget {
        duplicates: 1,
        checkpoints: 0,
        saves_on_exit: true,
        ..RESTART
    };
    let found = check("saved gift", &resent_gifts(), budget, 413, &FILLED);
    assert_eq!((found.kept, found.rolled_back), (64, 0));
}

#[test]
fn an_unsaved_gift_resent_after_a_server_crash_is_given_once() {
    // No checkpoint, so every restart undoes each gift given so far.
    let budget = Budget {
        duplicates: 1,
        checkpoints: 0,
        ..RESTART
    };
    let found = check("unsaved gift", &resent_gifts(), budget, 179, &FILLED);
    assert_eq!((found.kept, found.rolled_back), (0, 64));
}

#[test]
fn a_commission_is_filled_once_across_disconnects_and_server_restarts() {
    // Checkpoints fall anywhere, so one restart can keep A's gift and undo B's.
    let budget = Budget {
        crashes: 1,
        duplicates: 1,
        restarts: 2,
        checkpoints: 2,
        ..RESTART
    };
    let mut world = resent_gifts();
    let found = check("resend, two restarts", &world, budget, 3_647, &FILLED);
    assert_eq!((found.kept, found.rolled_back), (2_067, 1_185));

    // A client that reads its pack and submits again under a fresh number.
    world.identity = Identity::Seat;
    let found = check("fresh number, two restarts", &world, budget, 2_401, &FILLED);
    assert_eq!((found.kept, found.rolled_back), (1_304, 796));
}

#[test]
fn a_listing_sells_once_across_a_server_restart() {
    // Unlike one disconnect, a restart frees the dropped actions of both actors, so
    // both can lose the barter that their buy overtakes.
    let endings = [
        "sold to A, clay [0, 0]",
        "sold to A, clay [0, 1]",
        "sold to A, clay [1, 0]",
        "sold to A, clay [1, 1]",
        "sold to B, clay [0, 0]",
        "sold to B, clay [0, 1]",
        "sold to B, clay [1, 0]",
        "sold to B, clay [1, 1]",
        "unsold, clay [1, 1]",
    ];
    let world = Village::market();
    let found = check("market restart", &world, RESTART, 7_321, &endings);
    assert_eq!((found.kept, found.rolled_back), (940, 916));
}

#[test]
fn a_craft_uses_its_own_materials_once_across_a_server_restart() {
    // Both can end with unused clay, because a restart frees both barters.
    let endings = [
        "Pot | Pot",
        "Pot | Reed Clay",
        "Pot | Reed Reed Reed",
        "Reed Clay | Pot",
        "Reed Clay | Reed Clay",
        "Reed Clay | Reed Reed Reed",
        "Reed Reed Reed | Pot",
        "Reed Reed Reed | Reed Clay",
        "Reed Reed Reed | Reed Reed Reed",
    ];
    let world = Village::workshop();
    let found = check("workshop restart", &world, RESTART, 9_649, &endings);
    assert_eq!((found.kept, found.rolled_back), (868, 868));
}

#[test]
fn a_restart_without_the_seat_file_gives_a_saved_gift_twice() {
    let world = Village {
        seats: SavedSeats::Missing,
        ..resent_gifts()
    };
    let expected = "[Deliver(A.gift), Checkpoint, ServerRestart, Reconnect(A), \
                    Retry(A.gift), Deliver(A.gift)]: one submission applied twice";
    counterexample(&world, RESTART, 6, expected);
}

#[test]
fn a_restart_with_numbers_newer_than_the_atlas_loses_a_gift() {
    let world = Village {
        seats: SavedSeats::Unpaired,
        ..resent_gifts()
    };
    let expected = "[Together(A.gift, B.gift), ServerRestart, \
                    Reconnect(A), Retry(A.gift), Deliver(A.gift), \
                    Reconnect(B), Retry(B.gift), Deliver(B.gift)]: a gift was lost";
    counterexample(&world, RESTART, 8, expected);
}
