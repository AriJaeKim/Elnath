//! Progression feature seam: class advancement, discipline focus loadouts,
//! and discipline XP awards.
use super::*;
use crate::combat::CombatActionState;
use crate::craft::Completed;
use elnath_core::specialization::{
    ActivityLock, CharacterSpecialization, DisciplineXpAward, MAX_FOCUS_SLOTS, SpecializationError,
    award_discipline_xp,
};

/// Owner-visible progression summary for Wave 1 `N0` protocol wiring.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProgressionView {
    pub specialization: CharacterSpecialization,
}

fn fighter_in_combat(fighter: &crate::Fighter) -> bool {
    fighter.action != CombatActionState::Neutral
        || fighter.active_strike.is_some()
        || fighter.duel_id.is_some()
        || fighter.has_training_spirit()
}

fn activity_lock(crafter: &Crafter) -> ActivityLock {
    ActivityLock::from_flags(
        fighter_in_combat(crafter.fighter()),
        crafter.craft_session().is_some(),
    )
}

/// Award `amount` discipline XP to `crafter`, wrapping [`award_discipline_xp`]
/// for plain completions and downstream slices (`1B` mastery crafting, `2A` combat).
pub(crate) fn award(
    crafter: &mut Crafter,
    discipline: DisciplineId,
    amount: u32,
) -> Result<DisciplineXpAward, SpecializationError> {
    let (_, disciplines) = crafter.progression_mut();
    award_discipline_xp(disciplines, discipline, amount, RulesRegistry::builtin())
}

fn discipline_for_completed(completed: Completed) -> Option<DisciplineId> {
    match completed {
        Completed::Gathered(_) => Some(crate::DISCIPLINE_FORAGING),
        Completed::Crafted(item) => RulesRegistry::builtin()
            .recipes
            .values()
            .find(|recipe| recipe.output == item.kind)
            .map(|recipe| recipe.discipline),
        Completed::Bartered(_) => None,
    }
}

/// Award 1 discipline XP for a plain gather or craft completion when opted into
/// `living_rev >= 1`. Leaves `living_rev == 0` recordings untouched.
pub(super) fn award_completed(living_rev: u8, crafter: &mut Crafter, completed: Option<Completed>) {
    if living_rev == 0 {
        return;
    }
    if let Some(discipline) = completed.and_then(discipline_for_completed) {
        let _ = award(crafter, discipline, 1);
    }
}

pub(super) fn check_advance_class(
    sim: &Simulation,
    actor: usize,
    class: ClassId,
    confirm: bool,
) -> Result<(), &'static str> {
    let registry = RulesRegistry::builtin();
    if registry.class(class).is_none() {
        return Err("Unknown class");
    }
    if sim.living_rev() == 0 {
        return Err(NOT_YET_IMPLEMENTED);
    }
    let crafter = sim.state.crafters.get(actor).ok_or("Unknown actor")?;
    let lock = activity_lock(crafter);
    let mut next = crafter.specialization().class_progress.clone();
    next.advance_class(class, crafter.disciplines(), lock, confirm, registry)
        .map(|_| ())
        .map_err(|err| err.as_str())
}

pub(super) fn check_set_focus(
    sim: &Simulation,
    actor: usize,
    slot: u8,
    discipline: Option<DisciplineId>,
) -> Result<(), &'static str> {
    let registry = RulesRegistry::builtin();
    if usize::from(slot) >= MAX_FOCUS_SLOTS {
        return Err("Focus slot out of range");
    }
    if discipline.is_some_and(|id| registry.discipline(id).is_none()) {
        return Err("Unknown discipline");
    }
    if sim.living_rev() == 0 {
        return Err(NOT_YET_IMPLEMENTED);
    }
    let crafter = sim.state.crafters.get(actor).ok_or("Unknown actor")?;
    let lock = activity_lock(crafter);
    let mut next = crafter.specialization().focus;
    next.set_slot(usize::from(slot), discipline, lock, registry)
        .map_err(|err| err.as_str())
}

pub(super) fn apply_advance_class(
    _actor: usize,
    crafter: &mut Crafter,
    class: ClassId,
    confirm: bool,
) {
    let lock = activity_lock(crafter);
    let (specialization, disciplines) = crafter.progression_mut();
    let _ = specialization.class_progress.advance_class(
        class,
        disciplines,
        lock,
        confirm,
        RulesRegistry::builtin(),
    );
}

pub(super) fn apply_set_focus(
    _actor: usize,
    crafter: &mut Crafter,
    slot: u8,
    discipline: Option<DisciplineId>,
) {
    let lock = activity_lock(crafter);
    let (specialization, _) = crafter.progression_mut();
    let _ = specialization.focus.set_slot(
        usize::from(slot),
        discipline,
        lock,
        RulesRegistry::builtin(),
    );
}

pub fn view(crafter: &Crafter) -> ProgressionView {
    ProgressionView {
        specialization: crafter.specialization().clone(),
    }
}
