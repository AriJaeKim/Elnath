//! Village stalls on three seeds over 30, 90 and 365 days, with and without a
//! regular customer. Only the hours between visits are compressed.
use crate::{
    BUY_COST, DAY_SECONDS, Goal, ItemKind, ListingId, MARKET_CAPACITY,
    RegionIntent::{Buy, Gather},
    SLOTS_PER_KIND, Simulation, Skill, TICKS_PER_SECOND, WorldBundle,
};
use elnath_core::RegionId;

const DAY_TICKS: u64 = DAY_SECONDS * TICKS_PER_SECOND as u64;
const DAYS: u64 = 30;
const VISITS_PER_DAY: u64 = 2;
/// Supplies used over the same month when practice spent one per session, on
/// seeds 7, 42 and 99.
const USED_BEFORE: [(u64, u64); 3] = [(7, 1_183), (42, 4_227), (99, 2_534)];
/// Makers of one trade stay this close in lifetime output.
const FAIR_SPREAD: u32 = 2;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct Ledger {
    /// Work sessions that began with supplies. Those that made nothing were
    /// practice.
    sessions: u64,
    /// Pieces made, and so supplies used.
    made: u64,
    sold: u64,
    listed: u64,
}

impl Ledger {
    fn discarded(self) -> u64 {
        self.made - self.sold - self.listed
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
    // Every supply gathered or paid in is in store or went into one piece.
    let made = sum(|r| r.routine.goods_made);
    assert_eq!(
        sum(|r| r.routine.completed[Goal::Gather as usize]) + BUY_COST as u64 * sold,
        made + sum(|r| u32::from(r.routine.supplies))
    );
    Ledger {
        sessions,
        made,
        sold,
        listed: stock.len() as u64,
    }
}

/// Every maker has listed something, and no trade has a favourite.
fn check_fair(sim: &Simulation, context: &str) {
    for trade in [Skill::Pottery, Skill::Smithing] {
        let shops = sim.residents().iter().zip(&sim.places);
        let output: Vec<u32> = shops
            .filter(|(_, places)| places.trade == trade)
            .map(|(maker, _)| maker.routine.goods_made)
            .collect();
        println!("{context} {trade:?} {output:?}");
        let (Some(&least), Some(&most)) = (output.iter().min(), output.iter().max()) else {
            continue;
        };
        assert!(least > 0, "{context} {trade:?} {output:?}");
        assert!(
            most - least <= FAIR_SPREAD,
            "{context} {trade:?} {output:?}"
        );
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
    check_fair(&sim, "a month with a customer");
    (audit(&sim, sold), digests)
}

fn a_month_discards_far_less_and_replays_exactly(seed: u64) {
    let bundle = village(seed);
    let (ledger, digests) = month(&bundle, |_| false);
    println!("seed {seed}: {ledger:?}, discarded {}", ledger.discarded());
    assert!(ledger.sold >= VISITS_PER_DAY * (DAYS - 2), "{ledger:?}");
    assert!(ledger.discarded() * 100 <= ledger.made * 40, "{ledger:?}");
    // Most sessions are practice, and practice is free.
    assert!(ledger.sessions > 2 * ledger.made, "{ledger:?}");
    let (_, before) = USED_BEFORE.into_iter().find(|&(s, _)| s == seed).unwrap();
    assert!(ledger.made * 10 <= before, "{ledger:?}, before {before}");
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

/// Without sales only the shelf life opens slots, so turns are scarcest here.
/// All 29 makers on the three seeds list something in the first month.
#[test]
fn every_maker_gets_a_turn_within_a_month_and_all_year() {
    let makers = std::thread::scope(|scope| {
        let villages = [7, 42, 99].map(|seed| {
            scope.spawn(move || {
                let mut sim = Simulation::new(&village(seed), 0).unwrap();
                for day in [30, 90, 365] {
                    sim.fast_forward(day * DAY_TICKS);
                    check_fair(&sim, &format!("seed {seed} day {day}"));
                    audit(&sim, 0);
                }
                sim.residents().len()
            })
        });
        villages.map(|village| village.join().unwrap())
    });
    assert_eq!(makers, [4, 16, 9]);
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
    let gathered = |sim: &Simulation| sim.residents()[0].routine.completed[Goal::Gather as usize];
    let (store, fetched) = (sim.residents()[0].routine.supplies, gathered(&sim));

    // Full of fresh pieces: the potter practises, and neither supplies nor
    // pieces are used up.
    let fresh = oldest + crate::SHELF_LIFE_DAYS * DAY_TICKS - 1;
    sim.fast_forward(fresh);
    assert_eq!(sim.market(), stock);
    let potter = &sim.residents()[0];
    assert_eq!(potter.routine.goods_made, made);
    assert!(potter.skills().xp(Skill::Pottery) > trained);
    let brought = gathered(&sim) - fetched;
    assert!(brought > 0);
    assert_eq!(
        u32::from(potter.routine.supplies),
        u32::from(store) + brought
    );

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
