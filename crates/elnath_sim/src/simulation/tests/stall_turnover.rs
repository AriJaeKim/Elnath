//! A month of village stalls on three seeds, with one regular customer.
//! Only the hours between visits are compressed.
use crate::{
    BUY_COST, DAY_SECONDS, Goal, ItemKind, ListingId, MARKET_CAPACITY,
    RegionIntent::{Buy, Gather},
    SLOTS_PER_KIND, Simulation, Skill, TICKS_PER_SECOND, WorldBundle,
};
use elnath_core::RegionId;

const DAY_TICKS: u64 = DAY_SECONDS * TICKS_PER_SECOND as u64;
const DAYS: u64 = 30;
const VISITS_PER_DAY: u64 = 2;
/// The stall held this many pieces of any kind before the rebalance, and every
/// work session with supplies pushed one more onto it.
const OLD_CAPACITY: u64 = 8;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct Ledger {
    /// Work sessions that began with supplies.
    sessions: u64,
    made: u64,
    sold: u64,
    listed: u64,
}

impl Ledger {
    fn discarded(self) -> u64 {
        self.made - self.sold - self.listed
    }

    /// What the old stall would have pushed off over these sessions and sales.
    /// The old rule itself discarded 986, 4,065 and 2,371 pieces on seeds 7, 42
    /// and 99. This is slightly more, because each sale now brings two more
    /// supplies to work with.
    fn discarded_before(self) -> u64 {
        self.sessions - self.sold - OLD_CAPACITY
    }
}

fn village(seed: u64) -> WorldBundle {
    elnath_worldgen::generate(RegionId { seed, x: 0, z: 0 }).unwrap()
}

fn audit(sim: &Simulation, sold: u64) -> Ledger {
    let stock = sim.market();
    assert!(stock.len() <= MARKET_CAPACITY);
    for kind in [ItemKind::Pot, ItemKind::Blade] {
        assert!(stock.iter().filter(|item| item.kind == kind).count() <= SLOTS_PER_KIND);
    }
    let sum = |count: fn(&crate::Resident) -> u32| {
        sim.residents().iter().map(|r| u64::from(count(r))).sum()
    };
    let sessions = sum(|r| r.skills().xp(Skill::Pottery) + r.skills().xp(Skill::Smithing));
    // Every supply gathered or paid in is in store or went into one session.
    assert_eq!(
        sum(|r| r.routine.completed[Goal::Gather as usize]) + BUY_COST as u64 * sold,
        sessions + sum(|r| u32::from(r.routine.supplies))
    );
    Ledger {
        sessions,
        made: sum(|r| r.routine.goods_made),
        sold,
        listed: stock.len() as u64,
    }
}

/// Every day the customer gathers a payment and buys the newest piece, twice.
/// `restart` days end with a save and a restore.
fn month(bundle: &WorldBundle, restart: impl Fn(u64) -> bool) -> (Ledger, Vec<String>) {
    let mut sim = Simulation::new(bundle, 1).unwrap();
    let mut sold = 0;
    let mut digests = Vec::new();
    for day in 1..=DAYS {
        for visit in 1..=VISITS_PER_DAY {
            for _ in 0..BUY_COST as u32 * TICKS_PER_SECOND {
                sim.step(&[Gather]).unwrap();
            }
            if let Some(&newest) = sim.market().last() {
                let buy = Buy {
                    payment: [0, 1, 2],
                    listing: ListingId::of(newest).unwrap(),
                };
                sim.step(&[buy]).unwrap();
                sold += 1;
            }
            // The customer leaves with the piece, or drops what they gathered.
            while sim.state.crafters[0].give(0).is_some() {}
            sim.fast_forward((day - 1) * DAY_TICKS + visit * DAY_TICKS / VISITS_PER_DAY);
        }
        audit(&sim, sold);
        if restart(day) {
            let bytes = sim.save().unwrap();
            sim = Simulation::restore(bundle, &bytes).unwrap();
            assert_eq!(sim.save().unwrap(), bytes);
        }
        digests.push(sim.digest().unwrap());
    }
    // Residents still gather and work with a full stall.
    for resident in sim.residents() {
        for goal in [Goal::Gather, Goal::Work] {
            assert!(resident.routine.completed[goal as usize] >= DAYS as u32 / 2);
        }
    }
    (audit(&sim, sold), digests)
}

fn a_month_discards_far_less_and_replays_exactly(seed: u64) {
    let bundle = village(seed);
    let (ledger, digests) = month(&bundle, |_| false);
    println!(
        "seed {seed}: {ledger:?}, discarded {}, before {}",
        ledger.discarded(),
        ledger.discarded_before()
    );
    assert!(ledger.sold >= VISITS_PER_DAY * (DAYS - 2), "{ledger:?}");
    assert!(ledger.discarded() * 100 <= ledger.made * 40, "{ledger:?}");
    assert!(
        ledger.discarded() * 5 <= ledger.discarded_before(),
        "{ledger:?}"
    );
    // The same month again, then with a restart every few days.
    assert_eq!(month(&bundle, |_| false), (ledger, digests.clone()));
    assert_eq!(month(&bundle, |day| day % 4 == 1), (ledger, digests));
}

// One test per seed, so they run side by side.
#[test]
fn seed_7_month_discards_far_less_and_replays_exactly() {
    a_month_discards_far_less_and_replays_exactly(7);
}

#[test]
fn seed_42_month_discards_far_less_and_replays_exactly() {
    a_month_discards_far_less_and_replays_exactly(42);
}

#[test]
fn seed_99_month_discards_far_less_and_replays_exactly() {
    a_month_discards_far_less_and_replays_exactly(99);
}

/// Eight pieces of one kind is the fullest stall the old rule could save.
#[test]
fn a_stall_saved_at_the_old_limit_loads_and_renews_piece_by_piece() {
    let bundle = super::bundle();
    let mut sim = Simulation::new(&bundle, 0).unwrap();
    let mut day = 0;
    while sim.market().len() < SLOTS_PER_KIND {
        day += 1;
        assert!(day < DAYS, "{} pots", sim.market().len());
        sim.fast_forward(day * DAY_TICKS);
    }
    let bytes = sim.save().unwrap();
    let mut sim = Simulation::restore(&bundle, &bytes).unwrap();
    assert_eq!(sim.save().unwrap(), bytes);
    let stock = sim.market().to_vec();
    let oldest = ListingId::of(stock[0]).unwrap().tick;
    let made = sim.residents()[0].routine.goods_made;
    let trained = sim.residents()[0].skills().xp(Skill::Pottery);

    // Full of fresh pieces: the potter practises and nothing is thrown away.
    let fresh = oldest + crate::SHELF_LIFE_DAYS * DAY_TICKS - 1;
    sim.fast_forward(fresh);
    assert_eq!(sim.market(), stock);
    let potter = &sim.residents()[0];
    assert_eq!(potter.routine.goods_made, made);
    assert!(potter.skills().xp(Skill::Pottery) > trained);

    // Past its shelf life the oldest makes way for exactly one new piece.
    let mut tick = fresh;
    while sim.market() == stock {
        tick += u64::from(TICKS_PER_SECOND);
        assert!(tick < fresh + 2 * DAY_TICKS);
        sim.fast_forward(tick);
    }
    assert_eq!(sim.market()[..SLOTS_PER_KIND - 1], stock[1..]);
    assert_eq!(sim.residents()[0].routine.goods_made, made + 1);
    Simulation::restore(&bundle, &sim.save().unwrap()).unwrap();
}
