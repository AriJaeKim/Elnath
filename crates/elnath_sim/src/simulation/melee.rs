//! Melee combat seam (`UseSkill` + per-tick simultaneous resolution hook).
use super::{duels::Duels, sanctuary::Sanctuary, *};
use crate::combat::CombatActionState;
use crate::fighter::{BASE_POISE_THRESHOLD, MAX_FIGHTER_HP};

/// Owner-visible combatant state summary for Wave 1 `N0` protocol wiring.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FighterView {
    pub hp: u32,
    pub max_hp: u32,
    pub poise_damage: u32,
    pub poise_threshold: u32,
    pub action: CombatActionState,
    pub cooldown_ticks: u16,
    pub pvp_opted_in: bool,
    pub duel_id: Option<u64>,
    pub in_sanctuary: bool,
}

impl Default for FighterView {
    fn default() -> Self {
        Self {
            hp: MAX_FIGHTER_HP,
            max_hp: MAX_FIGHTER_HP,
            poise_damage: 0,
            poise_threshold: BASE_POISE_THRESHOLD,
            action: CombatActionState::Neutral,
            cooldown_ticks: 0,
            pvp_opted_in: false,
            duel_id: None,
            in_sanctuary: false,
        }
    }
}

pub(super) fn check(
    sim: &Simulation,
    _actor: usize,
    skill: SkillPrimitiveId,
    target: Option<Target>,
    aim: [i16; 2],
) -> Result<(), &'static str> {
    if RulesRegistry::builtin().primitive(skill).is_none() {
        return Err("Unknown skill primitive");
    }
    if target.is_none() && aim == [0; 2] {
        return Err("Skill aim needs a direction");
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

pub(super) fn apply(
    _actor: usize,
    _crafter: &mut Crafter,
    _skill: SkillPrimitiveId,
    _target: Option<Target>,
    _aim: [i16; 2],
) {
}

/// Per-tick combat resolution hook invoked after the actor loop and before residents.
pub(super) fn resolve(
    _actors: &mut [Body],
    _crafters: &mut [Crafter],
    _sanctuary: &Sanctuary,
    _duels: &mut Duels,
    _tick: u64,
) {
}

pub fn view(crafter: &Crafter, in_sanctuary: bool) -> FighterView {
    let f = crafter.fighter();
    FighterView {
        hp: f.hp,
        max_hp: f.max_hp,
        poise_damage: f.poise_damage,
        poise_threshold: f.poise_threshold,
        action: f.action,
        cooldown_ticks: f.cooldown_ticks,
        pvp_opted_in: f.pvp_opted_in,
        duel_id: f.duel_id,
        in_sanctuary,
    }
}
