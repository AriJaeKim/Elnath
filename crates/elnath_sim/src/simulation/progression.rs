//! Progression feature seam: class advancement and discipline focus loadouts.
use super::*;
use elnath_core::specialization::{CharacterSpecialization, MAX_FOCUS_SLOTS};

/// Owner-visible progression summary for Wave 1 `N0` protocol wiring.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProgressionView {
    pub specialization: CharacterSpecialization,
}

pub(super) fn check_advance_class(
    _sim: &Simulation,
    _actor: usize,
    class: ClassId,
    _confirm: bool,
) -> Result<(), &'static str> {
    if RulesRegistry::builtin().class(class).is_none() {
        return Err("Unknown class");
    }
    Err(NOT_YET_IMPLEMENTED)
}

pub(super) fn check_set_focus(
    _sim: &Simulation,
    _actor: usize,
    slot: u8,
    discipline: Option<DisciplineId>,
) -> Result<(), &'static str> {
    if usize::from(slot) >= MAX_FOCUS_SLOTS {
        return Err("Focus slot out of range");
    }
    if discipline.is_some_and(|id| RulesRegistry::builtin().discipline(id).is_none()) {
        return Err("Unknown discipline");
    }
    Err(NOT_YET_IMPLEMENTED)
}

pub(super) fn apply_advance_class(
    _actor: usize,
    _crafter: &mut Crafter,
    _class: ClassId,
    _confirm: bool,
) {
}

pub(super) fn apply_set_focus(
    _actor: usize,
    _crafter: &mut Crafter,
    _slot: u8,
    _discipline: Option<DisciplineId>,
) {
}

pub fn view(crafter: &Crafter) -> ProgressionView {
    ProgressionView {
        specialization: crafter.specialization().clone(),
    }
}
