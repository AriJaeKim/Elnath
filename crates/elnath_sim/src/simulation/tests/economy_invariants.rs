//! Two makers compete for the same daily order. Only idle time is compressed.
use crate::{
    Background, Boosts, DAY_SECONDS, Event, INVENTORY_SLOTS, ItemKind,
    ItemKind::{HerbalTonic, Pot, Reed, WayfarerRation},
    MAX_EPISODES, MAX_QUALITY, MAX_SKILL_LEVEL, MAX_STREAK, Maker, PositionMm, QualityTier,
    RegionIntent::{self, Craft, Gather, Gift, Move, UseItem},
    Simulation, Skill, Skills, TICKS_PER_SECOND, Task, WorldBundle,
};
use serde::Serialize;

const DAY_TICKS: u64 = DAY_SECONDS * TICKS_PER_SECOND as u64;
const MAKERS: usize = 2;
const STOCK: usize = INVENTORY_SLOTS - 2;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize)]
struct Ledger {
    days: u64,
    gathered: u64,
    crafted: u64,
    inputs: u64,
    commissions: u64,
    gifts: u64,
    boosts: u64,
    inventory: u64,
}

struct Audit {
    sim: Simulation,
    ledger: Ledger,
    // Both actors follow the same production plan. Check each pack separately
    // so swapping a material or charging the wrong maker cannot cancel out.
    expected: Vec<ItemKind>,
    skills: [Skills; MAKERS],
    charges: Boosts,
    streak: Option<(ItemKind, u8)>,
    masterworks: usize,
    legendaries: usize,
}

impl Audit {
    fn reconcile(&mut self) {
        self.ledger.inventory = 0;
        for actor in 0..MAKERS {
            let bag = self.sim.inventory(actor).unwrap();
            assert!(bag.valid(MAKERS, self.sim.tick()));
            assert!(
                bag.items()
                    .iter()
                    .map(|i| i.kind)
                    .eq(self.expected.iter().copied())
            );
            self.ledger.inventory += bag.items().len() as u64;
            assert_eq!(self.sim.boosts(actor), Some(self.charges));
            let previous = self.skills[actor];
            let current = *self.sim.skills(actor).unwrap();
            for skill in [
                Skill::Athletics,
                Skill::Foraging,
                Skill::Smithing,
                Skill::Pottery,
                Skill::Cooking,
                Skill::Alchemy,
            ] {
                assert!(current.xp(skill) >= previous.xp(skill));
                assert!((previous.level(skill)..=MAX_SKILL_LEVEL).contains(&current.level(skill)));
            }
            self.skills[actor] = current;
        }
        let l = self.ledger;
        assert_eq!(
            l.gathered + l.crafted,
            l.inventory + l.inputs + l.commissions + l.gifts + l.boosts
        );
    }

    fn submit_pair(&mut self, input: RegionIntent) {
        self.sim.step(&[input; MAKERS]).unwrap();
        for actor in 0..MAKERS {
            assert!(self.sim.inventory(actor).unwrap().items().len() <= INVENTORY_SLOTS);
        }
    }

    fn finish_task(&mut self, task: Task, skill: Skill) {
        let (input, product) = match task {
            Task::Gather => (Gather, self.sim.material(self.sim.actor(0).unwrap())),
            Task::Craft(kind) => (Craft(kind), kind),
            Task::Barter { .. } => unreachable!("the audit never barters"),
        };
        let before = [*self.sim.skills(0).unwrap(), *self.sim.skills(1).unwrap()];
        let ticks = self.sim.task_ticks(0, task).unwrap();
        for progress in 1..ticks {
            self.submit_pair(input);
            for actor in 0..MAKERS {
                assert_eq!(self.sim.task(actor), Some((task, progress)));
                assert_eq!(self.sim.boosts(actor), Some(self.charges));
            }
        }
        let tick = self.sim.tick();
        self.submit_pair(input);
        match task {
            Task::Gather => {
                self.charges.gathers = self.charges.gathers.saturating_sub(1);
                self.ledger.gathered += MAKERS as u64;
            }
            Task::Craft(kind) => {
                self.charges.crafts = self.charges.crafts.saturating_sub(1);
                for raw in kind.recipe().unwrap().inputs {
                    self.expected
                        .remove(self.expected.iter().position(|&k| k == raw).unwrap());
                    self.ledger.inputs += MAKERS as u64;
                }
                self.ledger.crafted += MAKERS as u64;
                let count = match self.streak {
                    Some((last, n)) if last == kind => (n + 1).min(MAX_STREAK),
                    _ => 1,
                };
                self.streak = Some((kind, count));
            }
            Task::Barter { .. } => unreachable!("the audit never barters"),
        }
        self.expected.push(product);
        self.reconcile();
        for (actor, old) in before.iter().enumerate() {
            assert_eq!(self.sim.task(actor), None);
            let skills = self.sim.skills(actor).unwrap();
            assert_eq!(skills.xp(skill), old.xp(skill) + 1);
            if let Task::Craft(_) = task {
                let item = self.sim.inventory(actor).unwrap().items().last().unwrap();
                let stamp = item.provenance.unwrap();
                assert_eq!(
                    (stamp.maker_id, stamp.tick_crafted),
                    (Maker::Actor(actor), tick)
                );
                assert_eq!(stamp.skill_level, old.level(skill));
                assert_eq!(Some((product, stamp.streak)), self.streak);
                assert!(stamp.quality <= MAX_QUALITY);
                match stamp.tier() {
                    QualityTier::Standard => {}
                    QualityTier::Masterwork => {
                        assert!(stamp.skill_level >= 3 && stamp.streak >= 3);
                        self.masterworks += 1;
                    }
                    QualityTier::Legendary => {
                        assert_eq!((stamp.quality, stamp.streak), (MAX_QUALITY, MAX_STREAK));
                        self.legendaries += 1;
                    }
                }
            }
        }
    }

    fn make(&mut self, kind: ItemKind) {
        let recipe = kind.recipe().unwrap();
        for raw in recipe.inputs {
            // A single stride crosses the grass/dirt sample boundary.
            if self.sim.material(self.sim.actor(0).unwrap()) != raw {
                self.submit_pair(Move([if raw == Reed { -50 } else { 50 }, 0, 0]));
            }
            for actor in 0..MAKERS {
                assert_eq!(self.sim.material(self.sim.actor(actor).unwrap()), raw);
            }
            self.finish_task(Task::Gather, Skill::Foraging);
        }
        let tick = self.sim.tick();
        assert_eq!(self.sim.step(&[Gather; MAKERS]), Err("Inventory full"));
        assert_eq!(self.sim.tick(), tick);
        self.reconcile();
        self.finish_task(Task::Craft(kind), recipe.skill);
    }

    fn dose(&mut self, kind: ItemKind) {
        self.make(kind);
        let uses = if kind == HerbalTonic {
            &mut self.charges.gathers
        } else {
            &mut self.charges.crafts
        };
        assert_eq!(*uses, 0);
        *uses = 3;
        self.submit_pair(UseItem(STOCK));
        assert_eq!(self.expected.pop(), Some(kind));
        self.ledger.boosts += MAKERS as u64;
        self.reconcile();
    }

    fn deliver(&mut self, day: u64) {
        self.make(Pot);
        let order = self.sim.commission(0).unwrap();
        assert_eq!(order.kind, Pot);
        let item = |i| self.sim.inventory(i).unwrap().items()[STOCK];
        let first = item(0);
        let eligible = order.accepts(first);
        assert_eq!(order.accepts(item(1)), eligible);
        let xp = |sim: &Simulation| [0, 1].map(|i| sim.skills(i).unwrap().xp(Skill::Pottery));
        let [winner, other] = xp(&self.sim);
        let id = self.sim.residents()[0].profile.id;
        self.submit_pair(Gift(id, STOCK));
        assert_eq!(xp(&self.sim), [winner + u32::from(eligible), other]);
        assert_eq!(self.sim.commission(0), (!eligible).then_some(order));
        let routine = &self.sim.residents()[0].routine;
        assert!(routine.valid(MAKERS, 1, self.sim.tick(), day));
        for actor in 0..MAKERS {
            assert_eq!(
                u64::from(routine.people[&actor].gifts),
                (self.ledger.gifts + self.ledger.commissions) / MAKERS as u64 + 1
            );
        }
        let mut receipts = routine.episodes.iter().filter_map(|e| match e.event {
            Event::FilledCommission { from, item } if e.day == day => Some((from, item)),
            _ => None,
        });
        assert_eq!(receipts.next(), eligible.then_some((0, first)));
        assert_eq!(receipts.next(), None);
        self.ledger.commissions += u64::from(eligible);
        self.ledger.gifts += MAKERS as u64 - u64::from(eligible);
        assert_eq!(self.expected.pop(), Some(Pot));
        self.reconcile();
    }

    fn overnight(&mut self, day: u64) {
        assert_eq!(self.sim.clock().day, day);
        assert_eq!(self.sim.commission(0), None);
        let travellers = [self.sim.depart(0), self.sim.depart(1)];
        self.sim.fast_forward((day + 1) * DAY_TICKS);
        for (slot, (body, crafter)) in travellers.into_iter().enumerate() {
            self.sim.admit(slot, body, crafter).unwrap();
        }
        self.ledger.days = day + 1;
        assert_eq!(self.ledger.commissions, self.ledger.days);
        assert_eq!(self.sim.clock().day, self.ledger.days);
        assert!(self.sim.commission(0).is_some());
        let routine = &self.sim.residents()[0].routine;
        assert!(routine.episodes.len() <= MAX_EPISODES);
        if self.ledger.days >= MAX_EPISODES as u64 {
            assert_eq!(routine.episodes.len(), MAX_EPISODES);
        }
        let mut last = None;
        for episode in &routine.episodes {
            if matches!(episode.event, Event::FilledCommission { .. }) {
                assert!(last.is_none_or(|previous| previous < episode.day));
                last = Some(episode.day);
            }
        }
        assert!(routine.valid(MAKERS, 1, self.sim.tick(), self.ledger.days));
        self.reconcile();
    }
}

fn run(days: u64) -> Vec<(Ledger, String)> {
    let mut region = super::seeded(42).region;
    region.spacing_mm = 1_000;
    region.settlement.centre = PositionMm([1_475, 0, 1_450]);
    for row in region.biome_weights.chunks_mut(3) {
        row[2] = [0, 255, 0, 0];
    }
    let cottage = &mut region.settlement.buildings[0];
    cottage.base = PositionMm([1_000, 0, 350]);
    cottage.size_mm = [500, 1_000, 500];
    cottage.resident.npc.background = Background::RiverPotter;
    let bundle = WorldBundle::new(region).unwrap();
    let mut audit = Audit {
        sim: Simulation::new(&bundle, MAKERS).unwrap(),
        ledger: Ledger::default(),
        expected: vec![],
        skills: [Skills::default(); MAKERS],
        charges: Boosts::default(),
        streak: None,
        masterworks: 0,
        legendaries: 0,
    };
    for _ in 0..STOCK {
        audit.finish_task(Task::Gather, Skill::Foraging);
    }
    let mut snapshots = vec![];
    for day in 0..days {
        if day % 7 == 0 {
            audit.dose(HerbalTonic);
            audit.dose(WayfarerRation);
        }
        // The first five pots train each novice up to the potter's minimum.
        for _ in 0..if day == 0 { 6 } else { 1 } {
            audit.deliver(day);
        }
        audit.overnight(day);
        if [30, 90, 365].contains(&(day + 1)) {
            assert!(audit.masterworks > 0 && audit.legendaries > 0);
            let digest = audit.sim.digest().unwrap();
            let restored = Simulation::restore(&bundle, &audit.sim.save().unwrap()).unwrap();
            assert_eq!(restored.digest().unwrap(), digest);
            snapshots.push((audit.ledger, digest));
        }
    }
    snapshots
}

#[test]
fn economy_horizons() {
    let snapshots = run(365);
    assert_eq!(run(30), snapshots[..1]);
    for (ledger, digest) in &snapshots {
        eprintln!("day {} BLAKE3 {digest}", ledger.days);
    }
    let rows: Vec<_> = snapshots.iter().map(|s| s.0).collect();
    println!("{}", serde_json::to_string_pretty(&rows).unwrap());
    let fixture = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tools/economy_ledger.json"
    ));
    assert_eq!(
        serde_json::to_value(rows).unwrap(),
        serde_json::from_str::<serde_json::Value>(fixture).unwrap()
    );
}
