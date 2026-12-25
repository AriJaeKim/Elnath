//! Per-actor combat and PvP consent state carried by [`crate::Crafter`].
//!
//! Omitted in human-readable JSON while [`Fighter::is_idle`] is true so legacy
//! saves remain byte-identical; always serialized in positional binary codecs.
use crate::combat::{
    ActiveAttackContacts, CombatActionState, GUARD_BROKEN_DURATION_TICKS, MAX_ACTIVE_CONTACTS,
    STAGGER_DURATION_TICKS, StrikeSpec,
};
use crate::dodge::DODGE_TICKS;
use elnath_core::MAX_PRIMITIVE_COOLDOWN_TICKS;
use serde::{Deserialize, Serialize};

/// Baseline maximum health points for an actor.
pub const MAX_FIGHTER_HP: u32 = 1_000;
/// Baseline poise (*kuzushi*) threshold before stagger.
pub const BASE_POISE_THRESHOLD: u32 = 100;

/// Persistent combatant state attached to each actor's [`crate::Crafter`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Fighter {
    pub hp: u32,
    pub max_hp: u32,
    pub poise_damage: u32,
    pub poise_threshold: u32,
    pub combo_hits: u8,
    pub post_stagger_immunity_ticks: u8,
    pub action: CombatActionState,
    pub active_strike: Option<StrikeSpec>,
    pub active_contacts: ActiveAttackContacts,
    pub cooldown_ticks: u16,
    pub pvp_opted_in: bool,
    pub duel_id: Option<u64>,
}

impl Default for Fighter {
    fn default() -> Self {
        Self {
            hp: MAX_FIGHTER_HP,
            max_hp: MAX_FIGHTER_HP,
            poise_damage: 0,
            poise_threshold: BASE_POISE_THRESHOLD,
            combo_hits: 0,
            post_stagger_immunity_ticks: 0,
            action: CombatActionState::Neutral,
            active_strike: None,
            active_contacts: ActiveAttackContacts::empty(),
            cooldown_ticks: 0,
            pvp_opted_in: false,
            duel_id: None,
        }
    }
}

impl Fighter {
    /// True when every field is at its untouched default, allowing JSON saves
    /// to omit the `fighter` field completely.
    pub fn is_idle(&self) -> bool {
        *self == Self::default()
    }

    /// Strict structural validation used by [`crate::Crafter::valid_with_rules`].
    /// Rejects malformed or impossible combat states without silent repair.
    pub fn valid(&self) -> bool {
        if self.max_hp == 0 || self.max_hp > MAX_FIGHTER_HP || self.hp > self.max_hp {
            return false;
        }
        if self.poise_threshold == 0
            || self.poise_threshold > MAX_FIGHTER_HP
            || self.poise_damage > self.poise_threshold
        {
            return false;
        }
        if self.duel_id == Some(0) || self.cooldown_ticks > MAX_PRIMITIVE_COOLDOWN_TICKS {
            return false;
        }
        match self.action {
            CombatActionState::Neutral
            | CombatActionState::Startup
            | CombatActionState::Recovery { .. } => {
                self.active_strike.is_none()
                    && self.active_contacts == ActiveAttackContacts::empty()
            }
            CombatActionState::Active => self.active_strike.is_some_and(|spec| {
                spec.is_valid()
                    && self.active_contacts.attack_id == Some(spec.attack_id)
                    && valid_contacts(&self.active_contacts)
            }),
            CombatActionState::Guard { facing, .. } => {
                facing != [0, 0]
                    && self.active_strike.is_none()
                    && self.active_contacts == ActiveAttackContacts::empty()
            }
            CombatActionState::Dodge { offset } => {
                offset <= DODGE_TICKS
                    && self.active_strike.is_none()
                    && self.active_contacts == ActiveAttackContacts::empty()
            }
            CombatActionState::GuardBroken { remaining_ticks } => {
                (1..=GUARD_BROKEN_DURATION_TICKS).contains(&remaining_ticks)
                    && self.active_strike.is_none()
                    && self.active_contacts == ActiveAttackContacts::empty()
            }
            CombatActionState::Staggered { remaining_ticks } => {
                (1..=STAGGER_DURATION_TICKS).contains(&remaining_ticks)
                    && self.active_strike.is_none()
                    && self.active_contacts == ActiveAttackContacts::empty()
            }
        }
    }
}

fn valid_contacts(contacts: &ActiveAttackContacts) -> bool {
    let len = usize::from(contacts.len);
    if len > MAX_ACTIVE_CONTACTS {
        return false;
    }
    let active = &contacts.targets[..len];
    let sorted_unique = active.windows(2).all(|w| w[0] < w[1]);
    let zero_tail = contacts.targets[len..].iter().all(|id| id.0 == 0);
    sorted_unique && zero_tail
}
