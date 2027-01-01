//! What one actor carries, has practised and is in the middle of doing.
use crate::combat::CombatActionState;
use crate::dodge::MAX_DELAY_AFTER_DODGE;
use crate::fighter::Fighter;
use crate::simulation::{find_input_slots, input_purities_for_slots};
use crate::{
    CRAFT_TICKS, DODGE_COST, Disciplines, Dodge, Inventory, Item, ItemKind, MAX_STREAK, Maker,
    PositionMm, RulesRegistry, Skill, Skills, Stamina, TICKS_PER_SECOND,
    craft_session::CraftSession, skill_forge::TechniqueScroll,
    specialization::CharacterSpecialization,
};
use serde::{Deserialize, Serialize};

/// Maximum inscribed technique scrolls carried on an actor's belt.
pub const MAX_TECHNIQUE_BELT_SLOTS: usize = 4;

/// Bounded 4-slot belt of validated [`TechniqueScroll`]s carried by a [`Crafter`].
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TechniqueBelt {
    #[serde(default)]
    slots: [Option<Box<TechniqueScroll>>; MAX_TECHNIQUE_BELT_SLOTS],
}

impl TechniqueBelt {
    pub fn is_empty(&self) -> bool {
        self.slots.iter().all(Option::is_none)
    }

    pub fn len(&self) -> usize {
        self.slots.iter().filter(|slot| slot.is_some()).count()
    }

    pub fn get(&self, slot: usize) -> Option<&TechniqueScroll> {
        self.slots.get(slot)?.as_deref()
    }

    pub fn slots(&self) -> &[Option<Box<TechniqueScroll>>; MAX_TECHNIQUE_BELT_SLOTS] {
        &self.slots
    }

    pub fn set(
        &mut self,
        slot: usize,
        scroll: Option<TechniqueScroll>,
    ) -> Result<(), &'static str> {
        let entry = self
            .slots
            .get_mut(slot)
            .ok_or("Technique belt slot out of range")?;
        *entry = scroll.map(Box::new);
        Ok(())
    }

    pub fn valid_with_rules(&self, actors: usize, tick: u64, registry: &RulesRegistry) -> bool {
        self.slots.iter().flatten().all(|scroll| {
            scroll.validate(registry).is_ok()
                && scroll.tick_inscribed <= tick
                && match scroll.maker_id {
                    Maker::Actor(slot) => slot < actors,
                    Maker::Resident(_) => true,
                }
        })
    }
}

/// Outcome reported on the tick a held [`Task`] completes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Completed {
    Gathered(ItemKind),
    Crafted(Item),
    Bartered(ItemKind),
}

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
#[derive(Debug, Default, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Crafter {
    inventory: Inventory,
    skills: Skills,
    task: Option<Task>,
    progress: u16,
    #[serde(default)]
    streak: Option<(ItemKind, u8)>,
    #[serde(default)]
    boosts: Boosts,
    // Kept here so both saves and a border crossing carry them. Omitted while
    // full and idle in human-readable JSON, leaving earlier saves unchanged.
    #[serde(default)]
    stamina: Stamina,
    #[serde(default)]
    dodge: Option<Dodge>,
    // Separate bounded discipline XP map; omitted when empty ONLY in
    // human-readable JSON, never omitted in positional binary messages.
    #[serde(default)]
    disciplines: Disciplines,
    #[serde(default)]
    specialization: CharacterSpecialization,
    #[serde(default)]
    session: Option<Box<CraftSession>>,
    #[serde(default)]
    fighter: Fighter,
    #[serde(default)]
    belt: TechniqueBelt,
}

// Omit optional/default fields ONLY in human-readable JSON so legacy saves and
// digests remain byte-identical while positional binary codecs (postcard)
// always serialize every field in fixed order.
impl Serialize for Crafter {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        let hr = s.is_human_readable();
        let include_streak = !hr || self.streak.is_some();
        let include_boosts = !hr || !self.boosts.empty();
        let include_stamina = !hr || !self.stamina.is_idle();
        let include_dodge = !hr || self.dodge.is_some();
        let include_disciplines = !hr || !self.disciplines.is_empty();
        let include_specialization = !hr || !self.specialization.is_default();
        let include_session = !hr || self.session.is_some();
        let include_fighter = !hr || !self.fighter.is_idle();
        let include_belt = !hr || !self.belt.is_empty();
        let fields = 4
            + usize::from(include_streak)
            + usize::from(include_boosts)
            + usize::from(include_stamina)
            + usize::from(include_dodge)
            + usize::from(include_disciplines)
            + usize::from(include_specialization)
            + usize::from(include_session)
            + usize::from(include_fighter)
            + usize::from(include_belt);
        let mut out = s.serialize_struct("Crafter", fields)?;
        out.serialize_field("inventory", &self.inventory)?;
        out.serialize_field("skills", &self.skills)?;
        out.serialize_field("task", &self.task)?;
        out.serialize_field("progress", &self.progress)?;
        if include_streak {
            out.serialize_field("streak", &self.streak)?;
        }
        if include_boosts {
            out.serialize_field("boosts", &self.boosts)?;
        }
        if include_stamina {
            out.serialize_field("stamina", &self.stamina)?;
        }
        if include_dodge {
            out.serialize_field("dodge", &self.dodge)?;
        }
        if include_disciplines {
            out.serialize_field("disciplines", &self.disciplines)?;
        }
        if include_specialization {
            out.serialize_field("specialization", &self.specialization)?;
        }
        if include_session {
            out.serialize_field("session", &self.session)?;
        }
        if include_fighter {
            out.serialize_field("fighter", &self.fighter)?;
        }
        if include_belt {
            out.serialize_field("belt", &self.belt)?;
        }
        out.end()
    }
}

impl Crafter {
    pub fn inventory(&self) -> &Inventory {
        &self.inventory
    }
    pub(crate) fn inventory_mut(&mut self) -> &mut Inventory {
        &mut self.inventory
    }
    pub fn skills(&self) -> &Skills {
        &self.skills
    }
    pub fn disciplines(&self) -> &Disciplines {
        &self.disciplines
    }
    pub(crate) fn disciplines_mut(&mut self) -> &mut Disciplines {
        &mut self.disciplines
    }
    pub fn specialization(&self) -> &CharacterSpecialization {
        &self.specialization
    }
    pub(crate) fn progression_mut(&mut self) -> (&mut CharacterSpecialization, &mut Disciplines) {
        (&mut self.specialization, &mut self.disciplines)
    }
    pub fn craft_session(&self) -> Option<&CraftSession> {
        self.session.as_deref()
    }
    pub(crate) fn has_active_craft_session(&self) -> bool {
        self.session.as_deref().is_some_and(CraftSession::is_active)
    }
    pub(crate) fn craft_session_mut(&mut self) -> Option<&mut CraftSession> {
        self.session.as_deref_mut()
    }
    pub(crate) fn set_craft_session(&mut self, session: Option<CraftSession>) {
        self.session = session.map(Box::new);
    }
    pub(crate) fn craft_streak_for(&self, kind: ItemKind) -> u8 {
        match self.streak {
            Some((last, n)) if last == kind => n,
            _ => 0,
        }
    }
    pub fn fighter(&self) -> &Fighter {
        &self.fighter
    }
    pub(crate) fn fighter_mut(&mut self) -> &mut Fighter {
        &mut self.fighter
    }
    pub(crate) fn practise_discipline(
        &mut self,
        discipline: elnath_core::DisciplineId,
        amount: u32,
    ) {
        let _ = self
            .disciplines
            .practise(discipline, amount, RulesRegistry::builtin());
    }
    /// Immediate single-item gather performed by `PRIMITIVE_FORAGE_HARVEST`.
    pub(crate) fn forage_harvest(&mut self, ground: ItemKind) {
        if self.inventory.add(Item::raw(ground)).is_ok() {
            self.skills.practise(Skill::Foraging);
            self.practise_discipline(elnath_core::DISCIPLINE_FORAGING, 1);
        }
    }
    /// One picked bundle of tea at `purity`. The caller has checked for room.
    pub(crate) fn harvest_tea(&mut self, purity: u8) {
        self.inventory
            .add(Item::raw_with_purity(ItemKind::TeaLeaf, purity))
            .expect("harvest checked the pack");
        self.skills.practise(Skill::Foraging);
        self.practise_discipline(elnath_core::DISCIPLINE_FORAGING, 1);
    }
    /// Apply a combat stamina change (guard drain, guard break, or perfect
    /// evade refund) while preserving `Stamina::valid` and `Dodge::valid`.
    pub(crate) fn apply_combat_stamina(&mut self, next_current: u16) {
        let current = self.stamina.current();
        if next_current == current {
            return;
        }
        if next_current < current {
            let drain = current - next_current;
            let _ = self.stamina.spend(drain);
            return;
        }
        // Keep the original spend's delay and the same ceiling as save validation.
        let target = next_current.min(
            self.dodge
                .map_or(crate::MAX_STAMINA, Dodge::stamina_ceiling),
        );
        if target > current {
            let mut next = Stamina::default();
            let missing = crate::MAX_STAMINA - target;
            if missing > 0 {
                let _ = next.spend(missing);
                let desired_delay = self.stamina.regen_delay();
                while next.regen_delay() > desired_delay {
                    next.recover();
                }
            }
            self.stamina = next;
        }
    }
    /// Leave any Training Spirit encounter under way, as on leaving a region.
    pub(crate) fn exit_encounter(&mut self) {
        self.fighter.buffered_action = None;
        if self.fighter.training_spirit.is_some() {
            self.fighter.reset_encounter();
            self.settle_combat();
        }
    }

    /// Match the fighter's bookkeeping to the end of a tick: mark a stamina
    /// delay that only combat explains, and restart attack ids between fights.
    pub(crate) fn settle_combat(&mut self) {
        self.fighter.combat_recovery_ticks = match self.dodge {
            Some(_) => 0,
            None => (self.stamina.regen_delay()).saturating_sub(MAX_DELAY_AFTER_DODGE),
        };
        if self.fighter.action == CombatActionState::Neutral
            && self.fighter.training_spirit.is_none()
        {
            self.fighter.next_attack_id = 0;
        }
    }

    /// Bring a dodge or a strike saved under older tick counts to the current
    /// ones. Returns whether anything changed. Call it after the save's digest
    /// is checked and before it is validated.
    pub(crate) fn upgrade_legacy_combat(&mut self) -> bool {
        let dodge = self.upgrade_legacy_dodge();
        self.fighter.upgrade_legacy_strike() || dodge
    }

    /// Dodges were first counted at 30 Hz.
    fn upgrade_legacy_dodge(&mut self) -> bool {
        let upgraded = self
            .dodge
            .and_then(|dodge| dodge.upgrade_legacy(self.stamina));
        if let Some((dodge, stamina)) = upgraded {
            self.dodge = Some(dodge);
            self.stamina = stamina;
        }
        upgraded.is_some()
    }

    /// Cleanly restore stamina and clear dodge on reversible PvE defeat reset.
    pub(crate) fn reset_combat_defeat(&mut self) {
        self.stamina = Stamina::default();
        self.dodge = None;
    }
    pub fn belt(&self) -> &TechniqueBelt {
        &self.belt
    }
    pub(crate) fn belt_mut(&mut self) -> &mut TechniqueBelt {
        &mut self.belt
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
    /// Whether this actor can spend `cost` stamina without underflowing.
    pub fn can_spend_stamina(&self, cost: u16) -> Result<(), &'static str> {
        if self.stamina.can_spend(cost) {
            Ok(())
        } else {
            Err("Not enough stamina")
        }
    }
    /// Atomically charge `cost` stamina if affordable, changing nothing on refusal.
    #[allow(dead_code)]
    pub(crate) fn try_spend_stamina(&mut self, cost: u16) -> Result<(), &'static str> {
        self.stamina.spend(cost)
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
        self.can_spend_stamina(DODGE_COST)
    }

    /// One tick of stamina and of any dodge, starting one in the checked
    /// direction `start`. Returns the motion of a dodge that owns this tick.
    pub(crate) fn exert(&mut self, start: Option<[i16; 2]>) -> Option<[i16; 3]> {
        match start {
            Some(direction) => {
                if self.stamina.spend(DODGE_COST).is_ok() {
                    self.dodge = Some(Dodge::new(direction));
                }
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
    /// last tick the product joins the inventory, its skill gains practice, and
    /// [`Some(Completed)`] is returned. `ground` is the raw material underfoot.
    pub(crate) fn work(
        &mut self,
        task: Task,
        maker_id: usize,
        tick: u64,
        ground: ItemKind,
    ) -> Option<Completed> {
        if self.task != Some(task) {
            self.task = Some(task);
            self.progress = 0;
        }
        self.progress += 1;
        if self.progress < self.duration(task) {
            return None;
        }
        self.rest();
        match task {
            Task::Gather => {
                if self.inventory.add(Item::raw(ground)).is_ok() {
                    self.boosts.gathers = self.boosts.gathers.saturating_sub(1);
                    self.skills.practise(Skill::Foraging);
                    Some(Completed::Gathered(ground))
                } else {
                    None
                }
            }
            Task::Craft(kind) => {
                let recipe = kind.recipe()?;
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
                    self.inventory
                        .items()
                        .last()
                        .copied()
                        .map(Completed::Crafted)
                } else {
                    None
                }
            }
            Task::Barter { payment, wanted } => {
                self.spend(payment);
                self.inventory
                    .add(Item::raw(wanted))
                    .expect("payment freed two slots");
                Some(Completed::Bartered(wanted))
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

    /// Two different slots, each holding a raw material other than `wanted`,
    /// which must be one the ground yields.
    pub(crate) fn check_barter(
        &self,
        payment: [usize; BARTER_COST],
        wanted: ItemKind,
    ) -> Result<(), &'static str> {
        self.check_payment(&payment)?;
        let items = self.inventory.items();
        if !wanted.gatherable() || payment.iter().any(|&slot| items[slot].kind == wanted) {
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

    /// `slot` is the actor who owns this crafter.
    pub(crate) fn valid(&self, slot: usize, actors: usize, tick: u64) -> bool {
        self.valid_with_rules(slot, actors, tick, RulesRegistry::builtin())
    }

    /// Whether `session` is one this crafter could have started: their own, with
    /// no catalyst (none has a cost yet), at their own dedication and streak, and
    /// with its inputs still in the pack. The pack is locked while a session runs
    /// and so is every way to practise a craft discipline or change the streak,
    /// so none of these can have moved since the start.
    fn owns_session(&self, session: &CraftSession, slot: usize, registry: &RulesRegistry) -> bool {
        session.maker_id == Maker::Actor(slot)
            && session.catalyst.is_none()
            && registry.recipe(session.recipe_id).is_some_and(|recipe| {
                session.dedication_level == self.disciplines.level(recipe.discipline, registry)
                    && session.streak == self.craft_streak_for(recipe.output)
                    && find_input_slots(&self.inventory, &recipe.inputs).is_some_and(
                        |(slots, count)| {
                            input_purities_for_slots(&self.inventory, &slots[..count])
                                == session.input_purities
                        },
                    )
            })
    }

    pub(crate) fn valid_with_rules(
        &self,
        slot: usize,
        actors: usize,
        tick: u64,
        registry: &RulesRegistry,
    ) -> bool {
        slot < actors
            && self.inventory.valid_with_rules(actors, tick, registry)
            && self.skills.valid()
            && self.disciplines.valid_for(registry)
            && self
                .specialization
                .valid_with_rules(&self.disciplines, registry)
            && self.session.as_deref().is_none_or(|session| {
                session.valid(registry)
                    && session.started_tick <= tick
                    && session
                        .started_tick
                        .checked_add(u64::from(session.elapsed_ticks))
                        .is_some_and(|end| end <= tick)
                    && self.owns_session(session, slot, registry)
            })
            && self.fighter.valid()
            && self.belt.valid_with_rules(actors, tick, registry)
            && self.boosts.gathers <= DOSE
            && self.boosts.crafts <= DOSE
            && self.stamina.valid()
            && match self.dodge {
                // Dodging drops the task, and nothing starts one until it ends.
                Some(dodge) => dodge.valid(self.stamina) && self.task.is_none(),
                // A longer delay means a dodge was erased before its recovery,
                // except when an active combat/skill state legitimately spent stamina.
                None => {
                    self.stamina.regen_delay() <= MAX_DELAY_AFTER_DODGE || !self.fighter.is_idle()
                }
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
    fn reversing_barter_slots_restarts_progress_but_preserves_settlement() {
        use ItemKind::{Clay, Ore, Reed};

        let a = Task::Barter {
            wanted: Ore,
            payment: [0, 2],
        };
        let b = Task::Barter {
            wanted: Ore,
            payment: [2, 0],
        };
        let initial = [Reed, Ore, Clay, Reed];
        for (prefix, finishing) in [(None, a), (None, b), (Some(a), b), (Some(b), a)] {
            let mut crafter = Crafter::default();
            for kind in initial {
                assert_eq!(crafter.inventory_mut().add(Item::raw(kind)), Ok(()));
            }
            assert_eq!(crafter.check_barter([0, 2], Ore), Ok(()));
            assert_eq!(crafter.check_barter([2, 0], Ore), Ok(()));

            let mut tick = 1;
            for task in prefix.into_iter().chain([finishing]) {
                for progress in 1..=59 {
                    assert_eq!(crafter.work(task, 0, tick, Ore), None);
                    assert_eq!(crafter.task(), Some((task, progress)));
                    assert_eq!(crafter.inventory().items(), initial.map(Item::raw));
                    tick += 1;
                }
            }
            assert_eq!(
                crafter.work(finishing, 0, tick, Ore),
                Some(Completed::Bartered(Ore))
            );
            assert_eq!(crafter.task(), None);
            assert_eq!(crafter.inventory().items(), [Ore, Reed, Ore].map(Item::raw));
        }
    }

    #[test]
    fn a_task_finishes_only_after_uninterrupted_work() {
        let mut crafter = Crafter::default();
        for _ in 0..GATHER_TICKS - 1 {
            crafter.work(Task::Gather, 0, 0, ItemKind::Clay);
        }
        assert_eq!(crafter.task(), Some((Task::Gather, GATHER_TICKS - 1)));
        assert!(crafter.valid(0, 1, 0));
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
        for kind in [
            Reed,
            Clay,
            Ore,
            Pot,
            Blade,
            WayfarerRation,
            HerbalTonic,
            TeaLeaf,
        ] {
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
        assert!(!crafter.valid(0, 1, 0));
        crafter.task = Some(Task::Gather);
        assert!(crafter.valid(0, 1, 0));
        crafter.progress = GATHER_TICKS;
        assert!(!crafter.valid(0, 1, 0));
    }

    #[test]
    fn failed_and_cancelled_crafts_never_underflow_or_leak_stamina() {
        let mut crafter = Crafter::default();
        let initial = crafter.stamina();

        // Crafting without materials must never spend or leak stamina.
        for tick in 0..CRAFT_TICKS {
            crafter.work(
                Task::Craft(ItemKind::Blade),
                0,
                u64::from(tick),
                ItemKind::Ore,
            );
        }
        assert_eq!(crafter.stamina(), initial);
        assert!(crafter.inventory().items().is_empty());

        // Partial craft cancelled mid-way leaves stamina untouched.
        crafter.inventory.add(Item::raw(ItemKind::Ore)).unwrap();
        crafter.inventory.add(Item::raw(ItemKind::Reed)).unwrap();
        for tick in 0..(CRAFT_TICKS / 2) {
            crafter.work(
                Task::Craft(ItemKind::Blade),
                0,
                u64::from(tick),
                ItemKind::Ore,
            );
        }
        crafter.rest();
        assert_eq!(crafter.stamina(), initial);
        assert_eq!(crafter.inventory().items().len(), 2);

        // Over-spending stamina fails atomically without underflow.
        assert_eq!(
            crafter.try_spend_stamina(u16::MAX),
            Err("Not enough stamina")
        );
        assert_eq!(crafter.stamina(), initial);

        // Unvalidated exert when stamina is too low does not panic or underflow.
        for _ in 0..3 {
            crafter.try_spend_stamina(DODGE_COST).unwrap();
        }
        let low = crafter.stamina();
        assert_eq!(crafter.check_dodge([1, 0]), Err("Not enough stamina"));
        assert_eq!(crafter.exert(Some([1, 0])), None);
        assert_eq!(crafter.stamina(), low);
        assert_eq!(crafter.dodge(), None);
    }

    #[test]
    fn crafter_omits_empty_disciplines_in_json_and_validates_entries() {
        let mut crafter = Crafter::default();
        let empty_json = serde_json::to_string(&crafter).unwrap();
        assert!(!empty_json.contains("disciplines"));
        assert_eq!(
            serde_json::from_str::<Crafter>(&empty_json).unwrap(),
            crafter
        );

        let reg = RulesRegistry::builtin();
        crafter
            .disciplines
            .practise(crate::DISCIPLINE_HAIRSTYLING, 4, reg)
            .unwrap();
        assert!(crafter.valid(0, 1, 0));
        let full_json = serde_json::to_string(&crafter).unwrap();
        assert!(full_json.contains(r#""disciplines":{"5":4}"#));
        assert_eq!(
            serde_json::from_str::<Crafter>(&full_json).unwrap(),
            crafter
        );

        // Unknown discipline ID in deserialized Crafter is rejected by Crafter::valid.
        let bad_json = full_json.replace(r#""5":4"#, r#""999":4"#);
        let forged: Crafter = serde_json::from_str(&bad_json).unwrap();
        assert!(!forged.valid(0, 1, 0));
    }

    proptest::proptest! {
        #![proptest_config(proptest::prelude::ProptestConfig {
            failure_persistence: None,
            ..proptest::prelude::ProptestConfig::default()
        })]
        #[test]
        fn proptest_crafter_stamina_accounting_never_leaks_or_underflows(
            actions in proptest::collection::vec(0u8..6u8, 0..160)
        ) {
            let mut crafter = Crafter::default();
            for (tick, action) in actions.into_iter().enumerate() {
                match action {
                    0 => {
                        let before = crafter.stamina();
                        if crafter.dodge().is_none() {
                            if !crafter.inventory().can_craft(ItemKind::Pot)
                                && crafter.inventory().items().len() + 2 <= crate::INVENTORY_SLOTS
                            {
                                let _ = crafter.inventory.add(Item::raw(ItemKind::Clay));
                                let _ = crafter.inventory.add(Item::raw(ItemKind::Reed));
                            }
                            if crafter.inventory().can_craft(ItemKind::Pot) {
                                crafter.work(Task::Craft(ItemKind::Pot), 0, tick as u64, ItemKind::Clay);
                            }
                            crafter.exert(None);
                            proptest::prop_assert_eq!(crafter.stamina().current(), before.current().saturating_add(if before.regen_delay() == 0 { crate::STAMINA_REGEN_PER_TICK } else { 0 }).min(crate::MAX_STAMINA));
                        } else {
                            crafter.exert(None);
                        }
                    }
                    1 => {
                        let before = crafter.stamina();
                        crafter.rest();
                        proptest::prop_assert_eq!(crafter.stamina(), before);
                        crafter.exert(None);
                    }
                    2 => {
                        let before = crafter.stamina();
                        if crafter.dodge().is_none() && crafter.check_dodge([1, 0]).is_ok() {
                            crafter.rest();
                            crafter.exert(Some([1, 0]));
                            proptest::prop_assert_eq!(
                                crafter.stamina().current(),
                                before.current() - DODGE_COST
                            );
                        } else {
                            crafter.exert(None);
                        }
                    }
                    3 => {
                        let before = crafter.stamina();
                        let _ = crafter.try_spend_stamina(u16::MAX);
                        proptest::prop_assert_eq!(crafter.stamina(), before);
                        crafter.exert(None);
                    }
                    _ => {
                        crafter.exert(None);
                    }
                }
                proptest::prop_assert!(crafter.stamina().valid());
                proptest::prop_assert!(crafter.valid(0, 1, tick as u64));
            }
        }
    }
}
