//! Village stalls on three seeds over 30, 90 and 365 days, with and without a
//! regular customer. Only the hours between visits are compressed.
use crate::market::SCAN_MAKERS;
use crate::{
    BUY_COST, DAY_TICKS, Goal, ItemKind, ListingId, MARKET_CAPACITY, MAX_RESIDENT_SUPPLIES,
    RegionIntent::{self, Buy, Gather},
    SELLER_NET_RAW, SLOTS_PER_KIND, Simulation, Skill, TICKS_PER_SECOND, WorldBundle,
};
use elnath_core::RegionId;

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
    // Every piece and every stored supply was gathered or paid in. The rest
    // spoiled or did not fit. `every_supply_is_accounted_for` counts those.
    let made = sum(|r| r.routine.goods_made);
    let gathered = sum(|r| r.routine.completed[Goal::Gather as usize]);
    assert!(
        made + sum(|r| u32::from(r.routine.supplies)) <= gathered + SELLER_NET_RAW as u64 * sold
    );
    for resident in sim.residents() {
        assert!(resident.routine.supplies <= MAX_RESIDENT_SUPPLIES);
    }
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
    // Compare the original scan, then restart the ranked run every few days.
    SCAN_MAKERS.set(true);
    assert_eq!(month(&bundle, |_| false), (ledger, digests.clone()));
    SCAN_MAKERS.set(false);
    assert_eq!(month(&bundle, |day| day % 4 == 1), (ledger, digests));
}

/// Where a village's raw supplies went, over all residents.
#[derive(Debug, Default)]
struct Flow {
    gathered: u64,
    paid: u64,
    used: u64,
    spoiled: u64,
    overflow: u64,
}

impl Flow {
    /// Advance and predict every store from what its resident just did.
    fn advance(
        &mut self,
        sim: &mut Simulation,
        seller: Option<usize>,
        run: impl FnOnce(&mut Simulation),
    ) {
        let books = |sim: &Simulation| -> Vec<(u32, u32, u16)> {
            let routines = sim.residents().iter().map(|r| &r.routine);
            routines
                .map(|r| (r.completed[Goal::Gather as usize], r.goods_made, r.supplies))
                .collect()
        };
        let before = books(sim);
        let day = sim.tick() / DAY_TICKS;
        run(sim);
        let midnight = sim.tick() / DAY_TICKS > day;
        for (slot, (old, new)) in before.into_iter().zip(books(sim)).enumerate() {
            let (gathered, used) = (u64::from(new.0 - old.0), u64::from(new.1 - old.1));
            assert!(gathered + used <= 1, "one second finishes one activity");
            let paid = SELLER_NET_RAW as u64 * u64::from(seller == Some(slot));
            let full = u64::from(old.2) + paid + gathered;
            let kept = full.min(MAX_RESIDENT_SUPPLIES.into());
            let spoiled = u64::from(midnight) * ((kept - used) >> 3);
            assert_eq!(u64::from(new.2), kept - used - spoiled, "resident {slot}");
            self.gathered += gathered;
            self.paid += paid;
            self.used += used;
            self.spoiled += spoiled;
            self.overflow += full - kept;
        }
    }
}

/// Follows every store second by second for ten days with a daily customer.
#[test]
fn every_supply_is_accounted_for() {
    let mut sim = Simulation::new(&village(42), 1).unwrap();
    let mut flow = Flow::default();
    // One store starts at the cap, so its surplus shows up as overflow.
    sim.state.residents[0].routine.supplies = MAX_RESIDENT_SUPPLIES;
    let mut sales = 0;
    for day in 1..=10 {
        for _ in 0..BUY_COST as u32 * TICKS_PER_SECOND {
            flow.advance(&mut sim, None, |sim| sim.step(&[Gather]).unwrap());
        }
        if let Some(&newest) = sim.market().last() {
            let listing = ListingId::of(newest).unwrap();
            let seller = sim.slots[&crate::NpcId::Resident(listing.maker)];
            let buy: RegionIntent = Buy {
                payment: [0, 1, 2],
                listing,
            };
            flow.advance(&mut sim, Some(seller), |sim| sim.step(&[buy]).unwrap());
            sales += 1;
        }
        while sim.state.crafters[0].give(0).is_some() {}
        while sim.tick() < day * DAY_TICKS {
            let next = (sim.tick() / 60 + 1) * 60;
            flow.advance(&mut sim, None, |sim| sim.fast_forward(next));
        }
    }
    println!("{sales} sales, {flow:?}");
    let stored: u64 = (sim.residents().iter())
        .map(|r| u64::from(r.routine.supplies))
        .sum();
    assert_eq!(
        u64::from(MAX_RESIDENT_SUPPLIES) + flow.gathered + flow.paid,
        stored + flow.used + flow.spoiled + flow.overflow
    );
    assert!(sales > 5 && flow.spoiled > 0 && flow.overflow > 0);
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
                let bundle = village(seed);
                let mut sim = Simulation::new(&bundle, 0).unwrap();
                let mut scan = Simulation::new(&bundle, 0).unwrap();
                for day in 1..=365 {
                    SCAN_MAKERS.set(true);
                    scan.fast_forward(day * DAY_TICKS);
                    SCAN_MAKERS.set(false);
                    sim.fast_forward(day * DAY_TICKS);
                    // No sales and a multi-day shelf life: every listing appears
                    // in at least one daily snapshot, in stocking order.
                    assert_eq!(sim.market(), scan.market(), "seed {seed} day {day}");
                    if !matches!(day, 30 | 90 | 365) {
                        continue;
                    }
                    for (maker, reference) in sim.residents().iter().zip(scan.residents()) {
                        assert_eq!(maker.routine.supplies, reference.routine.supplies);
                        assert_eq!(maker.routine.goods_made, reference.routine.goods_made);
                    }
                    assert_eq!(sim.digest().unwrap(), scan.digest().unwrap());
                    assert_eq!(sim.save().unwrap(), scan.save().unwrap());
                    // Schema 1 atlas payload, including the cached encoding.
                    assert_eq!(
                        serde_json::to_vec(&sim.encoded_delta().unwrap()).unwrap(),
                        serde_json::to_vec(&scan.delta()).unwrap()
                    );
                    check_fair(&sim, &format!("seed {seed} day {day}"));
                    audit(&sim, 0);
                    let stores = sim.residents().iter().map(|r| r.routine.supplies);
                    println!(
                        "seed {seed} day {day} stores {:?}",
                        stores.collect::<Vec<_>>()
                    );
                }
                sim.residents().len()
            })
        });
        villages.map(|village| village.join().unwrap())
    });
    assert_eq!(makers, [4, 16, 9]);
}

#[test]
fn a_region_checkpoint_over_the_store_cap_loads_at_the_cap() {
    let bundle = super::bundle();
    let mut sim = Simulation::new(&bundle, 0).unwrap();
    let mut stocked = |supplies| {
        for resident in &mut sim.state.residents {
            resident.routine.supplies = supplies;
        }
        sim.save().unwrap()
    };
    let (over, capped) = (stocked(200), stocked(MAX_RESIDENT_SUPPLIES));
    let loaded = Simulation::restore(&bundle, &over).unwrap();
    assert_eq!(loaded.save().unwrap(), capped);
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
    // The store grows by what was brought, less what spoiled overnight.
    assert!(u32::from(potter.routine.supplies) <= u32::from(store) + brought);
    assert!(potter.routine.supplies <= MAX_RESIDENT_SUPPLIES);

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
