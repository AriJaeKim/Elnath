//! Interactive mastery crafting seam (`CraftAction` + per-tick thermal hook).
use super::*;
use elnath_core::craft_session::{Catalyst, SessionStatus, StepOption};

/// Owner-visible interactive crafting session summary for Wave 1 `N0` wiring.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MasteryView {
    pub active_recipe: Option<RecipeId>,
    pub temp_dc: i32,
    pub elapsed_ticks: u32,
    pub impurity_bp: u16,
    pub catalyst: Catalyst,
    pub status: Option<SessionStatus>,
}

pub(super) fn check(
    _sim: &Simulation,
    _actor: usize,
    recipe: RecipeId,
    _step: CraftStep,
    _option: StepOption,
    _catalyst: Catalyst,
) -> Result<(), &'static str> {
    if RulesRegistry::builtin().recipe(recipe).is_none() {
        return Err("Unknown recipe");
    }
    Err(NOT_YET_IMPLEMENTED)
}

pub(super) fn apply(
    _actor: usize,
    _crafter: &mut Crafter,
    _recipe: RecipeId,
    _step: CraftStep,
    _option: StepOption,
    _catalyst: Catalyst,
) {
}

/// Per-tick hook invoked after actor intent execution and before residents.
pub(super) fn tick(_crafters: &mut [Crafter]) {}

pub fn view(crafter: &Crafter) -> MasteryView {
    match crafter.craft_session() {
        Some(session) => MasteryView {
            active_recipe: Some(session.recipe_id),
            temp_dc: session.temp_dc,
            elapsed_ticks: session.elapsed_ticks,
            impurity_bp: session.impurity_bp,
            catalyst: session.catalyst,
            status: Some(session.status),
        },
        None => MasteryView::default(),
    }
}
