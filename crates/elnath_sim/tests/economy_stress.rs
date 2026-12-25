//! Daily trade between three regions over 30, 90 and 365 days, on three seeds.
//!
//! Two makers set out every day from an empty waypost to a kiln or a smithy.
//! They gather, barter, craft, fill orders, buy from the stall, use boosts and
//! give the surplus away. The sim has no coin: raw materials are the money, at
//! two for one in barter and three for a finished piece at the stall. While its
//! stall is full, a workshop practises: it makes nothing and keeps its supplies.
//!
//! A shadow pack predicts every frame, and one ledger per resident is checked
//! against the workshop supplies they keep. The simulation's own seeded
//! `economy_horizons` covers one cottage without markets or borders.
//!
//! Trading is really stepped at 60 Hz. Once both makers are back in the waypost,
//! which has no residents, the rest of the day is skipped by moving the clock in
//! a resealed save. `a_skipped_night_matches_a_stepped_one` holds that to real
//! stepping. The settlements catch up through the ordinary border crossing.
use RegionIntent::*;
use elnath_sim::*;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    time::Instant,
};

const DAY_TICKS: u64 = DAY_SECONDS * TICKS_PER_SECOND as u64;
const SEEDS: [u64; 3] = [7, 42, 99];
const CI_DAYS: [u64; 2] = [30, 90];
const YEAR_DAYS: [u64; 3] = [30, 90, 365];
const MAKERS: usize = 2;
const KINDS: usize = 7;
/// Trips start at most this many ticks after midnight, so they meet varied weather.
const LATEST_START_TICKS: u64 = 7_000;
/// Far longer than any trip, and short enough to end the same day.
const TRIP_LIMIT_TICKS: u64 = 7_000;
/// Prime, so restarts drift through every stage of the work.
const RESTART_TICKS: u64 = 1_999;
/// Supplies the residents used by days 30, 90 and 365 on each seed when practice
/// still spent one per session.
const USED_BEFORE: [[u64; 3]; 3] = [
    [627, 1_945, 7_919],
    [635, 1_979, 8_077],
    [543, 1_672, 6_784],
];
/// Now at most this share of that.
const USED_PERCENT: u64 = 25;
/// At most this share of the pieces made is pushed off unsold.
const EXPIRED_PERCENT: u64 = 45;
/// Any run of this many days must include a commission, a purchase and a barter.
const LIQUID_WINDOW_DAYS: u64 = 7;
/// Daily output of a later window against the one before it, in percent.
const STEADY_PERCENT: [u64; 2] = [70, 130];

const WIDTH_MM: i32 = 3_000;
/// Every resident destination, workshop and the stall are in reach from here.
const HUB: [i32; 2] = [1_700, 1_700];
/// From here the smith is in view at the bench, behind the forge booth.
const ASIDE: [i32; 2] = [2_400, 1_700];
const BOOTH_HALF_MM: i32 = 100;
const WAYPOST: RegionCoord = [0, 0];
const KILN: RegionCoord = [1, 0];
const SMITHY: RegionCoord = [0, -1];
const IDLE: RegionIntent = Move([0; 3]);

type Fallible<T> = Result<T, Box<dyn std::error::Error>>;
/// One resident, by region and slot.
type Shop = (RegionCoord, usize);

/// SplitMix64 finalizer. Characters and schedules depend on nothing else.
fn roll(seed: u64, day: u64, stream: u64) -> u64 {
    let mut z = seed
        .wrapping_add(day.wrapping_mul(0x9E37_79B9_7F4A_7C15))
        .wrapping_add(stream.wrapping_mul(0xD1B5_4A32_D192_ED03));
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// Reeds at the waypost, clay and a potter at the kiln, ore, a smith and a
/// farmer at the smithy. The seed picks each resident's personality.
fn country(id: RegionId) -> Fallible<WorldBundle> {
    use Background::*;
    let booth = |slot: u8, kind, x, background| {
        let lot = LotId { region: id, slot };
        let traits = [
            Personality::Patient,
            Personality::Curious,
            Personality::Cautious,
            Personality::Sociable,
        ];
        let r = roll(id.seed, u64::from(slot), background as u64) as usize;
        Building {
            id: lot,
            base: PositionMm([x, 0, 1_000]),
            kind,
            size_mm: [2 * BOOTH_HALF_MM as u32, 3_000, 2 * BOOTH_HALF_MM as u32],
            layers: Vec::new(),
            resident: elnath_core::Resident {
                npc: Npc {
                    id: NpcId::Resident(lot),
                    personality: traits[r % 4],
                    background,
                    motivation: Motivation::TeachAnApprentice,
                    memories: vec![Memory::Settled(lot)],
                },
                name: format!("Resident {slot}"),
                secondary_trait: traits[(r + 1 + (r >> 8) % 3) % 4],
                history: "Came over the pass.".into(),
                daily_drive: "Keeps the road supplied.".into(),
                home: lot,
                workplace: lot,
            },
        }
    };
    let (ground, buildings) = match [id.x, id.z] {
        WAYPOST => ([255, 0, 0, 0], vec![]),
        KILN => (
            [0, 255, 0, 0],
            vec![booth(0, BuildingKind::Cottage, 800, RiverPotter)],
        ),
        SMITHY => (
            [0, 0, 255, 0],
            vec![
                booth(0, BuildingKind::Forge, 2_050, TravellingSmith),
                booth(1, BuildingKind::Cottage, 800, HillFarmer),
            ],
        ),
        _ => return Err("off the map".into()),
    };
    Ok(WorldBundle::new(Region {
        schema: REGION_SCHEMA,
        generator: REGION_GENERATOR,
        id,
        side: 2,
        spacing_mm: WIDTH_MM as u32,
        water_mm: vec![None; 4],
        heights_mm: vec![0; 4],
        biome_weights: vec![ground; 4],
        scatter: Vec::new(),
        settlement: Settlement {
            centre: PositionMm([HUB[0], 0, HUB[1]]),
            plaza: None,
            roads: Vec::new(),
            buildings,
        },
    })?)
}

/// The atlas save, field for field. A wrong name or order fails its digest.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Save {
    schema: u32,
    seed: u64,
    tick: u64,
    actors: Vec<ActorSave>,
    regions: Vec<(RegionCoord, RegionSave)>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ActorSave {
    region: RegionCoord,
    body: Body,
    crafter: Crafter,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RegionSave {
    region_hash: String,
    tick: u64,
    residents: Vec<ResidentSave>,
    events: LocalEvents,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    market: Vec<Item>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ResidentSave {
    routine: Routine,
    skills: Skills,
    body: Body,
}

impl Save {
    /// The save and its canonical digest.
    fn of(atlas: &Atlas) -> (String, Self) {
        let (hash, save): (String, Self) = serde_json::from_slice(&atlas.save().unwrap()).unwrap();
        assert_eq!(digest(&save).unwrap(), hash, "the mirror drifted");
        (hash, save)
    }

    fn open(&self) -> Atlas {
        let sealed = serde_json::to_vec(&(digest(self).unwrap(), self)).unwrap();
        Atlas::restore(country, &sealed).unwrap()
    }
}

#[derive(Clone, Copy, Debug)]
enum Job {
    Hub,
    To(RegionCoord),
    /// Gather the local material until the pack holds this many items.
    Stock(usize),
    /// Craft this many, gathering or bartering for whatever is missing.
    Make(ItemKind, u8),
    /// Fill this resident's order from the pack, or after one craft for it.
    Serve(usize, bool),
    Buy,
    /// Use every boost in the pack that can start now.
    Dose,
    /// Give this resident finished goods, then raw ones, until this many are left.
    Trim(usize, usize),
}

fn plan(seed: u64, day: u64, maker: usize) -> VecDeque<Job> {
    let r = roll(seed, day, maker as u64 + 1);
    let pick = |n: u64, bit: u32| ((r >> bit) % n) as usize;
    // Each maker keeps to one trade three days in four.
    let trade = if pick(4, 0) == 0 { 1 - maker } else { maker };
    let (at, kind) = [(KILN, ItemKind::Pot), (SMITHY, ItemKind::Blade)][trade];
    let reeds = match pick(24, 4) {
        0 => INVENTORY_SLOTS,
        _ => 2 + pick(3, 10),
    };
    let mut jobs = VecDeque::from([Job::Stock(reeds), Job::To(at), Job::Hub]);
    if pick(7, 12) == 0 {
        jobs.push_back(Job::Make(ItemKind::HerbalTonic, 1));
        jobs.push_back(Job::Make(ItemKind::WayfarerRation, 1));
    }
    jobs.push_back(Job::Dose);
    jobs.push_back(Job::Make(kind, 1));
    // Some days bring no order. A slot past the last resident means none.
    let slot = pick(trade as u64 + 2, 36);
    if slot <= trade {
        jobs.push_back(Job::Serve(slot, false));
    }
    jobs.push_back(Job::Buy);
    jobs.push_back(Job::Trim(pick(trade as u64 + 1, 24), 2 + pick(9, 28)));
    jobs.push_back(Job::To(WAYPOST));
    jobs
}

/// One movement straight toward a point. `None` once there.
fn stride([x, z]: [i32; 2], to: [i32; 2]) -> Option<RegionIntent> {
    let (dx, dz) = (to[0] - x, to[1] - z);
    if dx.abs().max(dz.abs()) <= 8 {
        return None;
    }
    let cap = if dx == 0 || dz == 0 { 75 } else { 53 };
    let [dx, dz] = [dx, dz].map(|v| v.clamp(-cap, cap) as i16);
    Some(Move([dx, 0, dz]))
}

/// Finished goods go first, oldest first.
fn surplus(pack: &[Item]) -> usize {
    let made = pack.iter().position(|item| item.provenance.is_some());
    made.unwrap_or(0)
}

/// The next step toward crafting `kind`. Inputs already held are never paid away,
/// so every barter brings the recipe closer.
fn craft(pack: &[Item], ground: ItemKind, kind: ItemKind, resident: NpcId) -> RegionIntent {
    let mut missing = kind.recipe().unwrap().inputs.to_vec();
    let mut spare = Vec::new();
    for (slot, item) in pack.iter().enumerate() {
        match missing.iter().position(|&input| input == item.kind) {
            Some(found) => drop(missing.remove(found)),
            None if item.provenance.is_none() => spare.push(slot),
            None => {}
        }
    }
    let Some(&wanted) = missing.first() else {
        return Craft(kind);
    };
    let full = pack.len() == INVENTORY_SLOTS;
    spare.retain(|&slot| pack[slot].kind != wanted);
    match spare[..] {
        [a, b, ..] if ground != wanted || full => Barter {
            payment: [a, b],
            wanted,
        },
        _ if full => Gift(resident, surplus(pack)),
        _ => Gather,
    }
}

/// The next intent toward the front job, dropping those that are done.
fn choose(
    sim: &Simulation,
    at: RegionCoord,
    maker: usize,
    jobs: &mut VecDeque<Job>,
) -> RegionIntent {
    let here = sim.actor(maker).unwrap();
    let [x, _, z] = here.0;
    let ground = sim.material(here);
    let pack = sim.inventory(maker).unwrap().items();
    let id = |slot: usize| sim.residents()[slot].profile.id;
    while let Some(&job) = jobs.front() {
        let next = match job {
            Job::Hub => stride([x, z], HUB),
            Job::To(to) if to == at => None,
            Job::To(to) => {
                let push = |axis: usize| ((to[axis] - at[axis]) * 75) as i16;
                Some(Move([push(0), 0, push(1)]))
            }
            Job::Stock(want) => (pack.len() < want).then_some(Gather),
            Job::Make(_, 0) => None,
            Job::Make(kind, _) => Some(craft(pack, ground, kind, id(0))),
            Job::Serve(slot, tried) => sim.commission(slot).and_then(|order| {
                let ready = pack.iter().position(|&item| order.accepts(item));
                match ready {
                    Some(index) => Some(Gift(id(slot), index)),
                    None if tried => None,
                    None => Some(craft(pack, ground, order.kind, id(slot))),
                }
            }),
            Job::Buy => sim.market().last().map(|&newest| {
                let mut raw = (0..pack.len()).filter(|&slot| pack[slot].provenance.is_none());
                let payment = [(); BUY_COST].map(|()| raw.next());
                match payment {
                    [Some(a), Some(b), Some(c)] => Buy {
                        payment: [a, b, c],
                        listing: ListingId::of(newest).unwrap(),
                    },
                    _ if pack.len() == INVENTORY_SLOTS => Gift(id(0), surplus(pack)),
                    _ => Gather,
                }
            }),
            Job::Dose => (0..pack.len())
                .map(UseItem)
                .find(|&dose| sim.check(maker, dose).is_ok()),
            Job::Trim(slot, keep) => (pack.len() > keep).then(|| Gift(id(slot), surplus(pack))),
        };
        match next {
            // A booth hides them, or they walked off. Look from the other spot.
            Some(gift @ Gift(..)) if sim.check(maker, gift).is_err() => {
                let blocked = sim.check(maker, gift) == Err("Out of sight");
                return stride([x, z], if blocked { ASIDE } else { HUB }).unwrap_or(IDLE);
            }
            Some(intent) => return intent,
            None => jobs.pop_front(),
        };
    }
    IDLE
}

type Counts = [u64; KINDS];

/// Where every item in a player's pack came from and went, per [`ItemKind`].
#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct Ledger {
    gathered: Counts,
    crafted: Counts,
    bought: Counts,
    bartered_in: Counts,
    /// Recipe inputs.
    spent: Counts,
    bartered_out: Counts,
    /// Raw materials paid at the stall.
    paid: Counts,
    /// Gifts that filled the day's order, and all others.
    orders: Counts,
    gifts: Counts,
    doses: Counts,
    masterworks: u64,
    legendaries: u64,
}

fn sum(counts: &Counts) -> u64 {
    counts.iter().sum()
}

impl Ledger {
    fn sources(&self) -> [&Counts; 4] {
        [
            &self.gathered,
            &self.crafted,
            &self.bought,
            &self.bartered_in,
        ]
    }

    fn sinks(&self) -> [&Counts; 6] {
        [
            &self.spent,
            &self.bartered_out,
            &self.paid,
            &self.orders,
            &self.gifts,
            &self.doses,
        ]
    }

    fn faucet(&self) -> u64 {
        self.sources().map(sum).iter().sum()
    }

    fn sink(&self) -> u64 {
        self.sinks().map(sum).iter().sum()
    }
}

/// What the residents' own books must show, as this test reckons it.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct Books {
    /// Stall sales and raw gifts in a shortage. Both restock the workshop.
    restocked: BTreeMap<Shop, u64>,
    bought: BTreeMap<RegionCoord, u64>,
    /// Orders filled, by resident and day.
    receipts: BTreeSet<(Shop, u64)>,
    /// Last seen trust, which no action here can lower.
    trust: BTreeMap<(Shop, usize), u32>,
}

/// The state of the whole economy at one horizon. Everything is compared
/// between runs.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Row {
    ledger: Ledger,
    held: usize,
    /// Pots and blades finished by residents, sessions of practice alone, and
    /// pieces still on the stalls. Each piece used one supply, and practice none.
    made: u64,
    practised: u64,
    listed: u64,
    /// Unworked supplies in the residents' stores.
    supplies: Vec<u16>,
    trust: Vec<u32>,
    trust_capped_day: Option<u64>,
    dry_days: [u64; 3],
    crossings: u64,
    stepped: u64,
    fullest: usize,
    digest: String,
}

/// The longest run of whole days without some kind of trade, counted from day 0.
#[derive(Clone, Copy, Default)]
struct DrySpell {
    /// The day after the last trade, or day 0 before any.
    since: u64,
    longest: u64,
}

impl DrySpell {
    fn trade(&mut self, day: u64) {
        self.longest = self.through(day);
        self.since = day + 1;
    }

    /// The longest run among the days before `end`.
    fn through(self, end: u64) -> u64 {
        self.longest.max(end.saturating_sub(self.since))
    }
}

struct World {
    atlas: Atlas,
    jobs: [VecDeque<Job>; MAKERS],
    /// What each maker must be carrying.
    packs: [Vec<Item>; MAKERS],
    ledger: Ledger,
    books: Books,
    /// Per maker: raw gathered, trade practice due, gifts given.
    tally: [[u64; 3]; MAKERS],
    /// Days without an order filled, a purchase and a barter.
    dry: [DrySpell; 3],
    trust_capped_day: Option<u64>,
    crossings: u64,
    stepped: u64,
    fullest: usize,
    /// Drop dormant regions, save and restore every this many ticks.
    restart_every: Option<u64>,
}

impl World {
    fn new(seed: u64, restart_every: Option<u64>) -> Self {
        Self {
            atlas: Atlas::new(seed, MAKERS, country).unwrap(),
            jobs: Default::default(),
            packs: Default::default(),
            ledger: Ledger::default(),
            books: Books::default(),
            tally: Default::default(),
            dry: Default::default(),
            trust_capped_day: None,
            crossings: 0,
            stepped: 0,
            fullest: 0,
            restart_every,
        }
    }

    fn sim(&self, maker: usize) -> (RegionCoord, &Simulation) {
        let (at, _) = self.atlas.whereabouts(maker).unwrap();
        (at, self.atlas.region(at).unwrap())
    }

    /// Predict one frame from the state before it, then step and compare.
    fn step(&mut self, frame: [RegionIntent; MAKERS]) {
        let (tick, day) = (self.atlas.tick(), self.atlas.clock().day);
        let mut sold = Vec::new();
        let mut relief = BTreeMap::<RegionCoord, u16>::new();
        for (maker, &intent) in frame.iter().enumerate() {
            let (at, _) = self.atlas.whereabouts(maker).unwrap();
            let sim = self.atlas.region(at).unwrap();
            let done = |task| {
                let spent = sim.task(maker).filter(|(now, _)| *now == task);
                spent.map_or(0, |(_, ticks)| ticks) + 1 == sim.task_ticks(maker, task).unwrap()
            };
            let (ledger, pack) = (&mut self.ledger, &mut self.packs[maker]);
            let tally = &mut self.tally[maker];
            let mut event = None;
            match intent {
                Gather if done(Task::Gather) => {
                    let ground = sim.material(sim.actor(maker).unwrap());
                    pack.push(Item::raw(ground));
                    ledger.gathered[ground as usize] += 1;
                    tally[0] += 1;
                }
                Craft(kind) if done(Task::Craft(kind)) => {
                    let recipe = kind.recipe().unwrap();
                    for input in recipe.inputs {
                        let oldest = pack.iter().position(|item| item.kind == input);
                        pack.remove(oldest.unwrap());
                        ledger.spent[input as usize] += 1;
                    }
                    ledger.crafted[kind as usize] += 1;
                    tally[1] += 1;
                    // The maker's run is private. Its bounds are checked below.
                    let level = sim.skills(maker).unwrap().level(recipe.skill);
                    pack.push(Item::crafted(kind, Maker::Actor(maker), tick, level, 0));
                    match self.jobs[maker].front_mut() {
                        Some(Job::Make(wanted, left)) if *wanted == kind => *left -= 1,
                        Some(Job::Serve(_, tried)) => *tried = true,
                        _ => {}
                    }
                }
                Barter { payment, wanted } if done(Task::Barter { payment, wanted }) => {
                    let [low, high] = [payment[0].min(payment[1]), payment[0].max(payment[1])];
                    for slot in [high, low] {
                        ledger.bartered_out[pack.remove(slot).kind as usize] += 1;
                    }
                    pack.push(Item::raw(wanted));
                    ledger.bartered_in[wanted as usize] += 1;
                    event = Some(2);
                }
                // The lower slot wins a race. The other keeps their payment.
                Buy { payment, listing } if !sold.contains(&listing) => {
                    sold.push(listing);
                    let mut stall = sim.market().iter();
                    let piece = *stall.find(|&&i| ListingId::of(i) == Some(listing)).unwrap();
                    let mut slots = payment;
                    slots.sort_unstable();
                    for slot in slots.into_iter().rev() {
                        ledger.paid[pack.remove(slot).kind as usize] += 1;
                    }
                    pack.push(piece);
                    ledger.bought[piece.kind as usize] += 1;
                    let seller = sim.slot(NpcId::Resident(listing.maker)).unwrap();
                    *self.books.restocked.entry((at, seller)).or_default() += SELLER_NET_RAW as u64;
                    *self.books.bought.entry(at).or_default() += 1;
                    event = Some(1);
                    self.jobs[maker].pop_front();
                }
                Gift(id, index) => {
                    let item = pack.remove(index);
                    tally[2] += 1;
                    let slot = sim.slot(id).unwrap();
                    let shop = (at, slot);
                    // An earlier gift in this frame may have ended the shortage.
                    let relieved = relief.entry(at).or_default();
                    let shortage = sim.shortage() > *relieved;
                    *relieved += SHORTAGE_GIFT_RELIEF;
                    if shortage && item.provenance.is_none() {
                        *self.books.restocked.entry(shop).or_default() += 1;
                    }
                    let role = sim.residents()[slot].profile.background;
                    if Commission::daily(role, day, shortage).accepts(item)
                        && self.books.receipts.insert((shop, day))
                    {
                        ledger.orders[item.kind as usize] += 1;
                        tally[1] += 1;
                        event = Some(0);
                    } else {
                        ledger.gifts[item.kind as usize] += 1;
                    }
                }
                UseItem(index) => {
                    ledger.doses[pack.remove(index).kind as usize] += 1;
                }
                _ => {}
            }
            if let Some(kind) = event {
                self.dry[kind].trade(day);
            }
        }

        let crossed = self.atlas.step(&frame).unwrap();
        assert!(crossed.iter().all(|crossing| crossing.outcome == Ok(())));
        self.crossings += crossed.len() as u64;
        self.stepped += 1;
        for maker in 0..MAKERS {
            let (at, _) = self.atlas.whereabouts(maker).unwrap();
            let sim = self.atlas.region(at).unwrap();
            let after = sim.inventory(maker).unwrap().items();
            let pack = &mut self.packs[maker];
            // A fresh piece takes its run length from the simulation.
            if let (Some(mine), Some(real)) = (pack.last_mut(), after.last())
                && let (Some(stamp), Some(made)) = (&mut mine.provenance, real.provenance)
                && matches!(frame[maker], Craft(_))
                && stamp.tick_crafted == tick
            {
                stamp.streak = made.streak;
                assert!((1..=MAX_STREAK).contains(&made.streak));
                match made.tier() {
                    QualityTier::Standard => {}
                    QualityTier::Masterwork => self.ledger.masterworks += 1,
                    QualityTier::Legendary => self.ledger.legendaries += 1,
                }
            }
            assert_eq!(after, *pack, "tick {tick} maker {maker} {:?}", frame[maker]);
            assert!(after.len() <= INVENTORY_SLOTS);
            self.fullest = self.fullest.max(after.len());
            if after.len() == INVENTORY_SLOTS {
                assert_eq!(sim.check(maker, Gather), Err("Inventory full"));
            }
        }
        if let Some(every) = self.restart_every
            && self.stepped.is_multiple_of(every)
        {
            self.atlas.unload_dormant();
            self.atlas = Atlas::restore(country, &self.atlas.save().unwrap()).unwrap();
        }
    }

    /// One day's trip for both makers, ending idle in the waypost.
    fn trade(&mut self) {
        let (seed, day) = (self.atlas.seed(), self.atlas.clock().day);
        self.jobs = std::array::from_fn(|maker| plan(seed, day, maker));
        for _ in 0..TRIP_LIMIT_TICKS {
            let mut jobs = std::mem::take(&mut self.jobs);
            let frame = std::array::from_fn(|maker| {
                let (at, sim) = self.sim(maker);
                choose(sim, at, maker, &mut jobs[maker])
            });
            self.jobs = jobs;
            self.step(frame);
            if self.jobs.iter().all(VecDeque::is_empty) {
                assert_eq!(self.atlas.clock().day, day);
                return;
            }
        }
        panic!("seed {seed} day {day} never finished: {:?}", self.jobs);
    }

    /// Hold both ledgers against what the simulation counted for itself.
    fn audit(&mut self, (hash, save): &(String, Save)) -> Row {
        let day = self.atlas.clock().day;
        let packs = || self.packs.iter().flatten();
        for kind in 0..KINDS {
            let held = packs().filter(|item| item.kind as usize == kind).count() as u64;
            let into: u64 = self
                .ledger
                .sources()
                .iter()
                .map(|counts| counts[kind])
                .sum();
            let out: u64 = self.ledger.sinks().iter().map(|counts| counts[kind]).sum();
            assert_eq!(into.checked_sub(out), Some(held), "kind {kind}");
        }
        assert_eq!(sum(&self.ledger.spent), 2 * sum(&self.ledger.crafted));
        assert_eq!(
            sum(&self.ledger.bartered_out),
            BARTER_COST as u64 * sum(&self.ledger.bartered_in)
        );
        assert_eq!(
            sum(&self.ledger.paid),
            BUY_COST as u64 * sum(&self.ledger.bought)
        );

        for (maker, actor) in save.actors.iter().enumerate() {
            let [gathered, practice, given] = self.tally[maker];
            let skills = actor.crafter.skills();
            let trades = ItemKind::RECIPES.map(|kind| kind.recipe().unwrap().skill);
            assert_eq!(u64::from(skills.xp(Skill::Foraging)), gathered);
            let practised: u64 = trades.iter().map(|&s| u64::from(skills.xp(s))).sum();
            assert_eq!(practised, practice);
            assert!(trades.iter().all(|&s| skills.level(s) <= MAX_SKILL_LEVEL));
            let residents = save.regions.iter().flat_map(|(_, r)| &r.residents);
            let known = residents.filter_map(|r| r.routine.people.get(&maker));
            assert_eq!(known.map(|p| u64::from(p.gifts)).sum::<u64>(), given);
        }

        let (mut made, mut practised, mut listed) = (0, 0, 0);
        let (mut supplies, mut trust) = (Vec::new(), Vec::new());
        for (at, region) in &save.regions {
            assert!(region.market.len() <= MARKET_CAPACITY);
            for ware in [ItemKind::Pot, ItemKind::Blade] {
                let shown = region.market.iter().filter(|item| item.kind == ware);
                assert!(shown.count() <= SLOTS_PER_KIND);
            }
            let mut finished = 0;
            let mut trades = BTreeSet::new();
            for (slot, resident) in region.residents.iter().enumerate() {
                let routine = &resident.routine;
                let shop = (*at, slot);
                // A store holds what was gathered or paid in, less one supply per
                // piece, what spoiled and what did not fit. A session trains, and
                // makes at most one piece.
                let restocked = self.books.restocked.get(&shop).copied().unwrap_or(0);
                let xp = |skill| u64::from(resident.skills.xp(skill));
                let sessions = xp(Skill::Pottery) + xp(Skill::Smithing);
                assert!(
                    u64::from(routine.goods_made) + u64::from(routine.supplies)
                        <= u64::from(routine.completed[Goal::Gather as usize]) + restocked,
                    "{shop:?}"
                );
                assert!(routine.supplies <= MAX_RESIDENT_SUPPLIES, "{shop:?}");
                let practice = sessions.checked_sub(u64::from(routine.goods_made));
                practised += practice.expect("a piece made without a session");
                for skill in [Skill::Pottery, Skill::Smithing] {
                    if xp(skill) > 0 {
                        trades.insert(skill as usize);
                    }
                }
                finished += u64::from(routine.goods_made);
                supplies.push(routine.supplies);
                for (&maker, person) in &routine.people {
                    assert!((-MAX_REPUTATION..=MAX_REPUTATION).contains(&person.reputation));
                    let before = self.books.trust.insert((shop, maker), person.trust);
                    assert!((before.unwrap_or(0)..=MAX_TRUST).contains(&person.trust));
                    trust.push(person.trust);
                }
                for bond in routine.neighbours.values() {
                    assert!(bond.trust <= MAX_TRUST);
                    assert!((-MAX_REPUTATION..=MAX_REPUTATION).contains(&bond.reputation));
                }
                assert!(routine.episodes.len() <= MAX_EPISODES);
                for episode in &routine.episodes {
                    if let Event::FilledCommission { .. } = episode.event {
                        assert!(self.books.receipts.contains(&(shop, episode.day)));
                    }
                }
            }
            // Whatever was neither sold nor is on the stall was pushed off it.
            let gone = self.books.bought.get(at).copied().unwrap_or(0);
            let expired = finished.checked_sub(gone + region.market.len() as u64);
            // Pieces pushed off within one shelf life were all listed before it
            // began, so each kind loses at most a full set of slots in that time.
            let most = trades.len() * SLOTS_PER_KIND;
            let limit = most as u64 * (day / SHELF_LIFE_DAYS);
            assert!(expired.unwrap() <= limit, "{at:?} {expired:?} of {limit}");
            made += finished;
            listed += region.market.len() as u64;
        }
        if self.trust_capped_day.is_none()
            && trust.len() == MAKERS * 3
            && trust.iter().all(|&t| t == MAX_TRUST)
        {
            self.trust_capped_day = Some(day);
        }
        Row {
            ledger: self.ledger.clone(),
            held: packs().count(),
            made,
            practised,
            listed,
            supplies,
            trust,
            trust_capped_day: self.trust_capped_day,
            dry_days: self.dry.map(|dry| dry.through(day + 1)),
            crossings: self.crossings,
            stepped: self.stepped,
            fullest: self.fullest,
            digest: hash.clone(),
        }
    }

    /// Move the sleeping world to `tick`. The waypost has no residents, so the
    /// clock and the length of a storm overhead are all that change there.
    fn sleep(&mut self, mut save: Save, tick: u64) {
        assert!(tick > save.tick);
        assert!(save.actors.iter().all(|actor| actor.region == WAYPOST));
        let storm = (1..=tick / u64::from(TICKS_PER_SECOND))
            .rev()
            .take_while(|&s| WorldClock::at_second(save.seed, s).weather == Weather::Storm)
            .count();
        save.tick = tick;
        let mut regions = save.regions.iter_mut();
        let (_, waypost) = regions.find(|(at, _)| *at == WAYPOST).unwrap();
        assert!(waypost.residents.is_empty());
        waypost.tick = tick;
        let mut events = serde_json::to_value(&waypost.events).unwrap();
        events["storm_seconds"] = storm.into();
        waypost.events = serde_json::from_value(events).unwrap();
        self.atlas = save.open();
    }
}

/// Trade every day and audit every trip. One row for each horizon.
fn run(seed: u64, horizons: &[u64], restart_every: Option<u64>) -> Vec<Row> {
    let mut world = World::new(seed, restart_every);
    let mut rows = Vec::new();
    // A region enters the save once it has been stepped.
    world.step([IDLE; MAKERS]);
    for day in 0..*horizons.last().unwrap() {
        let save = Save::of(&world.atlas);
        let row = world.audit(&save);
        if horizons.contains(&day) {
            rows.push(row);
        }
        world.sleep(
            save.1,
            day * DAY_TICKS + 2 + roll(seed, day, 0) % LATEST_START_TICKS,
        );
        world.trade();
    }
    rows.push(world.audit(&Save::of(&world.atlas)));
    assert_eq!(world.atlas.digest().unwrap(), rows.last().unwrap().digest);
    rows
}

/// Whether output per day stays in `STEADY_PERCENT` of the window before, without
/// rounding. Each window is pieces made and its length in days.
fn steady(earlier: (u64, u64), now: (u64, u64)) -> bool {
    let (base, rate) = (earlier.0 * now.1, now.0 * earlier.1);
    let [low, high] = STEADY_PERCENT;
    (low * base..=high * base).contains(&(100 * rate))
}

/// Bounded growth without a dead end, from the measured rows of one run.
fn check_curve(seed: u64, horizons: &[u64], rows: &[Row]) {
    let mut before = (0, 0, 0);
    let mut earlier = None;
    for (&days, row) in horizons.iter().zip(rows) {
        let (faucet, sink) = (row.ledger.faucet(), row.ledger.sink());
        let sold = sum(&row.ledger.bought);
        println!(
            "seed {seed} day {days}: in {:?} out {:?} faucet/sink {faucet}/{sink}={:.4} held {} \
             net/day {:.3} master/legend {}/{} resident made/sold/listed/expired {}/{sold}/{}/{} \
             ={:.1}% practised {} supplies {:?} trust {:?} capped {:?} dry {:?} crossings {} ticks {} fullest {} {}",
            row.ledger.sources().map(sum),
            row.ledger.sinks().map(sum),
            faucet as f64 / sink as f64,
            row.held,
            row.held as f64 / days as f64,
            row.ledger.masterworks,
            row.ledger.legendaries,
            row.made,
            row.listed,
            row.made - sold - row.listed,
            100.0 * (row.made - sold - row.listed) as f64 / row.made as f64,
            row.practised,
            row.supplies,
            row.trust,
            row.trust_capped_day,
            row.dry_days,
            row.crossings,
            row.stepped,
            row.fullest,
            &row.digest[..16],
        );
        // Every piece made used one supply. Practice, most of the work, used none.
        let slot = SEEDS.iter().position(|&s| s == seed).unwrap();
        let at = YEAR_DAYS.iter().position(|&d| d == days).unwrap();
        assert!(row.practised > row.made);
        assert!(100 * row.made <= USED_PERCENT * USED_BEFORE[slot][at]);
        let expired = row.made - sold - row.listed;
        assert!(100 * expired <= EXPIRED_PERCENT * row.made, "{expired}");
        // Packs bound what players can hoard, whatever the horizon.
        assert_eq!(faucet - sink, row.held as u64);
        assert!(row.held <= MAKERS * INVENTORY_SLOTS);
        // Orders, purchases and barter all keep happening to the last day.
        assert!(row.dry_days.iter().all(|&dry| dry < LIQUID_WINDOW_DAYS));
        // Output per day neither compounds nor dries up, for players or residents.
        let window = days - before.0;
        let now = [faucet - before.1, row.made - before.2].map(|made| (made, window));
        if let Some(earlier) = earlier.replace(now) {
            for (earlier, now) in std::iter::zip::<[(u64, u64); 2], _>(earlier, now) {
                assert!(steady(earlier, now), "{earlier:?} to {now:?} by day {days}");
            }
        }
        before = (days, faucet, row.made);
    }
    // The schedule reached every source, sink and tier it is meant to test.
    let last = &rows.last().unwrap().ledger;
    for made in ItemKind::RECIPES {
        assert!(last.crafted[made as usize] > 0 && last.orders[made as usize] > 0);
    }
    for part in last.sources().into_iter().chain(last.sinks()) {
        assert!(sum(part) > 0);
    }
    assert!(last.masterworks > 0 && last.legendaries > 0);
    assert_eq!(rows.last().unwrap().fullest, INVENTORY_SLOTS);
}

/// Every seed twice. The repeat also saves and restores mid-task, and must still
/// match every row and digest.
fn stress(horizons: &[u64]) {
    let start = Instant::now();
    let digests = std::thread::scope(|scope| {
        let runs = SEEDS.map(|seed| {
            [None, Some(RESTART_TICKS)]
                .map(|restart| scope.spawn(move || run(seed, horizons, restart)))
        });
        runs.map(|runs| {
            let [first, again] = runs.map(|run| run.join().unwrap());
            assert_eq!(first, again);
            first
        })
    });
    let mut worlds = BTreeSet::new();
    for (seed, rows) in SEEDS.into_iter().zip(&digests) {
        check_curve(seed, horizons, rows);
        worlds.insert(rows.last().unwrap().digest.clone());
    }
    assert_eq!(worlds.len(), SEEDS.len());
    println!("{horizons:?} days, every run, in {:?}", start.elapsed());
}

#[test]
fn seven_days_without_trade_break_the_window_wherever_they_fall() {
    let longest = |days: &[u64], end| {
        let mut dry = DrySpell::default();
        days.iter().for_each(|&day| dry.trade(day));
        dry.through(end)
    };
    // At the start, in the middle, at the end, and with no trade at all.
    for (days, end) in [(&[7][..], 8), (&[0, 8], 9), (&[0], 8), (&[], 7)] {
        assert_eq!(longest(days, end), LIQUID_WINDOW_DAYS);
    }
    // One day fewer passes. Two trades on one day count once.
    for (days, end) in [(&[6][..], 7), (&[0, 0, 7], 8), (&[0], 7)] {
        assert_eq!(longest(days, end), LIQUID_WINDOW_DAYS - 1);
    }
}

#[test]
fn steady_output_bounds_are_exact() {
    assert!(steady((1_000, 30), (2_600, 60)) && steady((1_000, 30), (1_400, 60)));
    assert!(!steady((1_000, 30), (2_601, 60)) && !steady((1_000, 30), (1_399, 60)));
}

#[test]
fn thirty_and_ninety_days_of_trade_balance_and_repeat() {
    stress(&CI_DAYS);
}

#[test]
#[ignore = "365-day sweep, run by hand"]
fn a_year_of_trade_balances_and_repeats() {
    stress(&YEAR_DAYS);
}

#[test]
fn a_skipped_night_matches_a_stepped_one() {
    let storm = |seed, second| WorldClock::at_second(seed, second).weather == Weather::Storm;
    // A storm that both starts and ends while the makers rest.
    let passes = |seed: &u64| {
        !storm(*seed, 60) && (60..200).any(|at| storm(*seed, at)) && !storm(*seed, 200)
    };
    let seed = (0..1_000).find(passes).unwrap();
    let mut world = World::new(seed, None);
    world.trade();
    assert!(world.atlas.tick() < 60 * u64::from(TICKS_PER_SECOND));
    let dusk = world.atlas.save().unwrap();
    let mut storms = 0;
    while world.atlas.clock().day == 0 {
        let was = world.atlas.clock().weather;
        assert!(world.atlas.step(&[]).unwrap().is_empty());
        let now = world.atlas.clock().weather;
        // As the storm starts and ends, during it, and at midnight.
        if now != was || world.atlas.tick().is_multiple_of(DAY_TICKS / 8) {
            storms += u32::from(now == Weather::Storm);
            let mut slept = World::new(seed, None);
            slept.atlas = Atlas::restore(country, &dusk).unwrap();
            slept.sleep(Save::of(&slept.atlas).1, world.atlas.tick());
            assert_eq!(slept.atlas.save().unwrap(), world.atlas.save().unwrap());
        }
    }
    assert!(storms > 0);
}
