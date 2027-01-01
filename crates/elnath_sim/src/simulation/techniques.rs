//! Skill Forge technique belt seam (`InscribeScroll` and `UseTechnique`).
use super::*;
use crate::craft::MAX_TECHNIQUE_BELT_SLOTS;
use elnath_core::Maker;
use elnath_core::skill_forge::{
    Catalyst, CompiledSkill, Delivery, FollowUp, Footwork, SkillRecipe, TechniqueScroll, Trigger,
    compile_skill,
};
use elnath_core::specialization::discipline_dedication_level;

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
    sim: &Simulation,
    actor: usize,
    belt: u8,
    delivery: Delivery,
    footwork: Footwork,
    trigger: Trigger,
    catalyst: Catalyst,
    follow_up: FollowUp,
) -> Result<(), &'static str> {
    if usize::from(belt) >= MAX_TECHNIQUE_BELT_SLOTS {
        return Err("Technique belt slot out of range");
    }
    // Option A rev-0 gate: legacy simulations keep refusing the intent.
    if sim.living_rev() == 0 {
        return Err(NOT_YET_IMPLEMENTED);
    }
    let registry = RulesRegistry::builtin();
    let recipe = SkillRecipe::from_slots(delivery, footwork, trigger, catalyst, follow_up);
    let skill =
        compile_skill(&recipe, registry).map_err(|_| "Those technique parts cannot be combined")?;
    let crafter = &sim.state.crafters[actor];
    crafter.fighter().check_control()?;
    if !sim.terrain.obstacles.near(
        BuildingKind::Forge,
        sim.state.actors[actor].position,
        STATION_REACH_MM,
    ) {
        return Err("No workshop for that within reach");
    }
    if let Some(need) = skill.required_discipline
        && discipline_dedication_level(crafter.disciplines(), need.discipline, registry)
            < need.min_level
    {
        return Err("Discipline level too low for that catalyst");
    }
    Ok(())
}

pub(super) fn check_use(
    sim: &Simulation,
    actor: usize,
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
    // Option A rev-0 gate: legacy simulations keep refusing the intent.
    if sim.living_rev() == 0 {
        return Err(NOT_YET_IMPLEMENTED);
    }
    let skill = equipped(&sim.state.crafters[actor], belt)?;
    melee::check_technique(sim, actor, &skill, target, aim)
}

/// Compile the scroll in slot `belt`.
pub(super) fn equipped(crafter: &Crafter, belt: u8) -> Result<CompiledSkill, &'static str> {
    crafter
        .belt()
        .get(usize::from(belt))
        .ok_or("Technique belt slot is empty")?
        .validate(RulesRegistry::builtin())
        .map_err(|_| "Technique scroll is not valid")
}

/// Write a checked scroll onto the belt, over whatever the slot held.
#[allow(clippy::too_many_arguments)]
pub(super) fn apply_inscribe(
    actor: usize,
    crafter: &mut Crafter,
    tick: u64,
    belt: u8,
    delivery: Delivery,
    footwork: Footwork,
    trigger: Trigger,
    catalyst: Catalyst,
    follow_up: FollowUp,
) {
    let recipe = SkillRecipe::from_slots(delivery, footwork, trigger, catalyst, follow_up);
    let scroll =
        TechniqueScroll::inscribe(recipe, Maker::Actor(actor), tick, RulesRegistry::builtin())
            .expect("check_inscribe compiled this recipe");
    crafter
        .belt_mut()
        .set(usize::from(belt), Some(scroll))
        .expect("check_inscribe bounded this slot");
}

/// Throw the checked technique in slot `belt`.
pub(super) fn apply_use(
    crafter: &mut Crafter,
    actor_pos: PositionMm,
    residents: &[Resident],
    belt: u8,
    target: Option<Target>,
    aim: [i16; 2],
) {
    if let Ok(skill) = equipped(crafter, belt) {
        melee::apply_technique(crafter, actor_pos, residents, &skill, target, aim);
    }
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
