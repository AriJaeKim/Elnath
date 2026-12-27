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
use crate::hitbox::{HEAVY_HITSTOP_TICKS, STRIKE_RECOVERY_TICKS, StrikeWeight, Target};
use crate::terrain::Body;
use elnath_core::skill_forge::MAX_HITSTOP_TICKS;
use elnath_core::skill_forge::{
    Catalyst, CompiledSkill, Delivery, FollowUp, Footwork, SkillRecipe, SkillWeight, Trigger,
    compile_skill,
};
use elnath_core::{MAX_PRIMITIVE_COOLDOWN_TICKS, RulesRegistry, STAMINA_REGEN_DELAY_TICKS};
use serde::{Deserialize, Serialize};

/// Baseline maximum health points for an actor.
pub const MAX_FIGHTER_HP: u32 = 1_000;
/// Baseline poise (*kuzushi*) threshold before stagger.
pub const BASE_POISE_THRESHOLD: u32 = 100;
/// Guard stance duration in 60 Hz ticks. Provisional, not from §4. A stamina
/// delay that outlasts it is held by [`Fighter::combat_recovery_ticks`].
pub const GUARD_STANCE_DURATION_TICKS: u8 = 22;
/// Longest legal post-strike recovery including heavy whiff penalty.
pub const MAX_RECOVERY_PHASE_TICKS: u8 = STRIKE_RECOVERY_TICKS + 12;
/// Ordinary strike damage matching `MECHANICS_LOCK.md` §4 and `hitbox.rs`.
const LIGHT_STRIKE_DAMAGE: u32 = 10;
const HEAVY_STRIKE_DAMAGE: u32 = 15;

/// Final recovery ticks from which a dodge may start (`MECHANICS_LOCK.md` §4:
/// 6 at 30 Hz).
pub const DODGE_CANCEL_RECOVERY_TICKS: u8 = 12;
/// Longest [`Fighter::combat_recovery_ticks`]: a full stamina delay counted
/// down to the longest one an actor may hold outside combat.
pub const MAX_COMBAT_RECOVERY_TICKS: u8 = STAMINA_REGEN_DELAY_TICKS - MAX_DELAY_AFTER_DODGE;

/// Longest hold any contact sets: a heavy strike's or the longest technique's.
pub const LONGEST_HITSTOP_TICKS: u8 = if HEAVY_HITSTOP_TICKS > MAX_HITSTOP_TICKS {
    HEAVY_HITSTOP_TICKS
} else {
    MAX_HITSTOP_TICKS
};

/// Training Spirit maximum HP (`MECHANICS_LOCK.md` §4).
pub const SPIRIT_MAX_HP: u32 = 60;
/// Training Spirit poise (*kuzushi*) threshold before stagger.
pub const SPIRIT_POISE_THRESHOLD: u32 = 60;
/// Training Spirit leash radius from its clearing marker, in millimetres (6 m).
pub const SPIRIT_LEASH_MM: i64 = 6_000;
/// Training Spirit approach speed per 60 Hz tick, in millimetres (§4: 60 mm at
/// 30 Hz, or 1.8 m/s).
pub const SPIRIT_APPROACH_SPEED_MM: i32 = 30;
/// Training Spirit engagement range to begin its telegraph, in millimetres (2 m).
pub const SPIRIT_ENGAGE_RANGE_MM: i64 = 2_000;
/// Training Spirit warning telegraph duration, in 60 Hz ticks (§4: 30 at 30 Hz).
pub const SPIRIT_TELEGRAPH_TICKS: u8 = 60;
/// Training Spirit strike damage per active check.
pub const SPIRIT_DAMAGE: u32 = 20;
/// Training Spirit strike poise damage.
pub const SPIRIT_POISE_DAMAGE: u32 = 35;
/// Training Spirit post-strike recovery duration, in 60 Hz ticks (§4: 45 at 30 Hz).
pub const SPIRIT_RECOVERY_TICKS: u8 = 90;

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

/// The compiled technique behind the strike a fighter is throwing.
///
/// Kept beside the strike so a tick reads its timing without compiling again,
/// and so replacing the scroll mid-swing cannot change the swing. The five
/// slots let [`Fighter::valid`] derive every number again on restore.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TechniqueSwing {
    pub delivery: Delivery,
    pub footwork: Footwork,
    pub trigger: Trigger,
    pub catalyst: Catalyst,
    pub follow_up: FollowUp,
    pub startup_ticks: u8,
    pub active_ticks: u8,
    pub recovery_ticks: u8,
    /// Recovery ticks, from its start, in which no dodge may start.
    pub dodge_lock_ticks: u8,
    /// The strike without its attack id and facing, which are both zero here.
    pub strike: StrikeSpec,
}

impl TechniqueSwing {
    /// The swing `skill` compiles to. Guard cost, pushback and hyper armor are
    /// not compiled, so they come from the ordinary strike of the same weight.
    pub fn from_compiled(skill: &CompiledSkill) -> Self {
        let preset = match skill.weight {
            SkillWeight::Light => StrikeSpec::light(0, [0, 0]),
            SkillWeight::Heavy => StrikeSpec::heavy(0, [0, 0]),
        };
        Self {
            delivery: skill.delivery,
            footwork: skill.footwork,
            trigger: skill.trigger,
            catalyst: skill.catalyst,
            follow_up: skill.follow_up,
            startup_ticks: skill.startup_ticks,
            active_ticks: skill.active_ticks,
            recovery_ticks: skill.recovery_ticks,
            dodge_lock_ticks: skill.dodge_cancel_lock_ticks,
            strike: StrikeSpec {
                reach_mm: skill.reach_mm,
                cos_half_permille: skill.cos_half_permille,
                rise_mm: skill.rise_mm,
                base_damage: u32::from(skill.base_damage),
                poise_damage: u32::from(skill.poise_damage),
                hitstun_ticks: skill.stagger_ticks,
                hitstop_ticks: skill.hitstop_ticks,
                // The compiled recovery already is the whole recovery.
                whiff_extra_recovery_ticks: 0,
                ..preset
            },
        }
    }

    /// The strike as thrown.
    pub fn spec(&self, attack_id: u32, facing: [i16; 2]) -> StrikeSpec {
        StrikeSpec {
            attack_id,
            facing,
            ..self.strike
        }
    }

    /// Whether the five slots still compile to exactly these numbers.
    fn valid(&self) -> bool {
        let recipe = SkillRecipe::from_slots(
            self.delivery,
            self.footwork,
            self.trigger,
            self.catalyst,
            self.follow_up,
        );
        compile_skill(&recipe, RulesRegistry::builtin())
            .is_ok_and(|skill| Self::from_compiled(&skill) == *self)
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
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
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
    /// Set from the start to the end of a strike thrown by a technique.
    #[serde(default)]
    pub technique: Option<TechniqueSwing>,
    /// Ticks this actor's action stays frozen after a contact. Each side of a
    /// contact holds its own count, so one can be released before the other.
    #[serde(default)]
    pub hitstop_ticks: u8,
    /// The same for the Training Spirit. Zero without one.
    #[serde(default)]
    pub spirit_hitstop_ticks: u8,
}

/// JSON omits an absent `technique` and zero hitstop, so other fights save as
/// they did before those fields. Positional codecs always carry every field.
impl Serialize for Fighter {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        let positional = !s.is_human_readable();
        let include_technique = positional || self.technique.is_some();
        let include_hitstop = positional || self.hitstop_ticks > 0;
        let include_spirit_hitstop = positional || self.spirit_hitstop_ticks > 0;
        let mut out = s.serialize_struct(
            "Fighter",
            17 + usize::from(include_technique)
                + usize::from(include_hitstop)
                + usize::from(include_spirit_hitstop),
        )?;
        out.serialize_field("hp", &self.hp)?;
        out.serialize_field("max_hp", &self.max_hp)?;
        out.serialize_field("poise_damage", &self.poise_damage)?;
        out.serialize_field("poise_threshold", &self.poise_threshold)?;
        out.serialize_field("combo_hits", &self.combo_hits)?;
        out.serialize_field(
            "post_stagger_immunity_ticks",
            &self.post_stagger_immunity_ticks,
        )?;
        out.serialize_field("action", &self.action)?;
        out.serialize_field("active_strike", &self.active_strike)?;
        out.serialize_field("active_contacts", &self.active_contacts)?;
        out.serialize_field("cooldown_ticks", &self.cooldown_ticks)?;
        out.serialize_field("pvp_opted_in", &self.pvp_opted_in)?;
        out.serialize_field("duel_id", &self.duel_id)?;
        out.serialize_field("phase_ticks", &self.phase_ticks)?;
        out.serialize_field("next_attack_id", &self.next_attack_id)?;
        out.serialize_field("pending_strike", &self.pending_strike)?;
        out.serialize_field("training_spirit", &self.training_spirit)?;
        out.serialize_field("combat_recovery_ticks", &self.combat_recovery_ticks)?;
        if include_technique {
            out.serialize_field("technique", &self.technique)?;
        }
        if include_hitstop {
            out.serialize_field("hitstop_ticks", &self.hitstop_ticks)?;
        }
        if include_spirit_hitstop {
            out.serialize_field("spirit_hitstop_ticks", &self.spirit_hitstop_ticks)?;
        }
        out.end()
    }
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
            technique: None,
            hitstop_ticks: 0,
            spirit_hitstop_ticks: 0,
        }
    }
}

impl Fighter {
    /// Whether a Training Spirit encounter is under way.
    pub fn has_training_spirit(&self) -> bool {
        self.training_spirit.is_some()
    }

    /// Resolve the same strike on activation and when validating a saved swing.
    pub(crate) fn strike_spec(
        &self,
        weight: StrikeWeight,
        attack_id: u32,
        facing: [i16; 2],
    ) -> StrikeSpec {
        if let Some(technique) = self.technique {
            return technique.spec(attack_id, facing);
        }
        match weight {
            StrikeWeight::Light => StrikeSpec {
                base_damage: LIGHT_STRIKE_DAMAGE,
                ..StrikeSpec::light(attack_id, facing)
            },
            StrikeWeight::Heavy => StrikeSpec {
                base_damage: HEAVY_STRIKE_DAMAGE,
                ..StrikeSpec::heavy(attack_id, facing)
            },
        }
    }

    pub(crate) fn startup_ticks(&self) -> u8 {
        self.technique.map_or(STARTUP_TICKS, |t| t.startup_ticks)
    }

    pub(crate) fn active_ticks(&self) -> u8 {
        self.technique.map_or(ACTIVE_TICKS, |t| t.active_ticks)
    }

    /// Strike recovery before any whiff penalty.
    pub(crate) fn recovery_ticks(&self) -> u8 {
        self.technique
            .map_or(STRIKE_RECOVERY_TICKS, |t| t.recovery_ticks)
    }

    /// Drop the strike under way, whatever started it.
    pub(crate) fn clear_strike(&mut self) {
        self.pending_strike = None;
        self.active_strike = None;
        self.active_contacts = ActiveAttackContacts::empty();
        self.technique = None;
    }

    /// Why this fighter has no control of their body, if they have none.
    pub(crate) fn check_control(&self) -> Result<(), &'static str> {
        match self.action {
            CombatActionState::Staggered { .. } => Err("Staggered"),
            CombatActionState::GuardBroken { .. } => Err("Guard broken"),
            _ => Ok(()),
        }
    }

    /// A frozen actor starts nothing. Walking is not an action and goes on.
    pub(crate) fn check_hitstop(&self) -> Result<(), &'static str> {
        if self.hitstop_ticks > 0 {
            Err("Held by hitstop")
        } else {
            Ok(())
        }
    }

    /// Lengthen a hold to what this tick's contacts ask for, never adding up.
    pub(crate) fn hold(count: &mut u8, contact_ticks: u8) {
        *count = (*count).max(contact_ticks.min(LONGEST_HITSTOP_TICKS));
    }

    /// Use up one tick of each hold. Returns whether the actor and their spirit
    /// were frozen on it.
    pub(crate) fn spend_hitstop(&mut self) -> [bool; 2] {
        [&mut self.hitstop_ticks, &mut self.spirit_hitstop_ticks].map(|count| {
            let held = *count > 0;
            *count = count.saturating_sub(1);
            held
        })
    }

    /// Whether a new strike or guard may cut the current action short. An
    /// ordinary strike recovers in full. Techniques bring their own cooldown.
    pub(crate) fn check_recovered(&self) -> Result<(), &'static str> {
        match self.action {
            CombatActionState::Recovery { .. }
                if self.technique.is_none() && self.phase_ticks > 1 =>
            {
                Err("Still recovering from a strike")
            }
            _ => Ok(()),
        }
    }

    /// Whether a dodge may start: from ready, or late in a strike's recovery.
    pub(crate) fn check_evade(&self) -> Result<(), &'static str> {
        self.check_control()?;
        match self.action {
            CombatActionState::Startup | CombatActionState::Active => Err("Already mid-strike"),
            CombatActionState::Recovery { .. }
                if self.phase_ticks
                    > self.technique.map_or(DODGE_CANCEL_RECOVERY_TICKS, |t| {
                        t.recovery_ticks.saturating_sub(t.dodge_lock_ticks)
                    }) =>
            {
                Err("Still recovering from a strike")
            }
            CombatActionState::Guard { .. } => Err("Already guarding"),
            _ => self.check_hitstop(),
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
            || self.hitstop_ticks > LONGEST_HITSTOP_TICKS
            || self.spirit_hitstop_ticks > LONGEST_HITSTOP_TICKS
            || (self.spirit_hitstop_ticks > 0 && self.training_spirit.is_none())
        {
            return false;
        }
        if self.training_spirit.is_some_and(|spirit| !spirit.valid()) {
            return false;
        }
        if let Some(technique) = self.technique {
            let striking = match self.action {
                CombatActionState::Startup => self
                    .pending_strike
                    .is_some_and(|strike| strike.weight == technique.strike.weight),
                CombatActionState::Active | CombatActionState::Recovery { .. } => true,
                _ => false,
            };
            if !striking || !technique.valid() {
                return false;
            }
        }
        match self.action {
            CombatActionState::Neutral => {
                self.phase_ticks == 0
                    && self.pending_strike.is_none()
                    && self.active_strike.is_none()
                    && self.active_contacts == ActiveAttackContacts::empty()
            }
            CombatActionState::Startup => {
                (1..=self.startup_ticks()).contains(&self.phase_ticks)
                    && self
                        .pending_strike
                        .is_some_and(|ps| ps.valid() && ps.attack_id <= self.next_attack_id)
                    && self.active_strike.is_none()
                    && self.active_contacts == ActiveAttackContacts::empty()
            }
            CombatActionState::Recovery { .. } => {
                let longest = self
                    .technique
                    .map_or(MAX_RECOVERY_PHASE_TICKS, |t| t.recovery_ticks);
                (1..=longest).contains(&self.phase_ticks)
                    && self.pending_strike.is_none()
                    && self.active_strike.is_none()
                    && self.active_contacts == ActiveAttackContacts::empty()
            }
            CombatActionState::Active => {
                (1..=self.active_ticks()).contains(&self.phase_ticks)
                    && self.pending_strike.is_none()
                    && self.active_strike.is_some_and(|spec| {
                        spec.is_valid()
                            && spec == self.strike_spec(spec.weight, spec.attack_id, spec.facing)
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
