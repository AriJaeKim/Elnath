//! Skill Forge technique belt seam (`InscribeScroll` and `UseTechnique`).
use super::*;
use crate::craft::MAX_TECHNIQUE_BELT_SLOTS;
use elnath_core::skill_forge::{Catalyst, Delivery, FollowUp, Footwork, Trigger};

/// Compact postcard-safe summary of one equipped technique scroll slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TechniqueSlotSummary {
    pub delivery: Delivery,
    pub footwork: Footwork,
    pub trigger: Trigger,
    pub catalyst: Catalyst,
    pub follow_up: FollowUp,
    pub scroll_digest: [u8; 32],
}

/// Owner-visible 4-slot technique belt view for Wave 1 `N0` protocol wiring.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TechniqueBeltView {
    pub slots: [Option<TechniqueSlotSummary>; MAX_TECHNIQUE_BELT_SLOTS],
}

#[allow(clippy::too_many_arguments)]
pub(super) fn check_inscribe(
    _sim: &Simulation,
    _actor: usize,
    belt: u8,
    _delivery: Delivery,
    _footwork: Footwork,
    _trigger: Trigger,
    _catalyst: Catalyst,
    _follow_up: FollowUp,
) -> Result<(), &'static str> {
    if usize::from(belt) >= MAX_TECHNIQUE_BELT_SLOTS {
        return Err("Technique belt slot out of range");
    }
    Err(NOT_YET_IMPLEMENTED)
}

pub(super) fn check_use(
    sim: &Simulation,
    _actor: usize,
    belt: u8,
    target: Option<Target>,
    aim: [i16; 2],
) -> Result<(), &'static str> {
    if usize::from(belt) >= MAX_TECHNIQUE_BELT_SLOTS {
        return Err("Technique belt slot out of range");
    }
    if target.is_none() && aim == [0; 2] {
        return Err("Technique aim needs a direction");
    }
    if let Some(target) = target {
        let valid_target = match target {
            Target::Actor(other) => other < sim.state.actors.len(),
            Target::Resident(res) => res < sim.state.residents.len(),
        };
        if !valid_target {
            return Err("Unknown target");
        }
    }
    Err(NOT_YET_IMPLEMENTED)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn apply_inscribe(
    _actor: usize,
    _crafter: &mut Crafter,
    _belt: u8,
    _delivery: Delivery,
    _footwork: Footwork,
    _trigger: Trigger,
    _catalyst: Catalyst,
    _follow_up: FollowUp,
) {
}

pub(super) fn apply_use(
    _actor: usize,
    _crafter: &mut Crafter,
    _belt: u8,
    _target: Option<Target>,
    _aim: [i16; 2],
) {
}

pub fn view(crafter: &Crafter) -> TechniqueBeltView {
    let slots = std::array::from_fn(|i| {
        crafter.belt().get(i).map(|scroll| TechniqueSlotSummary {
            delivery: scroll.recipe.delivery,
            footwork: scroll.recipe.footwork,
            trigger: scroll.recipe.trigger,
            catalyst: scroll.recipe.catalyst,
            follow_up: scroll.recipe.follow_up,
            scroll_digest: scroll.scroll_digest,
        })
    });
    TechniqueBeltView { slots }
}
