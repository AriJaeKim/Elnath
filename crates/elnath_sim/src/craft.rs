//! What one actor carries, has practised and is in the middle of doing.
use crate::dodge::MAX_DELAY_AFTER_DODGE;
use crate::{
    CRAFT_TICKS, DODGE_COST, Dodge, Inventory, Item, ItemKind, MAX_STREAK, PositionMm, Skill,
    Skills, Stamina, TICKS_PER_SECOND,
};
use serde::{Deserialize, Serialize};

/// Uninterrupted ticks to gather one raw material: one second.
const GATHER_TICKS: u16 = TICKS_PER_SECOND as u16;
/// Each athletics level takes a tenth of a second off gathering.
const GATHER_TICKS_PER_ATHLETICS_LEVEL: u16 = 6;
/// Uninterrupted ticks to barter at the stall: one second.
pub const BARTER_TICKS: u16 = TICKS_PER_SECOND as u16;
/// Raw materials paid for the one received.
pub const BARTER_COST: usize = 2;
/// Raw materials paid for one resident-made piece. Every recipe takes two, so
/// skipping the gathering route, the workshop and the practice costs one more.
pub const BUY_COST: usize = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Task {
    Gather,
    Craft(ItemKind),
    /// Trade the raw materials in two slots for one of another kind.
    Barter {
        payment: [usize; BARTER_COST],
        wanted: ItemKind,
    },
}

/// Each dose speeds up three completed tasks. Interruptions spend no charge.
const DOSE: u8 = 3;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Boosts {
    pub gathers: u8,
    pub crafts: u8,
}

impl Boosts {
    fn empty(&self) -> bool {
        *self == Self::default()
    }

    fn charges(&mut self, kind: ItemKind) -> Option<&mut u8> {
        match kind {
            ItemKind::HerbalTonic => Some(&mut self.gathers),
            ItemKind::WayfarerRation => Some(&mut self.crafts),
            _ => None,
        }
    }
}

/// Any other intent, or none, abandons the task and its progress.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Crafter {
    inventory: Inventory,
    skills: Skills,
    task: Option<Task>,
    progress: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    streak: Option<(ItemKind, u8)>,
    #[serde(default, skip_serializing_if = "Boosts::empty")]
    boosts: Boosts,
    // Kept here so both saves and a border crossing carry them. Omitted while
    // full and idle, which leaves earlier saves and digests unchanged.
    #[serde(default, skip_serializing_if = "Stamina::is_idle")]
    stamina: Stamina,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    dodge: Option<Dodge>,
}

impl Crafter {
    pub fn inventory(&self) -> &Inventory {
        &self.inventory
    }
    pub fn skills(&self) -> &Skills {
        &self.skills
    }
    /// The task under way and the ticks already spent on it.
    pub fn task(&self) -> Option<(Task, u16)> {
        self.task.map(|task| (task, self.progress))
    }

    pub fn boosts(&self) -> Boosts {
        self.boosts
    }

    pub fn stamina(&self) -> Stamina {
        self.stamina
    }
    /// The dodge under way, including its recovery.
    pub fn dodge(&self) -> Option<Dodge> {
        self.dodge
    }
    pub(crate) fn invulnerable(&self) -> bool {
        self.dodge
            .is_some_and(|dodge| dodge.invulnerable_ticks() > 0)
    }

    pub(crate) fn check_dodge(&self, direction: [i16; 2]) -> Result<(), &'static str> {
        if direction == [0; 2] {
            return Err("Dodge needs a direction");
        }
        let mut after = self.stamina;
        after.spend(DODGE_COST)
    }

    /// One tick of stamina and of any dodge, starting one in the checked
    /// direction `start`. Returns the motion of a dodge that owns this tick.
    pub(crate) fn exert(&mut self, start: Option<[i16; 2]>) -> Option<[i16; 3]> {
        match start {
            Some(direction) => {
                self.stamina.spend(DODGE_COST).expect("validated stamina");
                self.dodge = Some(Dodge::new(direction));
            }
            None => self.stamina.recover(),
        }
        let dodge = self.dodge.as_mut()?;
        let motion = dodge.advance();
        if dodge.remaining_ticks() == 0 {
            self.dodge = None;
        }
        motion
    }

    pub(crate) fn check_use(&self, slot: usize) -> Result<(), &'static str> {
        let item = self
            .inventory
            .items()
            .get(slot)
            .ok_or("No item in that slot")?;
        match self.boosts().charges(item.kind) {
            None => Err("Not a consumable"),
            Some(0) => Ok(()),
            Some(_) => Err("Finish the active dose first"),
        }
    }

    pub(crate) fn consume(&mut self, slot: usize) {
        let item = self.inventory.take(slot).expect("validated slot");
        *self
            .boosts
            .charges(item.kind)
            .expect("validated consumable") = DOSE;
    }

    pub(crate) fn commission_xp(&mut self, kind: ItemKind) {
        self.skills
            .practise(kind.recipe().expect("commission recipe").skill);
    }

    /// Ticks this actor needs for `task` from start to finish.
    pub fn duration(&self, task: Task) -> u16 {
        match task {
            Task::Gather => {
                let fitness = u16::from(self.skills.level(Skill::Athletics));
                let ticks = GATHER_TICKS - GATHER_TICKS_PER_ATHLETICS_LEVEL * fitness;
                if self.boosts.gathers > 0 {
                    ticks / 2
                } else {
                    ticks
                }
            }
            Task::Craft(_) if self.boosts.crafts > 0 => CRAFT_TICKS / 2,
            Task::Craft(_) => CRAFT_TICKS,
            Task::Barter { .. } => BARTER_TICKS,
        }
    }

    pub(crate) fn rest(&mut self) {
        self.task = None;
        self.progress = 0;
    }

    /// One tick of `task`. The caller has checked room and materials. On the
    /// last tick the product joins the inventory and its skill gains practice.
    /// `ground` is the raw material underfoot.
    pub(crate) fn work(&mut self, task: Task, maker_id: usize, tick: u64, ground: ItemKind) {
        if self.task != Some(task) {
            self.task = Some(task);
            self.progress = 0;
        }
        self.progress += 1;
        if self.progress < self.duration(task) {
            return;
        }
        self.rest();
        match task {
            Task::Gather => {
                if self.inventory.add(Item::raw(ground)).is_ok() {
                    self.boosts.gathers = self.boosts.gathers.saturating_sub(1);
                    self.skills.practise(Skill::Foraging);
                }
            }
            Task::Craft(kind) => {
                let Some(recipe) = kind.recipe() else { return };
                // The item is stamped with the level it was made at.
                let level = self.skills.level(recipe.skill);
                // The crafter belongs to one actor even across atlas crossings.
                let streak = match self.streak {
                    Some((last, n)) if last == kind => (n + 1).min(MAX_STREAK),
                    _ => 1,
                };
                if self
                    .inventory
                    .craft_in_streak(kind, maker_id, tick, level, streak)
                    .is_ok()
                {
                    self.streak = Some((kind, streak));
                    self.boosts.crafts = self.boosts.crafts.saturating_sub(1);
                    self.skills.practise(recipe.skill);
                }
            }
            Task::Barter { payment, wanted } => {
                self.spend(payment);
                self.inventory
                    .add(Item::raw(wanted))
                    .expect("payment freed two slots");
            }
        }
    }

    /// Different slots, each holding a raw material.
    pub(crate) fn check_payment(&self, payment: &[usize]) -> Result<(), &'static str> {
        for (i, slot) in payment.iter().enumerate() {
            if payment[..i].contains(slot) {
                return Err("Payment takes different slots");
            }
            let paid = self
                .inventory
                .items()
                .get(*slot)
                .ok_or("No item in that slot")?;
            if paid.provenance.is_some() {
                return Err("Market requires a raw material");
            }
        }
        Ok(())
    }

    /// Give up every slot of a checked payment, highest first so the other
    /// indices stay put.
    fn spend<const N: usize>(&mut self, mut payment: [usize; N]) {
        payment.sort_unstable_by(|a, b| b.cmp(a));
        for slot in payment {
            self.inventory.take(slot).expect("validated payment");
        }
    }

    /// Two different slots, each holding a raw material other than `wanted`.
    pub(crate) fn check_barter(
        &self,
        payment: [usize; BARTER_COST],
        wanted: ItemKind,
    ) -> Result<(), &'static str> {
        self.check_payment(&payment)?;
        let items = self.inventory.items();
        if wanted.recipe().is_some() || payment.iter().any(|&slot| items[slot].kind == wanted) {
            return Err("Choose a different raw material");
        }
        Ok(())
    }

    /// Exchange one validated payment for a piece and return the material in
    /// its first slot. Paying first leaves space for the purchase even when
    /// every slot was occupied.
    pub(crate) fn pay(&mut self, payment: [usize; BUY_COST], purchase: Item) -> ItemKind {
        let first = self.inventory.items()[payment[0]].kind;
        self.spend(payment);
        self.inventory
            .add(purchase)
            .expect("payment freed three slots");
        first
    }

    pub(crate) fn give(&mut self, slot: usize) -> Option<Item> {
        self.inventory.take(slot)
    }

    pub(crate) fn travel(&mut self, from: PositionMm, to: PositionMm) {
        self.skills.travel(ground_covered(from, to));
    }

    pub(crate) fn valid(&self, actors: usize, tick: u64) -> bool {
        self.inventory.valid(actors, tick)
            && self.skills.valid()
            && self.boosts.gathers <= DOSE
            && self.boosts.crafts <= DOSE
            && self.stamina.valid()
            && match self.dodge {
                // Dodging drops the task, and nothing starts one until it ends.
                Some(dodge) => dodge.valid(self.stamina) && self.task.is_none(),
                // A longer delay means a dodge was erased before its recovery.
                None => self.stamina.regen_delay() <= MAX_DELAY_AFTER_DODGE,
            }
            && self.streak.is_none_or(|(kind, n)| {
                (1..=MAX_STREAK).contains(&n)
                    && kind
                        .recipe()
                        .is_some_and(|recipe| self.skills.xp(recipe.skill) >= u32::from(n))
            })
            && match self.task {
                None => self.progress == 0,
                Some(task) => {
                    (1..self.duration(task)).contains(&self.progress)
                        && match task {
                            Task::Gather => !self.inventory.is_full(),
                            Task::Craft(kind) => self.inventory.can_craft(kind),
                            Task::Barter { payment, wanted } => {
                                self.check_barter(payment, wanted).is_ok()
                            }
                        }
                }
            }
    }
}

/// Horizontal distance between two positions. Falls and climbs do not count.
pub(crate) fn ground_covered(from: PositionMm, to: PositionMm) -> u32 {
    let (dx, dz) = (
        i64::from(to.0[0] - from.0[0]),
        i64::from(to.0[2] - from.0[2]),
    );
    (dx * dx + dz * dz).isqrt() as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_task_finishes_only_after_uninterrupted_work() {
        let mut crafter = Crafter::default();
        for _ in 0..GATHER_TICKS - 1 {
            crafter.work(Task::Gather, 0, 0, ItemKind::Clay);
        }
        assert_eq!(crafter.task(), Some((Task::Gather, GATHER_TICKS - 1)));
        assert!(crafter.valid(1, 0));
        crafter.rest();
        assert_eq!(crafter.task(), None);
        for _ in 0..GATHER_TICKS - 1 {
            crafter.work(Task::Gather, 0, 0, ItemKind::Clay);
        }
        assert!(crafter.inventory().items().is_empty());
        crafter.work(Task::Gather, 0, 0, ItemKind::Clay);
        assert_eq!(crafter.inventory().items(), [Item::raw(ItemKind::Clay)]);
        assert_eq!(crafter.skills().xp(Skill::Foraging), 1);
        assert_eq!(crafter.task(), None);
        // Switching task starts over.
        crafter.work(Task::Gather, 0, 0, ItemKind::Reed);
        crafter.work(Task::Craft(ItemKind::Pot), 0, 0, ItemKind::Reed);
        assert_eq!(crafter.task(), Some((Task::Craft(ItemKind::Pot), 1)));
    }

    #[test]
    fn athletics_shortens_gathering() {
        let mut crafter = Crafter::default();
        assert_eq!(crafter.duration(Task::Gather), 60);
        // Fifty metres on foot is two points of practice and the first level.
        crafter.travel(PositionMm([0; 3]), PositionMm([25_000, 900, 0]));
        crafter.travel(
            PositionMm([25_000, 900, 0]),
            PositionMm([25_000, 0, 25_000]),
        );
        assert_eq!(crafter.skills().level(Skill::Athletics), 1);
        assert_eq!(crafter.duration(Task::Gather), 54);
        assert_eq!(crafter.duration(Task::Craft(ItemKind::Pot)), 120);
    }

    #[test]
    fn maker_streak_awards_tiers_and_switching_recipes_resets_it() {
        use crate::{ItemKind::*, QualityTier::*};
        let mut maker = Crafter::default();
        let make = |maker: &mut Crafter, kind: ItemKind, tick| {
            for raw in kind.recipe().unwrap().inputs {
                maker.inventory.add(Item::raw(raw)).unwrap();
            }
            for _ in 0..CRAFT_TICKS {
                maker.work(Task::Craft(kind), 1, tick, kind);
            }
            let item = maker.give(0).unwrap();
            assert!(item.valid(2, tick));
            let stamp = item.provenance.unwrap();
            assert_eq!(stamp.maker_id, 1);
            stamp
        };
        for n in 0..21 {
            let stamp = make(&mut maker, Blade, n * 120);
            assert_eq!(
                stamp.tier(),
                match n {
                    0..=8 => Standard,
                    9..=19 => Masterwork,
                    _ => Legendary,
                }
            );
        }
        assert_eq!(make(&mut maker, Pot, 2600).streak, 1);
        assert_eq!(make(&mut maker, Blade, 2800).tier(), Standard);
        assert_eq!(make(&mut maker, Blade, 3000).streak, 2);
        assert_eq!(make(&mut maker, Blade, 3200).tier(), Masterwork);
    }

    #[test]
    fn buying_a_piece_costs_more_raw_materials_than_crafting_it() {
        use ItemKind::*;
        let mut recipes = 0;
        for kind in [Reed, Clay, Ore, Pot, Blade, WayfarerRation, HerbalTonic] {
            let Some(recipe) = kind.recipe() else {
                continue;
            };
            recipes += 1;
            assert!(BUY_COST > recipe.inputs.len(), "{kind:?}");
        }
        assert_eq!(recipes, 4);
        // Three gathers cover it, and the pack holds more than one payment.
        const { assert!(BUY_COST < crate::INVENTORY_SLOTS) };

        let mut buyer = Crafter::default();
        for raw in [Reed, Clay, Ore, Clay] {
            buyer.inventory.add(Item::raw(raw)).unwrap();
        }
        let piece = Item::crafted(Pot, crate::Maker::Actor(0), 0, 0, 1);
        // The slots come in any order. Only the unpaid one stays.
        assert_eq!(buyer.check_payment(&[3, 0, 2]), Ok(()));
        assert_eq!(buyer.pay([3, 0, 2], piece), Clay);
        assert_eq!(buyer.inventory().items(), [Item::raw(Clay), piece]);
        for (payment, error) in [
            ([0, 0, 0], "Payment takes different slots"),
            ([0, 1, 0], "Market requires a raw material"),
            ([0, 2, 1], "No item in that slot"),
        ] {
            assert_eq!(buyer.check_payment(&payment), Err(error));
        }
    }

    #[test]
    fn progress_without_a_task_is_invalid() {
        let mut crafter = Crafter {
            progress: 1,
            ..Crafter::default()
        };
        assert!(!crafter.valid(1, 0));
        crafter.task = Some(Task::Gather);
        assert!(crafter.valid(1, 0));
        crafter.progress = GATHER_TICKS;
        assert!(!crafter.valid(1, 0));
    }
}
