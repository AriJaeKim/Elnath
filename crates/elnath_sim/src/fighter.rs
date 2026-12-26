//! Per-actor combat and PvP consent state carried by [`crate::Crafter`].
//!
//! Omitted in human-readable JSON while [`Fighter::is_idle`] is true so legacy
//! saves remain byte-identical; always serialized in positional binary codecs.
use crate::action_fsm::{ACTIVE_TICKS, STARTUP_TICKS};
use crate::combat::{
    ActiveAttackContacts, CombatActionState, GUARD_BROKEN_DURATION_TICKS, MAX_ACTIVE_CONTACTS,
    POST_STAGGER_IMMUNITY_TICKS, STAGGER_DURATION_TICKS, StrikeSpec,
};
use crate::dodge::{DODGE_TICKS, MAX_DELAY_AFTER_DODGE};
use crate::hitbox::{STRIKE_RECOVERY_TICKS, StrikeWeight, Target};
use crate::terrain::Body;
use elnath_core::{MAX_PRIMITIVE_COOLDOWN_TICKS, STAMINA_REGEN_DELAY_TICKS};
use serde::{Deserialize, Serialize};

/// Baseline maximum health points for an actor.
pub const MAX_FIGHTER_HP: u32 = 1_000;
/// Baseline poise (*kuzushi*) threshold before stagger.
pub const BASE_POISE_THRESHOLD: u32 = 100;
/// Guard stance duration in 60 Hz ticks (long enough that stamina regen delay
/// returns within `MAX_DELAY_AFTER_DODGE` when the stance ends naturally).
pub const GUARD_STANCE_DURATION_TICKS: u8 = 22;
/// Longest legal post-strike recovery including heavy whiff penalty.
pub const MAX_RECOVERY_PHASE_TICKS: u8 = STRIKE_RECOVERY_TICKS + 12;

/// Final recovery ticks from which a dodge may start (`MECHANICS_LOCK.md` §4).
pub const DODGE_CANCEL_RECOVERY_TICKS: u8 = 6;
/// Longest [`Fighter::combat_recovery_ticks`]: a full stamina delay counted
/// down to the longest one an actor may hold outside combat.
pub const MAX_COMBAT_RECOVERY_TICKS: u8 = STAMINA_REGEN_DELAY_TICKS - MAX_DELAY_AFTER_DODGE;

/// Training Spirit maximum HP (`MECHANICS_LOCK.md` §4).
pub const SPIRIT_MAX_HP: u32 = 60;
/// Training Spirit poise (*kuzushi*) threshold before stagger.
pub const SPIRIT_POISE_THRESHOLD: u32 = 60;
/// Training Spirit leash radius from its clearing marker, in millimetres (6 m).
pub const SPIRIT_LEASH_MM: i64 = 6_000;
/// Training Spirit approach speed per 60 Hz tick, in millimetres (60 mm/tick).
pub const SPIRIT_APPROACH_SPEED_MM: i32 = 60;
/// Training Spirit engagement range to begin its telegraph, in millimetres (2 m).
pub const SPIRIT_ENGAGE_RANGE_MM: i64 = 2_000;
/// Training Spirit warning telegraph duration, in 60 Hz ticks.
pub const SPIRIT_TELEGRAPH_TICKS: u8 = 30;
/// Training Spirit strike damage per active check.
pub const SPIRIT_DAMAGE: u32 = 20;
/// Training Spirit strike poise damage.
pub const SPIRIT_POISE_DAMAGE: u32 = 35;
/// Training Spirit post-strike recovery duration, in 60 Hz ticks.
pub const SPIRIT_RECOVERY_TICKS: u8 = 45;

/// Queued melee strike winding up during [`CombatActionState::Startup`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PendingStrike {
    pub attack_id: u32,
    pub weight: StrikeWeight,
    pub target: Option<Target>,
    pub aim: [i16; 2],
}

impl PendingStrike {
    pub fn valid(&self) -> bool {
        self.attack_id > 0 && (self.target.is_some() || self.aim != [0, 0])
    }
}

/// Lifecycle phase of the optional Training Spirit opponent (`MECHANICS_LOCK.md` §4).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum SpiritPhase {
    #[default]
    Approach,
    Telegraph {
        remaining_ticks: u8,
        facing: [i16; 2],
    },
    Active {
        facing: [i16; 2],
        attack_id: u32,
    },
    Recovery {
        remaining_ticks: u8,
    },
}

/// Persistent Class-A state of an awake Training Spirit encounter (`MECHANICS_LOCK.md` §4).
///
/// Carried as `Option<TrainingSpirit>` on [`Fighter`] so idle/asleep encounters
/// add zero bytes in human-readable JSON saves while surviving mid-fight saves.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TrainingSpirit {
    /// Grounded clearing marker where the spirit spawns and leashes within 6 m.
    pub marker: Body,
    /// Grounded clearing entrance where the actor resets on defeat.
    pub entrance: Body,
    /// Current grounded spirit body.
    pub body: Body,
    pub hp: u32,
    pub max_hp: u32,
    pub poise_damage: u32,
    pub poise_threshold: u32,
    pub combo_hits: u8,
    pub post_stagger_immunity_ticks: u8,
    pub staggered_ticks: u8,
    pub phase: SpiritPhase,
    pub active_contacts: ActiveAttackContacts,
    pub next_attack_id: u32,
}

impl TrainingSpirit {
    /// Construct a fresh awake Training Spirit at `marker` for an encounter
    /// whose defeat entrance is `entrance`.
    pub const fn awake(marker: Body, entrance: Body) -> Self {
        Self {
            marker,
            entrance,
            body: marker,
            hp: SPIRIT_MAX_HP,
            max_hp: SPIRIT_MAX_HP,
            poise_damage: 0,
            poise_threshold: SPIRIT_POISE_THRESHOLD,
            combo_hits: 0,
            post_stagger_immunity_ticks: 0,
            staggered_ticks: 0,
            phase: SpiritPhase::Approach,
            active_contacts: ActiveAttackContacts::empty(),
            next_attack_id: 0,
        }
    }

    /// Strict structural validation used by [`Fighter::valid`].
    pub fn valid(&self) -> bool {
        if self.max_hp != SPIRIT_MAX_HP || self.hp == 0 || self.hp > self.max_hp {
            return false;
        }
        if self.poise_threshold != SPIRIT_POISE_THRESHOLD
            || self.poise_damage > self.poise_threshold
            || self.staggered_ticks > STAGGER_DURATION_TICKS
            || self.post_stagger_immunity_ticks > POST_STAGGER_IMMUNITY_TICKS
            // Every combo hit costs a spirit at least 1 HP, and it never heals.
            || u32::from(self.combo_hits) > self.max_hp - self.hp
        {
            return false;
        }
        match self.phase {
            SpiritPhase::Approach => self.active_contacts == ActiveAttackContacts::empty(),
            SpiritPhase::Telegraph {
                remaining_ticks,
                facing,
            } => {
                (1..=SPIRIT_TELEGRAPH_TICKS).contains(&remaining_ticks)
                    && facing != [0, 0]
                    && self.active_contacts == ActiveAttackContacts::empty()
            }
            SpiritPhase::Active { facing, attack_id } => {
                facing != [0, 0]
                    && attack_id > 0
                    && attack_id <= self.next_attack_id
                    && self.active_contacts.attack_id == Some(attack_id)
                    && valid_contacts(&self.active_contacts)
            }
            SpiritPhase::Recovery { remaining_ticks } => {
                (1..=SPIRIT_RECOVERY_TICKS).contains(&remaining_ticks)
                    && self.active_contacts == ActiveAttackContacts::empty()
            }
        }
    }
}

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
    #[serde(default)]
    pub phase_ticks: u8,
    #[serde(default)]
    pub next_attack_id: u32,
    #[serde(default)]
    pub pending_strike: Option<PendingStrike>,
    #[serde(default)]
    pub training_spirit: Option<TrainingSpirit>,
    /// Ticks until a stamina delay left by combat is one an idle actor may
    /// hold. Keeps the fighter in the save until then. Blocks nothing.
    #[serde(default)]
    pub combat_recovery_ticks: u8,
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
            phase_ticks: 0,
            next_attack_id: 0,
            pending_strike: None,
            training_spirit: None,
            combat_recovery_ticks: 0,
        }
    }
}

impl Fighter {
    /// Whether a Training Spirit encounter is under way.
    pub fn has_training_spirit(&self) -> bool {
        self.training_spirit.is_some()
    }

    /// Why this fighter has no control of their body, if they have none.
    pub(crate) fn check_control(&self) -> Result<(), &'static str> {
        match self.action {
            CombatActionState::Staggered { .. } => Err("Staggered"),
            CombatActionState::GuardBroken { .. } => Err("Guard broken"),
            _ => Ok(()),
        }
    }

    /// Whether a dodge may start: from ready, or late in a strike's recovery.
    pub(crate) fn check_evade(&self) -> Result<(), &'static str> {
        self.check_control()?;
        match self.action {
            CombatActionState::Startup | CombatActionState::Active => Err("Already mid-strike"),
            CombatActionState::Recovery { .. }
                if self.phase_ticks > DODGE_CANCEL_RECOVERY_TICKS =>
            {
                Err("Still recovering from a strike")
            }
            CombatActionState::Guard { .. } => Err("Already guarding"),
            _ => Ok(()),
        }
    }

    /// End an encounter on victory, defeat, leash break or exit: full HP and
    /// poise, no spirit and no timers. Only PvP consent outlives it.
    pub(crate) fn reset_encounter(&mut self) {
        *self = Self {
            pvp_opted_in: self.pvp_opted_in,
            duel_id: self.duel_id,
            ..Self::default()
        };
    }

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
        if self.duel_id == Some(0)
            || self.cooldown_ticks > MAX_PRIMITIVE_COOLDOWN_TICKS
            || self.combat_recovery_ticks > MAX_COMBAT_RECOVERY_TICKS
        {
            return false;
        }
        if self.training_spirit.is_some_and(|spirit| !spirit.valid()) {
            return false;
        }
        match self.action {
            CombatActionState::Neutral => {
                self.phase_ticks == 0
                    && self.pending_strike.is_none()
                    && self.active_strike.is_none()
                    && self.active_contacts == ActiveAttackContacts::empty()
            }
            CombatActionState::Startup => {
                (1..=STARTUP_TICKS).contains(&self.phase_ticks)
                    && self
                        .pending_strike
                        .is_some_and(|ps| ps.valid() && ps.attack_id <= self.next_attack_id)
                    && self.active_strike.is_none()
                    && self.active_contacts == ActiveAttackContacts::empty()
            }
            CombatActionState::Recovery { .. } => {
                (1..=MAX_RECOVERY_PHASE_TICKS).contains(&self.phase_ticks)
                    && self.pending_strike.is_none()
                    && self.active_strike.is_none()
                    && self.active_contacts == ActiveAttackContacts::empty()
            }
            CombatActionState::Active => {
                (1..=ACTIVE_TICKS).contains(&self.phase_ticks)
                    && self.pending_strike.is_none()
                    && self.active_strike.is_some_and(|spec| {
                        spec.is_valid()
                            && self.active_contacts.attack_id == Some(spec.attack_id)
                            && valid_contacts(&self.active_contacts)
                    })
            }
            CombatActionState::Guard { facing, .. } => {
                facing != [0, 0]
                    && self.phase_ticks <= GUARD_STANCE_DURATION_TICKS
                    && self.pending_strike.is_none()
                    && self.active_strike.is_none()
                    && self.active_contacts == ActiveAttackContacts::empty()
            }
            CombatActionState::Dodge { offset } => {
                offset < DODGE_TICKS
                    && self.phase_ticks == 0
                    && self.pending_strike.is_none()
                    && self.active_strike.is_none()
                    && self.active_contacts == ActiveAttackContacts::empty()
            }
            CombatActionState::GuardBroken { remaining_ticks } => {
                (1..=GUARD_BROKEN_DURATION_TICKS).contains(&remaining_ticks)
                    && self.phase_ticks == 0
                    && self.pending_strike.is_none()
                    && self.active_strike.is_none()
                    && self.active_contacts == ActiveAttackContacts::empty()
            }
            CombatActionState::Staggered { remaining_ticks } => {
                (1..=STAGGER_DURATION_TICKS).contains(&remaining_ticks)
                    && self.phase_ticks == 0
                    && self.pending_strike.is_none()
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
