//! Deterministic 4-phase simultaneous combat resolver on the 60 Hz tick.
//!
//! Pure integer arithmetic only (no `f32`/`f64`), canonical `ActorId` ordering
//! (no `HashMap`/`HashSet`), panic-free over extreme inputs, and reusable
//! [`CombatScratch`] buffers for zero-allocation steady-state ticks.
//!
//! # Resolution Phases
//! 1. **Movement & Spacing (*Maai*):** Simultaneously apply tick movement deltas,
//!    check sanctuary and PvP duel consent gates (`MECHANICS_LOCK.md` §4), test
//!    pure-integer swing geometry, and classify contact spacing into
//!    [`SpacingClass::SweetSpot`] (60%–95% of reach), [`SpacingClass::Jam`]
//!    (`< 35%`), or [`SpacingClass::Standard`]. Active strikes without valid
//!    contact incur `whiff_extra_recovery_ticks`.
//! 2. **Active Hitbox Intersection & Clash/Trade Arbitration:** Resolve
//!    simultaneous mutual hit pairs (`A -> B` and `B -> A`) symmetrically so
//!    outcomes never depend on actor ID or slice order. Classify
//!    [`HitClassification::CounterHit`], [`HitClassification::PunishCounter`],
//!    [`HitClassification::ArmoredTrade`], or mutual [`CombatEvent::Clash`].
//! 3. **Defense, Guard Economy & Perfect Evade:** Resolve dodge i-frames
//!    (`2..=4` [`CombatEvent::PerfectEvade`] with `+120` stamina refund and
//!    `riposte_ready`, `5..=7` [`CombatEvent::StandardEvade`]), frontal
//!    [`CombatEvent::Blocked`] (`guard_ticks <= 4` Just Guard with 0 chip, `-2`
//!    blockstun, and halved stamina drain), [`CombatEvent::GuardBroken`]
//!    (`24` ticks when stamina < cost), and exhausted guard penalties (`+4`
//!    blockstun and doubled chip).
//! 4. **Damage, Poise (*Kuzushi*), Combo Proration & Post-Stagger Immunity:**
//!    Apply integer combo proration `[1000, 850, 700, 550, 400]` permille,
//!    `-2` hitstun decay per consecutive combo hit, cumulative poise break into
//!    [`CombatEvent::Staggered`] with `>= 6` ticks of post-stagger immunity,
//!    and integer `pushback_mm` on hit and block.

use crate::dodge::INVULNERABLE_OFFSETS;
use crate::hitbox::{
    CAPSULE_HALF_SEGMENT_MM, CAPSULE_RADIUS_MM, FULL_CIRCLE_COS_PERMILLE, GUARD_IMPACT_DIVISOR,
    HALF_CIRCLE_COS_PERMILLE, HEAVY_FLINCH_TICKS, HEAVY_HITSTOP_TICKS, LIGHT_FLINCH_TICKS,
    LIGHT_HITSTOP_TICKS, MAX_SWING_REACH_MM, MAX_SWING_RISE_MM, STRIKE_COS_PERMILLE,
    STRIKE_REACH_MM, StrikeWeight,
};
use crate::{Dodge, PositionMm};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::ops::RangeInclusive;

/// Fixed-point thousandths scale used across geometry, spacing, and damage.
pub const PERMILLE_SCALE: u32 = 1_000;
const PERMILLE_I128: i128 = 1_000;

/// *Maai* inner jam threshold: strictly below 35% of reach.
pub const MAAI_JAM_MAX_PERMILLE: u32 = 350;
/// *Maai* sweet-spot lower bound: 60% of reach (inclusive).
pub const MAAI_SWEET_SPOT_MIN_PERMILLE: u32 = 600;
/// *Maai* sweet-spot upper bound: 95% of reach (inclusive).
pub const MAAI_SWEET_SPOT_MAX_PERMILLE: u32 = 950;

/// Damage and poise multipliers by *maai* spacing class, in permille.
pub const SWEET_SPOT_DAMAGE_PERMILLE: u32 = 1_150;
pub const SWEET_SPOT_POISE_PERMILLE: u32 = 1_200;
pub const JAM_DAMAGE_PERMILLE: u32 = 750;
pub const JAM_POISE_PERMILLE: u32 = 700;

/// Damage, poise, and hitstun bonuses for counter and punish-counter hits.
pub const COUNTER_HIT_DAMAGE_PERMILLE: u32 = 1_200;
pub const COUNTER_HIT_POISE_PERMILLE: u32 = 1_250;
pub const COUNTER_HIT_HITSTUN_BONUS_TICKS: u8 = 3;

pub const PUNISH_COUNTER_DAMAGE_PERMILLE: u32 = 1_300;
pub const PUNISH_COUNTER_POISE_PERMILLE: u32 = 1_350;
pub const PUNISH_COUNTER_HITSTUN_BONUS_TICKS: u8 = 5;

/// Minimum equal pushback applied to both actors on a mutual blade clash.
pub const CLASH_MIN_PUSHBACK_MM: u32 = 450;

/// Dodge motion offsets (0-indexed) granting Perfect Evade vs Standard Evade.
/// Together `4..=15` match `dodge::INVULNERABLE_OFFSETS`.
pub const PERFECT_EVADE_OFFSETS: RangeInclusive<u8> = 4..=9;
pub const STANDARD_EVADE_OFFSETS: RangeInclusive<u8> = 10..=15;
const _: () = assert!(
    *PERFECT_EVADE_OFFSETS.start() == *INVULNERABLE_OFFSETS.start()
        && *PERFECT_EVADE_OFFSETS.end() + 1 == *STANDARD_EVADE_OFFSETS.start()
        && *STANDARD_EVADE_OFFSETS.end() == *INVULNERABLE_OFFSETS.end()
);
/// Stamina refunded on a Perfect Evade (clamped to `max_stamina`).
pub const PERFECT_EVADE_STAMINA_REFUND: u16 = 120;

/// Maximum `guard_ticks` that qualifies as a Just Guard.
pub const JUST_GUARD_MAX_TICKS: u8 = 4;
/// Blockstun reduction on Just Guard, in ticks.
pub const JUST_GUARD_BLOCKSTUN_REDUCTION_TICKS: u8 = 2;
/// Guard stamina drain multiplier on Just Guard, in permille (50%).
pub const JUST_GUARD_STAMINA_PERMILLE: u16 = 500;
/// Default guard stamina costs for light and heavy strikes.
pub const LIGHT_GUARD_STAMINA_COST: u16 = 60;
pub const HEAVY_GUARD_STAMINA_COST: u16 = 150;
/// Default chip damage ratio on a normal guard, in permille (25%).
pub const DEFAULT_CHIP_PERMILLE: u16 = 250;
/// Guard-broken duration when defender stamina cannot cover guard cost.
pub const GUARD_BROKEN_DURATION_TICKS: u8 = 24;
/// Extra blockstun ticks added when guarding while exhausted (`stamina == 0` / `exhausted`).
pub const EXHAUSTED_BLOCKSTUN_PENALTY_TICKS: u8 = 4;

/// Integer combo proration table in permille (1st hit through 5th+ hit).
pub const COMBO_PRORATION_PERMILLE: [u16; 5] = [1_000, 850, 700, 550, 400];
/// Hitstun decay per consecutive combo hit, in ticks.
pub const COMBO_HITSTUN_DECAY_PER_HIT: u8 = 2;

/// Stagger duration on poise (*kuzushi*) break, in ticks.
pub const STAGGER_DURATION_TICKS: u8 = 18;
/// Post-stagger immunity ticks granted after stagger recovery ends to prevent
/// infinite stunlocks. Never decrements while `CombatActionState::Staggered`.
pub const POST_STAGGER_IMMUNITY_TICKS: u8 = 6;
/// Maximum distinct targets that a single strike activation can contact
/// (hard cleave cap and contact deduplication capacity; `MECHANICS_LOCK.md` §4).
pub const MAX_ACTIVE_CONTACTS: usize = 16;

/// Default strike geometry vertical band and pushback/recovery constants.
const DEFAULT_STRIKE_RISE_MM: u32 = 500;
const LIGHT_BASE_DAMAGE: u32 = 100;
const HEAVY_BASE_DAMAGE: u32 = 160;
const LIGHT_POISE_DAMAGE: u32 = 30;
const HEAVY_POISE_DAMAGE: u32 = 75;
const LIGHT_BLOCKSTUN_TICKS: u8 = 6;
const HEAVY_BLOCKSTUN_TICKS: u8 = 12;
const LIGHT_PUSHBACK_MM: u32 = 350;
const HEAVY_PUSHBACK_MM: u32 = 650;
const LIGHT_WHIFF_EXTRA_RECOVERY_TICKS: u8 = 4;
const HEAVY_WHIFF_EXTRA_RECOVERY_TICKS: u8 = 8;

/// Stable actor identifier used for canonical ordering across ticks.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(transparent)]
pub struct ActorId(pub u64);

/// Bounded per-activation contact deduplication state carried across ticks
/// (`MECHANICS_LOCK.md` §4) so one `(attacker, attack_id)` activation contacts
/// each target at most once across multi-tick active frames.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ActiveAttackContacts {
    /// Active `StrikeSpec::attack_id` owning `targets[..len]`.
    pub attack_id: Option<u32>,
    /// Number of valid entries in `targets[..len]`, sorted ascending by `ActorId`.
    pub len: u8,
    /// Whether this activation has already made solid contact (clash, guard, or hit).
    pub had_solid_contact: bool,
    /// Sorted canonical target IDs already contacted by `attack_id`.
    pub targets: [ActorId; MAX_ACTIVE_CONTACTS],
}

impl ActiveAttackContacts {
    /// Empty contact tracker with no active strike.
    pub const fn empty() -> Self {
        Self {
            attack_id: None,
            len: 0,
            had_solid_contact: false,
            targets: [ActorId(0); MAX_ACTIVE_CONTACTS],
        }
    }

    /// Fresh contact tracker initialized for a newly activated `attack_id`.
    pub const fn for_attack(attack_id: u32) -> Self {
        Self {
            attack_id: Some(attack_id),
            len: 0,
            had_solid_contact: false,
            targets: [ActorId(0); MAX_ACTIVE_CONTACTS],
        }
    }

    /// Valid slice of target IDs recorded for the active strike.
    pub fn targets(&self) -> &[ActorId] {
        let len = usize::from(self.len).min(MAX_ACTIVE_CONTACTS);
        &self.targets[..len]
    }

    /// Remaining distinct target slots available for this activation before
    /// reaching the [`MAX_ACTIVE_CONTACTS`] cleave cap.
    pub fn remaining_capacity(&self) -> usize {
        MAX_ACTIVE_CONTACTS.saturating_sub(usize::from(self.len).min(MAX_ACTIVE_CONTACTS))
    }

    /// Whether `target` was already contacted during `attack_id`.
    pub fn contains(&self, attack_id: u32, target: ActorId) -> bool {
        self.attack_id == Some(attack_id) && self.targets().contains(&target)
    }

    fn record_target(&mut self, target: ActorId, solid: bool) {
        if solid {
            self.had_solid_contact = true;
        }
        let len = usize::from(self.len).min(MAX_ACTIVE_CONTACTS);
        if self.targets[..len].contains(&target) || len >= MAX_ACTIVE_CONTACTS {
            return;
        }
        let mut insert_at = len;
        while insert_at > 0 && self.targets[insert_at - 1] > target {
            self.targets[insert_at] = self.targets[insert_at - 1];
            insert_at -= 1;
        }
        self.targets[insert_at] = target;
        self.len = (len + 1) as u8;
    }

    fn canonicalize_from_snapshot(snap: &CombatantSnapshot) -> Self {
        if snap.action != CombatActionState::Active {
            return Self::empty();
        }
        let Some(spec) = snap.active_strike.filter(StrikeSpec::is_valid) else {
            return Self::empty();
        };
        if snap.active_contacts.attack_id != Some(spec.attack_id) {
            return Self::for_attack(spec.attack_id);
        }
        let mut clean = Self::for_attack(spec.attack_id);
        clean.had_solid_contact = snap.active_contacts.had_solid_contact;
        for &target in snap.active_contacts.targets() {
            clean.record_target(target, false);
        }
        clean
    }
}

/// Combat ruleset governing PvP consent checks.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum CombatRuleset {
    /// Player-vs-environment: players cannot harm players; sanctuaries block all combat.
    Pve,
    /// Consensual PvP duel: requires matching `duel_id: Some(id)` and both outside sanctuary.
    PvpDuel,
}

/// Allegiance used by the PvE non-consensual PvP filter.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
pub enum CombatFaction {
    #[default]
    Player,
    HostileNpc,
}

/// Active evade window derived from dodge timing.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum EvadeWindow {
    /// Dodge offset in `4..=9`: 0 damage, stamina refund, riposte ready.
    Perfect,
    /// Dodge offset in `10..=15`: 0 damage, normal cost.
    Standard,
}

/// Classify a 0-indexed dodge motion offset into its evade window, if any.
pub fn evade_window_for_offset(offset: u8) -> Option<EvadeWindow> {
    if PERFECT_EVADE_OFFSETS.contains(&offset) {
        Some(EvadeWindow::Perfect)
    } else if STANDARD_EVADE_OFFSETS.contains(&offset) {
        Some(EvadeWindow::Standard)
    } else {
        None
    }
}

/// Bridge helper mapping an authoritative [`Dodge`] onto its [`EvadeWindow`].
///
/// `Dodge::invulnerable_ticks()` counts `12` down to `7` on offsets `4..=9`
/// (Perfect Evade) and `6` down to `1` on offsets `10..=15` (Standard Evade).
pub fn evade_window_from_dodge(dodge: Dodge) -> Option<EvadeWindow> {
    match dodge.invulnerable_ticks() {
        7..=12 => Some(EvadeWindow::Perfect),
        1..=6 => Some(EvadeWindow::Standard),
        _ => None,
    }
}

/// Convert an `elnath_core::PositionMm` (`[i32; 3]`) into `[i64; 3]` millimetres.
pub fn position_mm_to_i64(pos: PositionMm) -> [i64; 3] {
    [
        i64::from(pos.0[0]),
        i64::from(pos.0[1]),
        i64::from(pos.0[2]),
    ]
}

/// Action posture of a combatant sampled for this 60 Hz tick.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum CombatActionState {
    #[default]
    Neutral,
    /// Winding up a strike; vulnerable to [`HitClassification::CounterHit`].
    Startup,
    /// Active strike frame; paired with `active_strike: Some(...)`.
    Active,
    /// Post-strike recovery; `punishable: true` opens [`HitClassification::PunishCounter`].
    Recovery { punishable: bool },
    /// Holding guard toward X/Z `facing` for `guard_ticks` ticks (`<= 4` is Just Guard).
    Guard { facing: [i16; 2], guard_ticks: u8 },
    /// Executing a dodge at 0-indexed motion `offset`.
    Dodge { offset: u8 },
    /// Guard-broken; cannot guard or evade until recovery completes.
    GuardBroken { remaining_ticks: u8 },
    /// Staggered by poise break.
    Staggered { remaining_ticks: u8 },
}

/// Pure-integer specification of an active melee strike on this tick.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StrikeSpec {
    /// Per-activation identifier reported on whiff events.
    pub attack_id: u32,
    pub weight: StrikeWeight,
    /// Nonzero X/Z facing direction; length does not alter geometry.
    pub facing: [i16; 2],
    /// Horizontal sector reach in millimetres (`1..=MAX_SWING_REACH_MM`).
    pub reach_mm: u32,
    /// Cosine of half-angle in thousandths (`-1000..=1000`).
    pub cos_half_permille: i16,
    /// Vertical half-extent above and below origin in millimetres (`0..=MAX_SWING_RISE_MM`).
    pub rise_mm: u32,
    /// Base raw HP damage before spacing, counter, and proration modifiers.
    pub base_damage: u32,
    /// Base poise (*kuzushi*) damage inflicted on unblocked hit.
    pub poise_damage: u32,
    /// Attacker's extra hyper-armor poise during this active frame.
    pub hyper_armor_poise: u32,
    /// Base hitstun ticks on unblocked hit.
    pub hitstun_ticks: u8,
    /// Base blockstun ticks on guarded hit.
    pub blockstun_ticks: u8,
    /// Base hitstop ticks shared by attacker and defender on solid contact.
    pub hitstop_ticks: u8,
    /// Stamina cost imposed on a guarding defender.
    pub guard_stamina_cost: u16,
    /// Normal guard chip ratio in permille (`0..=1000`).
    pub chip_permille: u16,
    /// Horizontal pushback distance in millimetres on hit or block.
    pub pushback_mm: u32,
    /// Extra recovery ticks added when this active strike contacts no valid target.
    pub whiff_extra_recovery_ticks: u8,
}

impl StrikeSpec {
    /// Standard light strike preset using locked reach, hitstop, and guard economy defaults.
    pub fn light(attack_id: u32, facing: [i16; 2]) -> Self {
        Self {
            attack_id,
            weight: StrikeWeight::Light,
            facing,
            reach_mm: STRIKE_REACH_MM,
            cos_half_permille: STRIKE_COS_PERMILLE,
            rise_mm: DEFAULT_STRIKE_RISE_MM,
            base_damage: LIGHT_BASE_DAMAGE,
            poise_damage: LIGHT_POISE_DAMAGE,
            hyper_armor_poise: 0,
            hitstun_ticks: LIGHT_FLINCH_TICKS,
            blockstun_ticks: LIGHT_BLOCKSTUN_TICKS,
            hitstop_ticks: LIGHT_HITSTOP_TICKS,
            guard_stamina_cost: LIGHT_GUARD_STAMINA_COST,
            chip_permille: DEFAULT_CHIP_PERMILLE,
            pushback_mm: LIGHT_PUSHBACK_MM,
            whiff_extra_recovery_ticks: LIGHT_WHIFF_EXTRA_RECOVERY_TICKS,
        }
    }

    /// Standard heavy strike preset using locked reach, hitstop, and guard economy defaults.
    pub fn heavy(attack_id: u32, facing: [i16; 2]) -> Self {
        Self {
            attack_id,
            weight: StrikeWeight::Heavy,
            facing,
            reach_mm: STRIKE_REACH_MM,
            cos_half_permille: STRIKE_COS_PERMILLE,
            rise_mm: DEFAULT_STRIKE_RISE_MM,
            base_damage: HEAVY_BASE_DAMAGE,
            poise_damage: HEAVY_POISE_DAMAGE,
            hyper_armor_poise: 40,
            hitstun_ticks: HEAVY_FLINCH_TICKS,
            blockstun_ticks: HEAVY_BLOCKSTUN_TICKS,
            hitstop_ticks: HEAVY_HITSTOP_TICKS,
            guard_stamina_cost: HEAVY_GUARD_STAMINA_COST,
            chip_permille: DEFAULT_CHIP_PERMILLE,
            pushback_mm: HEAVY_PUSHBACK_MM,
            whiff_extra_recovery_ticks: HEAVY_WHIFF_EXTRA_RECOVERY_TICKS,
        }
    }

    /// Whether the swing geometry is within validated integer bounds.
    pub fn is_valid(&self) -> bool {
        self.facing != [0, 0]
            && self.reach_mm > 0
            && self.reach_mm <= MAX_SWING_REACH_MM
            && self.rise_mm <= MAX_SWING_RISE_MM
            && (FULL_CIRCLE_COS_PERMILLE..=1_000).contains(&self.cos_half_permille)
    }
}

/// Immutable per-tick snapshot of one combatant entering the 4-phase resolver.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CombatantSnapshot {
    pub actor_id: ActorId,
    pub faction: CombatFaction,
    /// Capsule centre position at the start of the tick, in millimetres `[x, y, z]`.
    pub pos_mm: [i64; 3],
    /// Simultaneous Phase 1 movement delta applied before contact checks, in millimetres.
    pub move_delta_mm: [i32; 3],
    pub hp: u32,
    pub max_hp: u32,
    pub stamina: u16,
    pub max_stamina: u16,
    /// Explicit exhaustion flag (also treated as exhausted whenever `stamina == 0`).
    pub exhausted: bool,
    /// Cumulative poise (*kuzushi*) damage already taken before this tick.
    pub poise_damage_taken: u32,
    /// Cumulative poise threshold required to trigger [`CombatEvent::Staggered`].
    pub poise_threshold: u32,
    /// Consecutive combo hits already sustained prior to this tick (0 = fresh hit).
    pub combo_hits_received: u8,
    /// Remaining ticks during which this combatant cannot be re-staggered.
    pub post_stagger_immunity_ticks: u8,
    /// Whether this actor currently stands inside a non-combat sanctuary.
    pub in_sanctuary: bool,
    /// Active mutual duel consent token for [`CombatRuleset::PvpDuel`].
    pub duel_id: Option<u64>,
    pub action: CombatActionState,
    /// Active strike payload; only evaluated when `action == CombatActionState::Active`.
    pub active_strike: Option<StrikeSpec>,
    /// Frozen by hitstop. The strike keeps its hyper armor and the contacts it
    /// has, but makes no new contact and cannot whiff.
    #[serde(default)]
    pub held: bool,
    /// Bounded per-activation contact deduplication state carried across ticks.
    #[serde(default)]
    pub active_contacts: ActiveAttackContacts,
}

impl CombatantSnapshot {
    /// Remaining poise before a poise break, clamped at zero.
    pub fn remaining_poise(&self) -> u32 {
        self.poise_threshold.saturating_sub(self.poise_damage_taken)
    }
}

/// *Maai* contact spacing classification relative to strike reach.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum SpacingClass {
    /// Inner jam range: strictly `< 35%` of strike reach.
    Jam,
    /// Mid-range or outer capsule graze (`35%..60%` or `> 95%`).
    Standard,
    /// Optimal *maai* sweet-spot: `60%..=95%` of strike reach.
    SweetSpot,
}

impl SpacingClass {
    pub fn damage_permille(self) -> u32 {
        match self {
            Self::Jam => JAM_DAMAGE_PERMILLE,
            Self::Standard => PERMILLE_SCALE,
            Self::SweetSpot => SWEET_SPOT_DAMAGE_PERMILLE,
        }
    }

    pub fn poise_permille(self) -> u32 {
        match self {
            Self::Jam => JAM_POISE_PERMILLE,
            Self::Standard => PERMILLE_SCALE,
            Self::SweetSpot => SWEET_SPOT_POISE_PERMILLE,
        }
    }
}

/// Phase 2 classification of a resolved offensive contact.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum HitClassification {
    Normal,
    /// Target was struck during `CombatActionState::Startup`.
    CounterHit,
    /// Target was struck during `CombatActionState::Recovery { punishable: true }`.
    PunishCounter,
    /// Simultaneous asymmetric trade or active target with poise `>=` incoming poise.
    ArmoredTrade,
}

impl HitClassification {
    pub fn damage_permille(self) -> u32 {
        match self {
            Self::Normal | Self::ArmoredTrade => PERMILLE_SCALE,
            Self::CounterHit => COUNTER_HIT_DAMAGE_PERMILLE,
            Self::PunishCounter => PUNISH_COUNTER_DAMAGE_PERMILLE,
        }
    }

    pub fn poise_permille(self) -> u32 {
        match self {
            Self::Normal | Self::ArmoredTrade => PERMILLE_SCALE,
            Self::CounterHit => COUNTER_HIT_POISE_PERMILLE,
            Self::PunishCounter => PUNISH_COUNTER_POISE_PERMILLE,
        }
    }

    pub fn hitstun_bonus_ticks(self) -> u8 {
        match self {
            Self::Normal | Self::ArmoredTrade => 0,
            Self::CounterHit => COUNTER_HIT_HITSTUN_BONUS_TICKS,
            Self::PunishCounter => PUNISH_COUNTER_HITSTUN_BONUS_TICKS,
        }
    }
}

/// Reason a candidate in-range strike was rejected by the sanctuary/consent gate.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum SuppressionReason {
    AttackerInSanctuary,
    TargetInSanctuary,
    NonConsensualPvp,
    MismatchedDuelConsent,
}

/// Deterministic event emitted during one 4-phase combat tick.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum CombatEvent {
    HitSuppressed {
        attacker: ActorId,
        target: ActorId,
        reason: SuppressionReason,
    },
    Clash {
        actor_a: ActorId,
        actor_b: ActorId,
        pushback_mm: u32,
        hitstop_ticks: u8,
    },
    PerfectEvade {
        defender: ActorId,
        attacker: ActorId,
        stamina_refund: u16,
        riposte_ready: bool,
    },
    StandardEvade {
        defender: ActorId,
        attacker: ActorId,
    },
    Blocked {
        defender: ActorId,
        attacker: ActorId,
        just_guard: bool,
        spacing: SpacingClass,
        chip_damage: u32,
        stamina_drained: u16,
        blockstun_ticks: u8,
        hitstop_ticks: u8,
        pushback_mm: u32,
    },
    GuardBroken {
        defender: ActorId,
        attacker: ActorId,
        spacing: SpacingClass,
        duration_ticks: u8,
        chip_damage: u32,
        blockstun_ticks: u8,
        hitstop_ticks: u8,
        pushback_mm: u32,
    },
    Hit {
        defender: ActorId,
        attacker: ActorId,
        spacing: SpacingClass,
        classification: HitClassification,
        damage: u32,
        poise_damage: u32,
        proration_permille: u16,
        hitstun_ticks: u8,
        hitstop_ticks: u8,
        pushback_mm: u32,
    },
    Staggered {
        actor: ActorId,
        attacker: ActorId,
        duration_ticks: u8,
        post_stagger_immunity_ticks: u8,
    },
    Whiff {
        attacker: ActorId,
        attack_id: u32,
        extra_recovery_ticks: u8,
    },
}

/// Per-combatant deterministic state delta emitted at the end of a combat tick.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CombatantOutcome {
    pub actor_id: ActorId,
    pub hp: u32,
    pub max_hp: u32,
    pub stamina: u16,
    pub max_stamina: u16,
    pub exhausted: bool,
    pub poise_damage_taken: u32,
    pub poise_threshold: u32,
    pub combo_hits_received: u8,
    pub post_stagger_immunity_ticks: u8,
    pub final_pos_mm: [i64; 3],
    pub pushback_delta_mm: [i64; 3],
    pub damage_taken: u32,
    pub hitstun_ticks: u8,
    pub blockstun_ticks: u8,
    pub hitstop_ticks: u8,
    pub guard_broken_ticks: u8,
    pub staggered_ticks: u8,
    pub extra_recovery_ticks: u8,
    pub riposte_ready: bool,
    pub whiffed: bool,
    pub clashed: bool,
    pub defeated: bool,
    /// Updated per-activation contact deduplication state to carry into the next tick.
    pub active_contacts: ActiveAttackContacts,
}

/// Structural validation errors returned before mutating any combatant state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CombatError {
    /// Two input snapshots carried the same [`ActorId`], which would make
    /// resolution order-dependent under input permutation.
    DuplicateActorId(ActorId),
}

/// Owned deterministic result of [`resolve_combat_tick`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CombatTickResolution {
    /// Outcomes keyed in canonical [`ActorId`] order.
    pub outcomes: BTreeMap<ActorId, CombatantOutcome>,
    /// Canonically ordered combat events emitted on this tick.
    pub events: Vec<CombatEvent>,
}

/// Borrowed view over a [`CombatScratch`] after an allocation-free tick resolve.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CombatTickView<'a> {
    /// Outcomes sorted strictly by ascending [`ActorId`].
    pub outcomes: &'a [CombatantOutcome],
    /// Canonically ordered combat events emitted on this tick.
    pub events: &'a [CombatEvent],
}

impl<'a> CombatTickView<'a> {
    /// Look up one actor's outcome by binary search in canonical order.
    pub fn outcome(&self, actor_id: ActorId) -> Option<&'a CombatantOutcome> {
        self.outcomes
            .binary_search_by_key(&actor_id, |o| o.actor_id)
            .ok()
            .and_then(|idx| self.outcomes.get(idx))
    }
}

#[derive(Clone, Copy, Debug)]
struct CandidateHit {
    attacker_slot: usize,
    target_slot: usize,
    dist_mm: u64,
    spacing: SpacingClass,
    incoming_poise_scaled: u32,
    classification: HitClassification,
    clashed: bool,
    guarded: bool,
}

#[derive(Clone, Copy, Debug)]
struct WorkingState {
    hp: u32,
    max_hp: u32,
    initial_hp: u32,
    stamina: u16,
    max_stamina: u16,
    initial_stamina: u16,
    exhausted: bool,
    initial_exhausted: bool,
    poise_damage_taken: u32,
    initial_poise_damage_taken: u32,
    poise_threshold: u32,
    combo_hits_received: u8,
    initial_combo_hits_received: u8,
    is_staggered: bool,
    initial_immunity_ticks: u8,
    post_stagger_immunity_ticks: u8,
    pushback_accum: [i128; 3],
    hitstun_ticks: u8,
    blockstun_ticks: u8,
    hitstop_ticks: u8,
    guard_broken_ticks: u8,
    staggered_ticks: u8,
    extra_recovery_ticks: u8,
    riposte_ready: bool,
    whiffed: bool,
    clashed: bool,
    active_contacts: ActiveAttackContacts,
}

/// Reusable scratch workspace enabling zero-allocation 60 Hz combat resolution.
#[derive(Clone, Debug, Default)]
pub struct CombatScratch {
    sorted_indices: Vec<(ActorId, usize)>,
    resolved_pos: Vec<[i64; 3]>,
    contacted: Vec<bool>,
    candidates: Vec<CandidateHit>,
    working: Vec<WorkingState>,
    outcomes: Vec<CombatantOutcome>,
    events: Vec<CombatEvent>,
}

impl CombatScratch {
    /// Pre-allocate scratch capacity for `max_combatants` actors (including the
    /// full worst-case `n * (n - 1)` directed-pair dense encounter) so
    /// subsequent ticks perform zero heap allocations.
    pub fn with_capacity(max_combatants: usize) -> Self {
        let pair_cap = max_combatants.saturating_mul(max_combatants.saturating_sub(1));
        let event_cap = pair_cap.saturating_add(max_combatants.saturating_mul(2));
        Self {
            sorted_indices: Vec::with_capacity(max_combatants),
            resolved_pos: Vec::with_capacity(max_combatants),
            contacted: Vec::with_capacity(max_combatants),
            candidates: Vec::with_capacity(pair_cap),
            working: Vec::with_capacity(max_combatants),
            outcomes: Vec::with_capacity(max_combatants),
            events: Vec::with_capacity(event_cap),
        }
    }

    fn clear_keep_capacity(&mut self) {
        self.sorted_indices.clear();
        self.resolved_pos.clear();
        self.contacted.clear();
        self.candidates.clear();
        self.working.clear();
        self.outcomes.clear();
        self.events.clear();
    }

    /// Resolve one 60 Hz combat tick into this scratch buffer and return a
    /// zero-allocation borrowed view of the sorted outcomes and events.
    pub fn resolve(
        &mut self,
        ruleset: CombatRuleset,
        combatants: &[CombatantSnapshot],
    ) -> Result<CombatTickView<'_>, CombatError> {
        resolve_combat_tick_into(ruleset, combatants, self)
    }
}

/// Classify horizontal distance relative to `reach_mm` into a *maai* [`SpacingClass`].
pub fn classify_spacing(horizontal_distance_mm: u64, reach_mm: u32) -> SpacingClass {
    if reach_mm == 0 {
        return SpacingClass::Standard;
    }
    let dist = u128::from(horizontal_distance_mm);
    let reach = u128::from(reach_mm);
    let scaled_dist = dist.saturating_mul(u128::from(PERMILLE_SCALE));
    if scaled_dist < reach.saturating_mul(u128::from(MAAI_JAM_MAX_PERMILLE)) {
        SpacingClass::Jam
    } else if scaled_dist >= reach.saturating_mul(u128::from(MAAI_SWEET_SPOT_MIN_PERMILLE))
        && scaled_dist <= reach.saturating_mul(u128::from(MAAI_SWEET_SPOT_MAX_PERMILLE))
    {
        SpacingClass::SweetSpot
    } else {
        SpacingClass::Standard
    }
}

/// Evaluate whether `attacker` is allowed to harm `target` under `ruleset` and
/// the `MECHANICS_LOCK.md` §4 sanctuary and mutual-consent rules.
pub fn check_sanctuary_and_consent(
    ruleset: CombatRuleset,
    attacker: &CombatantSnapshot,
    target: &CombatantSnapshot,
) -> Result<(), SuppressionReason> {
    if attacker.in_sanctuary {
        return Err(SuppressionReason::AttackerInSanctuary);
    }
    if target.in_sanctuary {
        return Err(SuppressionReason::TargetInSanctuary);
    }
    match ruleset {
        CombatRuleset::Pve => {
            if attacker.faction == CombatFaction::Player && target.faction == CombatFaction::Player
            {
                return Err(SuppressionReason::NonConsensualPvp);
            }
            Ok(())
        }
        CombatRuleset::PvpDuel => match (attacker.duel_id, target.duel_id) {
            (Some(a), Some(b)) if a == b => Ok(()),
            _ => Err(SuppressionReason::MismatchedDuelConsent),
        },
    }
}

/// Pure-integer horizontal (X/Z) Euclidean distance in millimetres, rounded down.
/// Exact over the full `i64::MIN..=i64::MAX` coordinate domain, saturating to
/// `u64::MAX` if and only if the exact floor distance exceeds `u64::MAX`.
pub fn horizontal_distance_mm(a: [i64; 3], b: [i64; 3]) -> u64 {
    let dx = (i128::from(b[0]) - i128::from(a[0])).unsigned_abs();
    let dz = (i128::from(b[2]) - i128::from(a[2])).unsigned_abs();
    match dx.checked_mul(dx).and_then(|dx_sq| {
        dz.checked_mul(dz)
            .and_then(|dz_sq| dx_sq.checked_add(dz_sq))
    }) {
        Some(dist_sq) => u64::try_from(dist_sq.isqrt()).unwrap_or(u64::MAX),
        None => u64::MAX,
    }
}

/// Pure-integer capsule-vs-sector intersection matching `elnath_sim::hitbox::Swing::touches`
/// over `[i64; 3]` coordinates. Returns `false` if `spec` is invalid.
pub fn swing_touches(spec: &StrikeSpec, origin: [i64; 3], target_centre: [i64; 3]) -> bool {
    if !spec.is_valid() {
        return false;
    }
    let radius = i128::from(CAPSULE_RADIUS_MM);
    let half = i128::from(CAPSULE_HALF_SEGMENT_MM);
    let reach = i128::from(spec.reach_mm);
    let rise = i128::from(spec.rise_mm);
    let dx = i128::from(target_centre[0]) - i128::from(origin[0]);
    let dy = i128::from(target_centre[1]) - i128::from(origin[1]);
    let dz = i128::from(target_centre[2]) - i128::from(origin[2]);

    // Bounding checks run before any squaring, guaranteeing zero i128 overflow.
    let vertical_gap = (dy - half - rise).max(-dy - half - rise).max(0);
    if vertical_gap > radius || dx.abs() > reach + radius || dz.abs() > reach + radius {
        return false;
    }
    let allowance_sq = radius * radius - vertical_gap * vertical_gap;
    let length_sq = dx * dx + dz * dz;
    if length_sq <= allowance_sq {
        return true;
    }
    let facing = [i128::from(spec.facing[0]), i128::from(spec.facing[1])];
    let cos = i128::from(spec.cos_half_permille);
    if within_angle(facing, [dx, dz], cos) {
        let excess = length_sq - reach * reach - allowance_sq;
        return excess <= 0 || excess * excess <= 4 * reach * reach * allowance_sq;
    }
    let sin = (PERMILLE_I128 * PERMILLE_I128 - cos * cos).isqrt();
    let perpendicular = [-facing[1], facing[0]];
    [1_i128, -1_i128].into_iter().any(|side| {
        let edge = [
            facing[0] * cos + side * perpendicular[0] * sin,
            facing[1] * cos + side * perpendicular[1] * sin,
        ];
        near_segment([dx, dz], edge, reach, allowance_sq)
    })
}

fn within_angle(facing: [i128; 2], point: [i128; 2], cos: i128) -> bool {
    let dot = facing[0] * point[0] + facing[1] * point[1];
    let lengths_sq = (facing[0] * facing[0] + facing[1] * facing[1])
        * (point[0] * point[0] + point[1] * point[1]);
    let lhs = dot * dot * PERMILLE_I128 * PERMILLE_I128;
    let rhs = cos * cos * lengths_sq;
    match (dot >= 0, cos >= 0) {
        (true, true) => lhs >= rhs,
        (true, false) => true,
        (false, true) => false,
        (false, false) => lhs <= rhs,
    }
}

fn near_segment(point: [i128; 2], edge: [i128; 2], reach: i128, allowance_sq: i128) -> bool {
    let edge_sq = edge[0] * edge[0] + edge[1] * edge[1];
    let point_sq = point[0] * point[0] + point[1] * point[1];
    let dot = point[0] * edge[0] + point[1] * edge[1];
    if dot <= 0 {
        return point_sq <= allowance_sq;
    }
    if dot * dot >= reach * reach * edge_sq {
        let excess = point_sq + reach * reach - allowance_sq;
        return excess <= 0 || excess * excess * edge_sq <= 4 * reach * reach * dot * dot;
    }
    let cross = point[0] * edge[1] - point[1] * edge[0];
    cross * cross <= allowance_sq * edge_sq
}

/// Whether `attacker_pos` lies in the frontal half-circle of a guard held at `defender_pos`.
fn guard_covers_attacker(
    guard_facing: [i16; 2],
    defender_pos: [i64; 3],
    attacker_pos: [i64; 3],
) -> bool {
    if guard_facing == [0, 0] {
        return false;
    }
    let mut dx = i128::from(attacker_pos[0]) - i128::from(defender_pos[0]);
    let mut dz = i128::from(attacker_pos[2]) - i128::from(defender_pos[2]);
    // Scale down extreme separations so dot/length products stay well within i128.
    const MAX_COMPONENT: i128 = 1i128 << 40;
    while dx.abs() > MAX_COMPONENT || dz.abs() > MAX_COMPONENT {
        dx >>= 1;
        dz >>= 1;
    }
    if dx == 0 && dz == 0 {
        return true;
    }
    within_angle(
        [i128::from(guard_facing[0]), i128::from(guard_facing[1])],
        [dx, dz],
        i128::from(HALF_CIRCLE_COS_PERMILLE),
    )
}

fn scale_horizontal_vector_mm(mut dx: i128, mut dz: i128, distance_mm: u32) -> [i128; 3] {
    if distance_mm == 0 || (dx == 0 && dz == 0) {
        return [0, 0, 0];
    }
    const MAX_COMP: i128 = 1i128 << 50;
    while dx.abs() > MAX_COMP || dz.abs() > MAX_COMP {
        dx >>= 1;
        dz >>= 1;
    }
    let len_sq = (dx * dx + dz * dz).unsigned_abs();
    let len = len_sq.isqrt() as i128;
    if len <= 0 {
        return [0, 0, 0];
    }
    let mag = i128::from(distance_mm);
    [(dx * mag) / len, 0, (dz * mag) / len]
}

/// Pure-integer horizontal pushback vector from `from_pos` toward `to_pos`
/// (falling back to `fallback_dir` if positions coincide on X/Z).
fn pushback_vector_mm(
    from_pos: [i64; 3],
    to_pos: [i64; 3],
    fallback_dir: [i16; 2],
    distance_mm: u32,
) -> [i128; 3] {
    let mut dx = i128::from(to_pos[0]) - i128::from(from_pos[0]);
    let mut dz = i128::from(to_pos[2]) - i128::from(from_pos[2]);
    if dx == 0 && dz == 0 {
        dx = i128::from(fallback_dir[0]);
        dz = i128::from(fallback_dir[1]);
    }
    scale_horizontal_vector_mm(dx, dz, distance_mm)
}

/// Derive one shared separation axis for a mutual clash between `a` (`a_id < b_id`)
/// and `b`, returning exact opposite vectors `(-axis, +axis)`:
/// 1. Distinct X/Z positions: separate along `pos_b - pos_a`.
/// 2. Coincident X/Z with distinct facing directions: separate along the
///    length-normalized facing difference `dir_a/|dir_a| - dir_b/|dir_b|`.
/// 3. Coincident X/Z with identical facing direction (geometrically
///    indistinguishable): separate along the perpendicular axis `(-fz, fx)`
///    with canonical `ActorId` tie-break (`a` moves `-axis`, `b` moves `+axis`).
fn clash_separation_vectors_mm(
    pos_a: [i64; 3],
    pos_b: [i64; 3],
    facing_a: [i16; 2],
    facing_b: [i16; 2],
    distance_mm: u32,
) -> ([i128; 3], [i128; 3]) {
    let mut dx = i128::from(pos_b[0]) - i128::from(pos_a[0]);
    let mut dz = i128::from(pos_b[2]) - i128::from(pos_a[2]);
    if dx == 0 && dz == 0 {
        let ax = i128::from(facing_a[0]);
        let az = i128::from(facing_a[1]);
        let bx = i128::from(facing_b[0]);
        let bz = i128::from(facing_b[1]);
        let same_ray = ax * bz == az * bx && ax * bx + az * bz > 0;
        if !same_ray {
            let len_a = (ax * ax + az * az).unsigned_abs().isqrt() as i128;
            let len_b = (bx * bx + bz * bz).unsigned_abs().isqrt() as i128;
            dx = ax * len_b - bx * len_a;
            dz = az * len_b - bz * len_a;
        }
        if dx == 0 && dz == 0 {
            // Geometrically indistinguishable actors: perpendicular to shared facing.
            dx = -az;
            dz = ax;
            if dx == 0 && dz == 0 {
                dx = 1;
            }
        }
    }
    let push_b = scale_horizontal_vector_mm(dx, dz, distance_mm);
    let push_a = [-push_b[0], 0, -push_b[2]];
    (push_a, push_b)
}

fn scale_permille_u32(base: u32, permille: u32) -> u32 {
    let product = u128::from(base) * u128::from(permille) / u128::from(PERMILLE_SCALE);
    u32::try_from(product).unwrap_or(u32::MAX)
}

fn clamp_i128_to_i64(value: i128) -> i64 {
    if value > i128::from(i64::MAX) {
        i64::MAX
    } else if value < i128::from(i64::MIN) {
        i64::MIN
    } else {
        value as i64
    }
}

/// Resolve one 60 Hz combat tick into reusable [`CombatScratch`] buffers.
///
/// Order-independent: permuting `combatants` yields bit-identical sorted
/// outcomes and events. Performs zero heap allocations once `scratch` has
/// sufficient capacity.
pub fn resolve_combat_tick_into<'a>(
    ruleset: CombatRuleset,
    combatants: &[CombatantSnapshot],
    scratch: &'a mut CombatScratch,
) -> Result<CombatTickView<'a>, CombatError> {
    scratch.clear_keep_capacity();
    let count = combatants.len();

    // Canonicalize input order by ActorId so every subsequent pass is strictly
    // independent of the caller's slice permutation.
    for (idx, actor) in combatants.iter().enumerate() {
        scratch.sorted_indices.push((actor.actor_id, idx));
    }
    scratch.sorted_indices.sort_unstable_by_key(|&(id, _)| id);
    for pair in scratch.sorted_indices.windows(2) {
        if pair[0].0 == pair[1].0 {
            return Err(CombatError::DuplicateActorId(pair[0].0));
        }
    }

    // -------------------------------------------------------------------------
    // Phase 1: Simultaneous Movement, Working State Init & Spacing (*Maai*)
    // -------------------------------------------------------------------------
    for &(_, orig_idx) in &scratch.sorted_indices {
        let snap = &combatants[orig_idx];
        let initial_hp = snap.hp.min(snap.max_hp);
        let initial_stamina = snap.stamina.min(snap.max_stamina);
        let resolved_pos = if initial_hp > 0 {
            [
                snap.pos_mm[0].saturating_add(i64::from(snap.move_delta_mm[0])),
                snap.pos_mm[1].saturating_add(i64::from(snap.move_delta_mm[1])),
                snap.pos_mm[2].saturating_add(i64::from(snap.move_delta_mm[2])),
            ]
        } else {
            snap.pos_mm
        };
        let is_staggered = matches!(snap.action, CombatActionState::Staggered { .. });
        let initial_exhausted = snap.exhausted || initial_stamina == 0;
        let next_immunity = if is_staggered {
            // Immunity countdown begins only after stagger recovery ends.
            snap.post_stagger_immunity_ticks
        } else {
            snap.post_stagger_immunity_ticks.saturating_sub(1)
        };
        let active_contacts = ActiveAttackContacts::canonicalize_from_snapshot(snap);
        scratch.resolved_pos.push(resolved_pos);
        scratch.contacted.push(active_contacts.had_solid_contact);
        scratch.working.push(WorkingState {
            hp: initial_hp,
            max_hp: snap.max_hp,
            initial_hp,
            stamina: initial_stamina,
            max_stamina: snap.max_stamina,
            initial_stamina,
            exhausted: initial_exhausted,
            initial_exhausted,
            poise_damage_taken: snap.poise_damage_taken,
            initial_poise_damage_taken: snap.poise_damage_taken,
            poise_threshold: snap.poise_threshold,
            combo_hits_received: snap.combo_hits_received,
            initial_combo_hits_received: snap.combo_hits_received,
            is_staggered,
            initial_immunity_ticks: snap.post_stagger_immunity_ticks,
            post_stagger_immunity_ticks: next_immunity,
            pushback_accum: [0, 0, 0],
            hitstun_ticks: 0,
            blockstun_ticks: 0,
            hitstop_ticks: 0,
            guard_broken_ticks: 0,
            staggered_ticks: 0,
            extra_recovery_ticks: 0,
            riposte_ready: false,
            whiffed: false,
            clashed: false,
            active_contacts,
        });
    }

    // Collect in-range candidates in canonical (attacker_slot, target_slot) order.
    for attacker_slot in 0..count {
        let attacker = &combatants[scratch.sorted_indices[attacker_slot].1];
        if scratch.working[attacker_slot].initial_hp == 0 {
            continue;
        }
        if attacker.action != CombatActionState::Active || attacker.held {
            continue;
        }
        let Some(spec) = attacker.active_strike.filter(StrikeSpec::is_valid) else {
            continue;
        };
        let remaining_slots = scratch.working[attacker_slot]
            .active_contacts
            .remaining_capacity();
        if remaining_slots == 0 {
            // Hard cleave cap reached for this `attack_id`; no further targets
            // can be contacted during this activation.
            continue;
        }
        let origin = scratch.resolved_pos[attacker_slot];
        let attacker_cand_start = scratch.candidates.len();

        for target_slot in 0..count {
            if target_slot == attacker_slot {
                continue;
            }
            if scratch.working[target_slot].initial_hp == 0 {
                continue;
            }
            let target = &combatants[scratch.sorted_indices[target_slot].1];
            // MECHANICS_LOCK.md §4: each `(attacker, attack_id)` activation can
            // contact a given target at most once across multi-tick active frames.
            if scratch.working[attacker_slot]
                .active_contacts
                .contains(spec.attack_id, target.actor_id)
            {
                continue;
            }
            let target_pos = scratch.resolved_pos[target_slot];
            if !swing_touches(&spec, origin, target_pos) {
                continue;
            }
            if let Err(reason) = check_sanctuary_and_consent(ruleset, attacker, target) {
                scratch.events.push(CombatEvent::HitSuppressed {
                    attacker: attacker.actor_id,
                    target: target.actor_id,
                    reason,
                });
                continue;
            }
            let dist_mm = horizontal_distance_mm(origin, target_pos);
            let spacing = classify_spacing(dist_mm, spec.reach_mm);
            let incoming_poise_scaled =
                scale_permille_u32(spec.poise_damage, spacing.poise_permille());
            scratch.candidates.push(CandidateHit {
                attacker_slot,
                target_slot,
                dist_mm,
                spacing,
                incoming_poise_scaled,
                classification: HitClassification::Normal,
                clashed: false,
                guarded: false,
            });
        }

        // Enforce the hard MAX_ACTIVE_CONTACTS cleave cap deterministically by
        // `(dist_mm ASC, target_id ASC)` (target_slot is sorted by ActorId),
        // then restore canonical `target_slot` order for Phase 2 binary search.
        let new_contacts = scratch.candidates.len() - attacker_cand_start;
        if new_contacts > remaining_slots {
            scratch.candidates[attacker_cand_start..]
                .sort_unstable_by_key(|c| (c.dist_mm, c.target_slot));
            scratch
                .candidates
                .truncate(attacker_cand_start + remaining_slots);
            scratch.candidates[attacker_cand_start..].sort_unstable_by_key(|c| c.target_slot);
        }
    }

    // -------------------------------------------------------------------------
    // Phase 2: Active Hitbox Intersection & Symmetric Clash/Trade Arbitration
    // -------------------------------------------------------------------------
    // `scratch.candidates` is strictly sorted by `(attacker_slot, target_slot)`.
    let cand_len = scratch.candidates.len();
    for idx in 0..cand_len {
        let a_slot = scratch.candidates[idx].attacker_slot;
        let b_slot = scratch.candidates[idx].target_slot;
        let reverse_idx = scratch
            .candidates
            .binary_search_by_key(&(b_slot, a_slot), |c| (c.attacker_slot, c.target_slot))
            .ok();

        if let Some(rev_idx) = reverse_idx {
            // Evaluate each mutual pair exactly once (a_slot < b_slot) so both
            // directions resolve symmetrically with zero actor-ID bias.
            if a_slot > b_slot {
                continue;
            }
            let actor_a = &combatants[scratch.sorted_indices[a_slot].1];
            let actor_b = &combatants[scratch.sorted_indices[b_slot].1];
            let (Some(spec_a), Some(spec_b)) = (actor_a.active_strike, actor_b.active_strike)
            else {
                continue;
            };
            let a_poise_total = actor_a
                .remaining_poise()
                .saturating_add(spec_a.hyper_armor_poise);
            let b_poise_total = actor_b
                .remaining_poise()
                .saturating_add(spec_b.hyper_armor_poise);
            let incoming_to_b = scratch.candidates[idx].incoming_poise_scaled;
            let incoming_to_a = scratch.candidates[rev_idx].incoming_poise_scaled;

            if a_poise_total == b_poise_total && incoming_to_a == incoming_to_b {
                // Mutual Clash: exact poise tie pushes both actors apart along
                // one shared separation axis with exact opposite vectors.
                scratch.candidates[idx].clashed = true;
                scratch.candidates[rev_idx].clashed = true;
                scratch.contacted[a_slot] = true;
                scratch.contacted[b_slot] = true;
                scratch.working[a_slot]
                    .active_contacts
                    .record_target(actor_b.actor_id, true);
                scratch.working[b_slot]
                    .active_contacts
                    .record_target(actor_a.actor_id, true);

                let push_mm = spec_a
                    .pushback_mm
                    .max(spec_b.pushback_mm)
                    .max(CLASH_MIN_PUSHBACK_MM);
                let hitstop = spec_a.hitstop_ticks.max(spec_b.hitstop_ticks);
                let pos_a = scratch.resolved_pos[a_slot];
                let pos_b = scratch.resolved_pos[b_slot];
                let (push_a, push_b) = clash_separation_vectors_mm(
                    pos_a,
                    pos_b,
                    spec_a.facing,
                    spec_b.facing,
                    push_mm,
                );

                for axis in 0..3 {
                    scratch.working[a_slot].pushback_accum[axis] += push_a[axis];
                    scratch.working[b_slot].pushback_accum[axis] += push_b[axis];
                }
                scratch.working[a_slot].hitstop_ticks =
                    scratch.working[a_slot].hitstop_ticks.max(hitstop);
                scratch.working[b_slot].hitstop_ticks =
                    scratch.working[b_slot].hitstop_ticks.max(hitstop);
                scratch.working[a_slot].clashed = true;
                scratch.working[b_slot].clashed = true;

                scratch.events.push(CombatEvent::Clash {
                    actor_a: actor_a.actor_id,
                    actor_b: actor_b.actor_id,
                    pushback_mm: push_mm,
                    hitstop_ticks: hitstop,
                });
            } else {
                // Asymmetric simultaneous trade: both hits resolve without ID bias.
                scratch.candidates[idx].classification = HitClassification::ArmoredTrade;
                scratch.candidates[rev_idx].classification = HitClassification::ArmoredTrade;
            }
        } else {
            let target = &combatants[scratch.sorted_indices[b_slot].1];
            let incoming_poise = scratch.candidates[idx].incoming_poise_scaled;
            let classification = match target.action {
                CombatActionState::Startup => HitClassification::CounterHit,
                CombatActionState::Recovery { punishable: true } => {
                    HitClassification::PunishCounter
                }
                CombatActionState::Active => {
                    let target_armor = target.active_strike.map_or(0, |s| s.hyper_armor_poise);
                    let target_poise_total = target.remaining_poise().saturating_add(target_armor);
                    if target_poise_total >= incoming_poise {
                        HitClassification::ArmoredTrade
                    } else {
                        HitClassification::Normal
                    }
                }
                _ => HitClassification::Normal,
            };
            scratch.candidates[idx].classification = classification;
        }
    }

    // Order candidates by `(target_slot, attacker_slot)` in-place so Phase 3 & 4
    // process every defender's incoming hits in canonical attacker_id order.
    scratch
        .candidates
        .sort_unstable_by_key(|c| (c.target_slot, c.attacker_slot));

    // -------------------------------------------------------------------------
    // Phase 3 (Defense, Guard Economy, Perfect Evade) &
    // Phase 4 (Damage, Poise/Kuzushi, Combo Proration, Post-Stagger Immunity)
    //
    // All simultaneous incoming hits on a defender are resolved symmetrically
    // against that defender's shared start-of-tick snapshot so outcomes never
    // depend on attacker ActorId priority.
    // -------------------------------------------------------------------------
    let mut group_start = 0;
    while group_start < scratch.candidates.len() {
        let d_slot = scratch.candidates[group_start].target_slot;
        let mut group_end = group_start + 1;
        while group_end < scratch.candidates.len()
            && scratch.candidates[group_end].target_slot == d_slot
        {
            group_end += 1;
        }

        let defender = &combatants[scratch.sorted_indices[d_slot].1];
        let defender_pos = scratch.resolved_pos[d_slot];

        // Phase 3A: Evade windows (Perfect Evade 2..=4, Standard Evade 5..=7).
        if let CombatActionState::Dodge { offset } = defender.action
            && let Some(window) = evade_window_for_offset(offset)
        {
            match window {
                EvadeWindow::Perfect => {
                    // Pick the highest-impact evaded strike (non-ID key first)
                    // to attribute the single per-tick stamina refund event.
                    let mut refund_owner: Option<(u32, u32, SpacingClass, usize)> = None;
                    for cand_idx in group_start..group_end {
                        let cand = scratch.candidates[cand_idx];
                        if cand.clashed {
                            continue;
                        }
                        let attacker = &combatants[scratch.sorted_indices[cand.attacker_slot].1];
                        let Some(spec) = attacker.active_strike else {
                            continue;
                        };
                        let key = (spec.base_damage, spec.poise_damage, cand.spacing);
                        let better = match refund_owner {
                            None => true,
                            Some((bd, pd, sp, _)) => key > (bd, pd, sp),
                        };
                        if better {
                            refund_owner = Some((key.0, key.1, key.2, cand_idx));
                        }
                    }

                    let mut total_refund = 0u16;
                    if refund_owner.is_some() {
                        let work = &mut scratch.working[d_slot];
                        let before = work.stamina;
                        work.stamina = work
                            .stamina
                            .saturating_add(PERFECT_EVADE_STAMINA_REFUND)
                            .min(work.max_stamina);
                        if work.stamina > 0 {
                            work.exhausted = false;
                        }
                        work.riposte_ready = true;
                        total_refund = work.stamina.saturating_sub(before);
                    }

                    let refund_idx = refund_owner.map(|(_, _, _, idx)| idx);
                    for cand_idx in group_start..group_end {
                        let cand = scratch.candidates[cand_idx];
                        if cand.clashed {
                            continue;
                        }
                        let a_slot = cand.attacker_slot;
                        let attacker = &combatants[scratch.sorted_indices[a_slot].1];
                        if attacker.active_strike.is_none() {
                            continue;
                        }
                        scratch.working[a_slot]
                            .active_contacts
                            .record_target(defender.actor_id, false);
                        scratch.events.push(CombatEvent::PerfectEvade {
                            defender: defender.actor_id,
                            attacker: attacker.actor_id,
                            stamina_refund: if refund_idx == Some(cand_idx) {
                                total_refund
                            } else {
                                0
                            },
                            riposte_ready: true,
                        });
                    }
                }
                EvadeWindow::Standard => {
                    for cand_idx in group_start..group_end {
                        let cand = scratch.candidates[cand_idx];
                        if cand.clashed {
                            continue;
                        }
                        let a_slot = cand.attacker_slot;
                        let attacker = &combatants[scratch.sorted_indices[a_slot].1];
                        if attacker.active_strike.is_none() {
                            continue;
                        }
                        scratch.working[a_slot]
                            .active_contacts
                            .record_target(defender.actor_id, false);
                        scratch.events.push(CombatEvent::StandardEvade {
                            defender: defender.actor_id,
                            attacker: attacker.actor_id,
                        });
                    }
                }
            }
            group_start = group_end;
            continue;
        }

        // Snapshot defender state at tick start for symmetric multi-attacker resolution.
        let snap_stamina = scratch.working[d_slot].initial_stamina;
        let snap_exhausted = scratch.working[d_slot].initial_exhausted;
        let snap_combo = scratch.working[d_slot].initial_combo_hits_received;
        let snap_poise_taken = scratch.working[d_slot].initial_poise_damage_taken;
        let snap_immunity = scratch.working[d_slot].initial_immunity_ticks;
        let snap_is_staggered = scratch.working[d_slot].is_staggered;
        let poise_threshold = scratch.working[d_slot].poise_threshold;

        let guard_params = match defender.action {
            CombatActionState::Guard {
                facing,
                guard_ticks,
            } => Some((facing, guard_ticks)),
            _ => None,
        };
        let is_just_guard = guard_params
            .is_some_and(|(_, guard_ticks)| guard_ticks <= JUST_GUARD_MAX_TICKS && !snap_exhausted);

        // Sub-pass 1: classify each simultaneous incoming hit as guarded vs
        // unblocked against the shared defender snapshot, and sum total guard
        // stamina cost and total unblocked poise damage.
        let mut guarded_count = 0u32;
        let mut total_guard_cost = 0u32;
        let mut unblocked_count = 0u8;
        let mut total_unblocked_poise = 0u32;

        for cand_idx in group_start..group_end {
            let cand = scratch.candidates[cand_idx];
            if cand.clashed {
                continue;
            }
            let a_slot = cand.attacker_slot;
            let attacker = &combatants[scratch.sorted_indices[a_slot].1];
            let Some(spec) = attacker.active_strike else {
                continue;
            };
            let attacker_pos = scratch.resolved_pos[a_slot];
            let guarded = guard_params.is_some_and(|(facing, _)| {
                guard_covers_attacker(facing, defender_pos, attacker_pos)
            });
            scratch.candidates[cand_idx].guarded = guarded;

            if guarded {
                let effective_guard_cost = if is_just_guard {
                    (u32::from(spec.guard_stamina_cost) * u32::from(JUST_GUARD_STAMINA_PERMILLE)
                        / PERMILLE_SCALE) as u16
                } else {
                    spec.guard_stamina_cost
                };
                total_guard_cost = total_guard_cost.saturating_add(u32::from(effective_guard_cost));
                guarded_count = guarded_count.saturating_add(1);
            } else {
                let scaled_poise = scale_permille_u32(
                    cand.incoming_poise_scaled,
                    cand.classification.poise_permille(),
                );
                total_unblocked_poise = total_unblocked_poise.saturating_add(scaled_poise);
                unblocked_count = unblocked_count.saturating_add(1);
            }
        }

        let guard_broken = guarded_count > 0 && u32::from(snap_stamina) < total_guard_cost;
        let can_accumulate_poise =
            unblocked_count > 0 && !snap_is_staggered && snap_immunity == 0 && poise_threshold > 0;
        let poise_broke = can_accumulate_poise
            && total_unblocked_poise > 0
            && snap_poise_taken.saturating_add(total_unblocked_poise) >= poise_threshold;

        let combo_index = usize::from(snap_combo).min(COMBO_PRORATION_PERMILLE.len() - 1);
        let proration_permille = COMBO_PRORATION_PERMILLE[combo_index];
        let hitstun_decay = snap_combo.saturating_mul(COMBO_HITSTUN_DECAY_PER_HIT);
        let defender_armor = defender.active_strike.map_or(0, |s| s.hyper_armor_poise);
        let defender_poise_total = defender.remaining_poise().saturating_add(defender_armor);

        let mut stagger_attacker: Option<(u32, u32, ActorId)> = None;

        // Sub-pass 2: apply all simultaneous guarded and unblocked hits
        // symmetrically using the shared defender decisions computed above.
        for cand_idx in group_start..group_end {
            let cand = scratch.candidates[cand_idx];
            if cand.clashed {
                continue;
            }
            let a_slot = cand.attacker_slot;
            let attacker = &combatants[scratch.sorted_indices[a_slot].1];
            let Some(spec) = attacker.active_strike else {
                continue;
            };
            let attacker_pos = scratch.resolved_pos[a_slot];

            // Solid contact occurred (guard or unblocked hit).
            scratch.contacted[a_slot] = true;
            scratch.working[a_slot]
                .active_contacts
                .record_target(defender.actor_id, true);

            if cand.guarded {
                let effective_guard_cost = if is_just_guard {
                    (u32::from(spec.guard_stamina_cost) * u32::from(JUST_GUARD_STAMINA_PERMILLE)
                        / PERMILLE_SCALE) as u16
                } else {
                    spec.guard_stamina_cost
                };
                let spacing_damage =
                    scale_permille_u32(spec.base_damage, cand.spacing.damage_permille());
                let chip_permille = u32::from(spec.chip_permille.min(PERMILLE_SCALE as u16));
                let base_chip = scale_permille_u32(spacing_damage, chip_permille);
                let chip_damage = if is_just_guard {
                    0
                } else if snap_exhausted {
                    base_chip.saturating_mul(2).min(spacing_damage)
                } else {
                    base_chip
                };

                let blockstun_ticks = if is_just_guard {
                    spec.blockstun_ticks
                        .saturating_sub(JUST_GUARD_BLOCKSTUN_REDUCTION_TICKS)
                } else if snap_exhausted {
                    spec.blockstun_ticks
                        .saturating_add(EXHAUSTED_BLOCKSTUN_PENALTY_TICKS)
                } else {
                    spec.blockstun_ticks
                };

                let hitstop_ticks = spec.hitstop_ticks / GUARD_IMPACT_DIVISOR;
                let push_mm = if is_just_guard {
                    spec.pushback_mm / 2
                } else {
                    spec.pushback_mm
                };
                let push_vec = pushback_vector_mm(attacker_pos, defender_pos, spec.facing, push_mm);
                let work = &mut scratch.working[d_slot];
                for axis in 0..3 {
                    work.pushback_accum[axis] += push_vec[axis];
                }
                work.hp = work.hp.saturating_sub(chip_damage);
                work.blockstun_ticks = work.blockstun_ticks.max(blockstun_ticks);
                work.hitstop_ticks = work.hitstop_ticks.max(hitstop_ticks);
                scratch.working[a_slot].hitstop_ticks =
                    scratch.working[a_slot].hitstop_ticks.max(hitstop_ticks);

                if guard_broken {
                    scratch.events.push(CombatEvent::GuardBroken {
                        defender: defender.actor_id,
                        attacker: attacker.actor_id,
                        spacing: cand.spacing,
                        duration_ticks: GUARD_BROKEN_DURATION_TICKS,
                        chip_damage,
                        blockstun_ticks,
                        hitstop_ticks,
                        pushback_mm: push_mm,
                    });
                } else {
                    scratch.events.push(CombatEvent::Blocked {
                        defender: defender.actor_id,
                        attacker: attacker.actor_id,
                        just_guard: is_just_guard,
                        spacing: cand.spacing,
                        chip_damage,
                        stamina_drained: effective_guard_cost,
                        blockstun_ticks,
                        hitstop_ticks,
                        pushback_mm: push_mm,
                    });
                }
            } else {
                // Phase 4: Unblocked Hit — Damage, Poise (*Kuzushi*), Combo Proration, Pushback.
                let spacing_damage =
                    scale_permille_u32(spec.base_damage, cand.spacing.damage_permille());
                let class_damage =
                    scale_permille_u32(spacing_damage, cand.classification.damage_permille());
                let scaled_poise = scale_permille_u32(
                    cand.incoming_poise_scaled,
                    cand.classification.poise_permille(),
                );
                let final_damage = scale_permille_u32(class_damage, u32::from(proration_permille));

                let raw_hitstun = spec
                    .hitstun_ticks
                    .saturating_add(cand.classification.hitstun_bonus_ticks());
                let mut final_hitstun = raw_hitstun.saturating_sub(hitstun_decay);

                // Armored trades where the defender's poise holds against the
                // combined simultaneous poise assault resist hitstun.
                if cand.classification == HitClassification::ArmoredTrade
                    && !poise_broke
                    && defender_poise_total >= total_unblocked_poise
                {
                    final_hitstun = 0;
                }

                let push_vec =
                    pushback_vector_mm(attacker_pos, defender_pos, spec.facing, spec.pushback_mm);
                let work = &mut scratch.working[d_slot];
                work.hp = work.hp.saturating_sub(final_damage);
                work.hitstun_ticks = work.hitstun_ticks.max(final_hitstun);
                work.hitstop_ticks = work.hitstop_ticks.max(spec.hitstop_ticks);
                for axis in 0..3 {
                    work.pushback_accum[axis] += push_vec[axis];
                }
                scratch.working[a_slot].hitstop_ticks = scratch.working[a_slot]
                    .hitstop_ticks
                    .max(spec.hitstop_ticks);

                let better_stagger_source = match stagger_attacker {
                    None => true,
                    Some((best_poise, best_dmg, _)) => {
                        (scaled_poise, final_damage) > (best_poise, best_dmg)
                    }
                };
                if better_stagger_source {
                    stagger_attacker = Some((scaled_poise, final_damage, attacker.actor_id));
                }

                scratch.events.push(CombatEvent::Hit {
                    defender: defender.actor_id,
                    attacker: attacker.actor_id,
                    spacing: cand.spacing,
                    classification: cand.classification,
                    damage: final_damage,
                    poise_damage: scaled_poise,
                    proration_permille,
                    hitstun_ticks: final_hitstun,
                    hitstop_ticks: spec.hitstop_ticks,
                    pushback_mm: spec.pushback_mm,
                });
            }
        }

        // Finalize defender's simultaneous guard, combo, and poise-break state.
        if guarded_count > 0 {
            let work = &mut scratch.working[d_slot];
            if guard_broken {
                work.stamina = 0;
                work.exhausted = true;
                work.guard_broken_ticks = work.guard_broken_ticks.max(GUARD_BROKEN_DURATION_TICKS);
            } else {
                let drained = u16::try_from(total_guard_cost).unwrap_or(u16::MAX);
                work.stamina = snap_stamina.saturating_sub(drained);
                if work.stamina == 0 {
                    work.exhausted = true;
                }
            }
        }

        if unblocked_count > 0 {
            let work = &mut scratch.working[d_slot];
            work.combo_hits_received = snap_combo.saturating_add(unblocked_count);
            if can_accumulate_poise && total_unblocked_poise > 0 {
                if poise_broke {
                    work.poise_damage_taken = 0;
                    work.staggered_ticks = work.staggered_ticks.max(STAGGER_DURATION_TICKS);
                    work.post_stagger_immunity_ticks = work
                        .post_stagger_immunity_ticks
                        .max(POST_STAGGER_IMMUNITY_TICKS);
                    let immunity_after = work.post_stagger_immunity_ticks;
                    if let Some((_, _, stagger_source)) = stagger_attacker {
                        scratch.events.push(CombatEvent::Staggered {
                            actor: defender.actor_id,
                            attacker: stagger_source,
                            duration_ticks: STAGGER_DURATION_TICKS,
                            post_stagger_immunity_ticks: immunity_after,
                        });
                    }
                } else {
                    work.poise_damage_taken =
                        snap_poise_taken.saturating_add(total_unblocked_poise);
                }
            }
        }

        group_start = group_end;
    }

    // Phase 1/4 Whiff Penalty: active valid strikes outside sanctuary that made
    // zero solid contact incur `whiff_extra_recovery_ticks`.
    for slot in 0..count {
        let snap = &combatants[scratch.sorted_indices[slot].1];
        if scratch.working[slot].initial_hp == 0 || snap.in_sanctuary {
            continue;
        }
        if snap.action != CombatActionState::Active || snap.held {
            continue;
        }
        let Some(spec) = snap.active_strike.filter(StrikeSpec::is_valid) else {
            continue;
        };
        if !scratch.contacted[slot] {
            scratch.working[slot].whiffed = true;
            scratch.working[slot].extra_recovery_ticks = spec.whiff_extra_recovery_ticks;
            scratch.events.push(CombatEvent::Whiff {
                attacker: snap.actor_id,
                attack_id: spec.attack_id,
                extra_recovery_ticks: spec.whiff_extra_recovery_ticks,
            });
        }
    }

    // Materialize canonical outcomes sorted by ActorId.
    for slot in 0..count {
        let snap = &combatants[scratch.sorted_indices[slot].1];
        let work = &scratch.working[slot];
        let pushback_delta_mm = [
            clamp_i128_to_i64(work.pushback_accum[0]),
            clamp_i128_to_i64(work.pushback_accum[1]),
            clamp_i128_to_i64(work.pushback_accum[2]),
        ];
        let resolved_pos = scratch.resolved_pos[slot];
        let final_pos_mm = [
            resolved_pos[0].saturating_add(pushback_delta_mm[0]),
            resolved_pos[1].saturating_add(pushback_delta_mm[1]),
            resolved_pos[2].saturating_add(pushback_delta_mm[2]),
        ];
        scratch.outcomes.push(CombatantOutcome {
            actor_id: snap.actor_id,
            hp: work.hp,
            max_hp: work.max_hp,
            stamina: work.stamina,
            max_stamina: work.max_stamina,
            exhausted: work.exhausted,
            poise_damage_taken: work.poise_damage_taken,
            poise_threshold: work.poise_threshold,
            combo_hits_received: work.combo_hits_received,
            post_stagger_immunity_ticks: work.post_stagger_immunity_ticks,
            final_pos_mm,
            pushback_delta_mm,
            damage_taken: work.initial_hp.saturating_sub(work.hp),
            hitstun_ticks: work.hitstun_ticks,
            blockstun_ticks: work.blockstun_ticks,
            hitstop_ticks: work.hitstop_ticks,
            guard_broken_ticks: work.guard_broken_ticks,
            staggered_ticks: work.staggered_ticks,
            extra_recovery_ticks: work.extra_recovery_ticks,
            riposte_ready: work.riposte_ready,
            whiffed: work.whiffed,
            clashed: work.clashed,
            defeated: work.hp == 0,
            active_contacts: work.active_contacts,
        });
    }

    Ok(CombatTickView {
        outcomes: &scratch.outcomes,
        events: &scratch.events,
    })
}

/// Convenience one-shot 4-phase simultaneous combat tick resolver returning
/// owned outcomes in a canonical `BTreeMap<ActorId, CombatantOutcome>`.
pub fn resolve_combat_tick(
    ruleset: CombatRuleset,
    combatants: &[CombatantSnapshot],
) -> Result<CombatTickResolution, CombatError> {
    let mut scratch = CombatScratch::with_capacity(combatants.len());
    let view = resolve_combat_tick_into(ruleset, combatants, &mut scratch)?;
    let mut outcomes = BTreeMap::new();
    for outcome in view.outcomes {
        outcomes.insert(outcome.actor_id, *outcome);
    }
    Ok(CombatTickResolution {
        outcomes,
        events: view.events.to_vec(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DODGE_RECOVERY_TICKS, DODGE_TICKS, MAX_STAMINA};
    use proptest::prelude::*;

    fn fighter(id: u64, x_mm: i64) -> CombatantSnapshot {
        CombatantSnapshot {
            actor_id: ActorId(id),
            faction: CombatFaction::Player,
            pos_mm: [x_mm, 850, 0],
            move_delta_mm: [0, 0, 0],
            hp: 1_000,
            max_hp: 1_000,
            stamina: MAX_STAMINA,
            max_stamina: MAX_STAMINA,
            exhausted: false,
            poise_damage_taken: 0,
            poise_threshold: 100,
            combo_hits_received: 0,
            post_stagger_immunity_ticks: 0,
            in_sanctuary: false,
            duel_id: Some(1),
            action: CombatActionState::Neutral,
            active_strike: None,
            held: false,
            active_contacts: ActiveAttackContacts::empty(),
        }
    }

    fn apply_outcome(prev: &CombatantSnapshot, outcome: &CombatantOutcome) -> CombatantSnapshot {
        CombatantSnapshot {
            pos_mm: outcome.final_pos_mm,
            move_delta_mm: [0, 0, 0],
            hp: outcome.hp,
            max_hp: outcome.max_hp,
            stamina: outcome.stamina,
            max_stamina: outcome.max_stamina,
            exhausted: outcome.exhausted,
            poise_damage_taken: outcome.poise_damage_taken,
            poise_threshold: outcome.poise_threshold,
            combo_hits_received: outcome.combo_hits_received,
            post_stagger_immunity_ticks: outcome.post_stagger_immunity_ticks,
            active_contacts: outcome.active_contacts,
            ..*prev
        }
    }

    #[test]
    fn sanctuary_and_pvp_consent_gate_blocks_unconsented_hits() {
        let mut attacker = fighter(1, 0);
        attacker.action = CombatActionState::Active;
        attacker.active_strike = Some(StrikeSpec::light(1, [1, 0]));
        let mut target = fighter(2, 1_800);

        // 1. PvE forbids Player-vs-Player even with a duel_id.
        let pve_pvp = resolve_combat_tick(CombatRuleset::Pve, &[attacker, target]).unwrap();
        assert_eq!(pve_pvp.outcomes[&ActorId(2)].damage_taken, 0);
        assert!(pve_pvp.events.contains(&CombatEvent::HitSuppressed {
            attacker: ActorId(1),
            target: ActorId(2),
            reason: SuppressionReason::NonConsensualPvp,
        }));

        // 2. PvE allows Player-vs-HostileNpc outside sanctuary.
        let mut npc = target;
        npc.faction = CombatFaction::HostileNpc;
        npc.duel_id = None;
        let pve_npc = resolve_combat_tick(CombatRuleset::Pve, &[attacker, npc]).unwrap();
        assert!(pve_npc.outcomes[&ActorId(2)].damage_taken > 0);

        // 3. Sanctuary blocks PvE and PvP even with matching duel_id.
        let mut in_sanctuary_target = target;
        in_sanctuary_target.in_sanctuary = true;
        let sanctuary_res =
            resolve_combat_tick(CombatRuleset::PvpDuel, &[attacker, in_sanctuary_target]).unwrap();
        assert_eq!(sanctuary_res.outcomes[&ActorId(2)].damage_taken, 0);
        assert!(sanctuary_res.events.contains(&CombatEvent::HitSuppressed {
            attacker: ActorId(1),
            target: ActorId(2),
            reason: SuppressionReason::TargetInSanctuary,
        }));

        let mut in_sanctuary_attacker = attacker;
        in_sanctuary_attacker.in_sanctuary = true;
        let att_sanc =
            resolve_combat_tick(CombatRuleset::PvpDuel, &[in_sanctuary_attacker, target]).unwrap();
        assert_eq!(att_sanc.outcomes[&ActorId(2)].damage_taken, 0);
        assert!(att_sanc.events.contains(&CombatEvent::HitSuppressed {
            attacker: ActorId(1),
            target: ActorId(2),
            reason: SuppressionReason::AttackerInSanctuary,
        }));

        // 4. PvpDuel rejects missing or mismatched duel_id.
        target.duel_id = Some(99);
        let mismatch = resolve_combat_tick(CombatRuleset::PvpDuel, &[attacker, target]).unwrap();
        assert_eq!(mismatch.outcomes[&ActorId(2)].damage_taken, 0);
        assert!(mismatch.events.contains(&CombatEvent::HitSuppressed {
            attacker: ActorId(1),
            target: ActorId(2),
            reason: SuppressionReason::MismatchedDuelConsent,
        }));

        target.duel_id = None;
        let missing = resolve_combat_tick(CombatRuleset::PvpDuel, &[attacker, target]).unwrap();
        assert_eq!(missing.outcomes[&ActorId(2)].damage_taken, 0);
        assert!(missing.events.contains(&CombatEvent::HitSuppressed {
            attacker: ActorId(1),
            target: ActorId(2),
            reason: SuppressionReason::MismatchedDuelConsent,
        }));

        // 5. PvpDuel allows matching duel_id outside sanctuary.
        target.duel_id = Some(1);
        let consented = resolve_combat_tick(CombatRuleset::PvpDuel, &[attacker, target]).unwrap();
        assert!(consented.outcomes[&ActorId(2)].damage_taken > 0);
    }

    #[test]
    fn simultaneous_mutual_clash_is_symmetric_and_order_independent() {
        let mut a = fighter(10, 0);
        a.action = CombatActionState::Active;
        a.active_strike = Some(StrikeSpec::light(1, [1, 0]));

        let mut b = fighter(20, 1_800);
        b.action = CombatActionState::Active;
        b.active_strike = Some(StrikeSpec::light(2, [-1, 0]));

        let ab = resolve_combat_tick(CombatRuleset::PvpDuel, &[a, b]).unwrap();
        let ba = resolve_combat_tick(CombatRuleset::PvpDuel, &[b, a]).unwrap();
        assert_eq!(ab, ba);

        let out_a = ab.outcomes[&ActorId(10)];
        let out_b = ab.outcomes[&ActorId(20)];
        assert!(out_a.clashed && out_b.clashed);
        assert_eq!(out_a.damage_taken, 0);
        assert_eq!(out_b.damage_taken, 0);
        assert!(!out_a.whiffed && !out_b.whiffed);
        assert_eq!(
            out_a.pushback_delta_mm[0],
            -i64::from(CLASH_MIN_PUSHBACK_MM)
        );
        assert_eq!(out_b.pushback_delta_mm[0], i64::from(CLASH_MIN_PUSHBACK_MM));
        assert_eq!(out_a.hitstop_ticks, LIGHT_HITSTOP_TICKS);
        assert_eq!(out_b.hitstop_ticks, LIGHT_HITSTOP_TICKS);
        assert_eq!(
            ab.events,
            vec![CombatEvent::Clash {
                actor_a: ActorId(10),
                actor_b: ActorId(20),
                pushback_mm: CLASH_MIN_PUSHBACK_MM,
                hitstop_ticks: LIGHT_HITSTOP_TICKS,
            }]
        );
    }

    #[test]
    fn maai_spacing_sweet_spot_jam_standard_and_whiff_recovery() {
        let mut attacker = fighter(1, 0);
        attacker.action = CombatActionState::Active;
        let spec = StrikeSpec::light(7, [1, 0]);
        attacker.active_strike = Some(spec);

        // Jam: < 35% of 2500 mm = < 875 mm (e.g. 700 mm).
        let jam_target = fighter(2, 700);
        let jam_res = resolve_combat_tick(CombatRuleset::PvpDuel, &[attacker, jam_target]).unwrap();
        assert_eq!(jam_res.outcomes[&ActorId(2)].damage_taken, 75);
        assert!(jam_res.events.iter().any(|e| matches!(
            e,
            CombatEvent::Hit {
                spacing: SpacingClass::Jam,
                damage: 75,
                ..
            }
        )));

        // Standard: 35%..60% (e.g. 1200 mm).
        let std_target = fighter(2, 1_200);
        let std_res = resolve_combat_tick(CombatRuleset::PvpDuel, &[attacker, std_target]).unwrap();
        assert_eq!(std_res.outcomes[&ActorId(2)].damage_taken, 100);
        assert!(std_res.events.iter().any(|e| matches!(
            e,
            CombatEvent::Hit {
                spacing: SpacingClass::Standard,
                damage: 100,
                ..
            }
        )));

        // SweetSpot: 60%..=95% of 2500 mm = 1500..=2375 mm (e.g. 2000 mm).
        let sweet_target = fighter(2, 2_000);
        let sweet_res =
            resolve_combat_tick(CombatRuleset::PvpDuel, &[attacker, sweet_target]).unwrap();
        assert_eq!(sweet_res.outcomes[&ActorId(2)].damage_taken, 115);
        assert!(sweet_res.events.iter().any(|e| matches!(
            e,
            CombatEvent::Hit {
                spacing: SpacingClass::SweetSpot,
                damage: 115,
                poise_damage: 36,
                ..
            }
        )));

        // Phase 1 movement delta steps attacker into SweetSpot from Standard.
        let mut stepping = attacker;
        stepping.pos_mm = [500, 850, 0];
        stepping.move_delta_mm = [-500, 0, 0];
        let moved_res =
            resolve_combat_tick(CombatRuleset::PvpDuel, &[stepping, sweet_target]).unwrap();
        assert_eq!(moved_res.outcomes[&ActorId(2)].damage_taken, 115);

        // Whiff: target out of reach (> 2800 mm) incurs extra recovery ticks.
        let far_target = fighter(2, 4_000);
        let whiff_res =
            resolve_combat_tick(CombatRuleset::PvpDuel, &[attacker, far_target]).unwrap();
        assert_eq!(whiff_res.outcomes[&ActorId(2)].damage_taken, 0);
        assert!(whiff_res.outcomes[&ActorId(1)].whiffed);
        assert_eq!(
            whiff_res.outcomes[&ActorId(1)].extra_recovery_ticks,
            spec.whiff_extra_recovery_ticks
        );
        assert!(whiff_res.events.contains(&CombatEvent::Whiff {
            attacker: ActorId(1),
            attack_id: 7,
            extra_recovery_ticks: spec.whiff_extra_recovery_ticks,
        }));
    }

    #[test]
    fn counter_hit_punish_counter_and_armored_trade() {
        let mut attacker = fighter(1, 0);
        attacker.action = CombatActionState::Active;
        attacker.active_strike = Some(StrikeSpec::light(1, [1, 0]));

        // CounterHit: target in Startup at Standard spacing (1200 mm).
        let mut startup_target = fighter(2, 1_200);
        startup_target.action = CombatActionState::Startup;
        let counter =
            resolve_combat_tick(CombatRuleset::PvpDuel, &[attacker, startup_target]).unwrap();
        assert_eq!(counter.outcomes[&ActorId(2)].damage_taken, 120);
        assert_eq!(
            counter.outcomes[&ActorId(2)].hitstun_ticks,
            LIGHT_FLINCH_TICKS + COUNTER_HIT_HITSTUN_BONUS_TICKS
        );
        assert!(counter.events.iter().any(|e| matches!(
            e,
            CombatEvent::Hit {
                classification: HitClassification::CounterHit,
                ..
            }
        )));

        // PunishCounter: target in locked recovery punish window.
        let mut punish_target = fighter(2, 1_200);
        punish_target.action = CombatActionState::Recovery { punishable: true };
        let punish =
            resolve_combat_tick(CombatRuleset::PvpDuel, &[attacker, punish_target]).unwrap();
        assert_eq!(punish.outcomes[&ActorId(2)].damage_taken, 130);
        assert_eq!(
            punish.outcomes[&ActorId(2)].hitstun_ticks,
            LIGHT_FLINCH_TICKS + PUNISH_COUNTER_HITSTUN_BONUS_TICKS
        );
        assert!(punish.events.iter().any(|e| matches!(
            e,
            CombatEvent::Hit {
                classification: HitClassification::PunishCounter,
                ..
            }
        )));

        // ArmoredTrade: heavy armored attacker vs light low-poise defender simultaneously.
        let mut heavy_a = fighter(1, 0);
        heavy_a.action = CombatActionState::Active;
        heavy_a.poise_threshold = 120;
        heavy_a.active_strike = Some(StrikeSpec::heavy(10, [1, 0]));

        let mut light_b = fighter(2, 1_200);
        light_b.action = CombatActionState::Active;
        light_b.poise_threshold = 50;
        light_b.active_strike = Some(StrikeSpec::light(11, [-1, 0]));

        let trade = resolve_combat_tick(CombatRuleset::PvpDuel, &[heavy_a, light_b]).unwrap();
        let trade_rev = resolve_combat_tick(CombatRuleset::PvpDuel, &[light_b, heavy_a]).unwrap();
        assert_eq!(trade, trade_rev);
        // Heavy attacker armors through light hit: takes damage, 0 hitstun, no stagger.
        assert_eq!(trade.outcomes[&ActorId(1)].damage_taken, 100);
        assert_eq!(trade.outcomes[&ActorId(1)].hitstun_ticks, 0);
        assert_eq!(trade.outcomes[&ActorId(1)].staggered_ticks, 0);
        // Light defender's poise (50) is broken by heavy poise damage (75): staggers.
        assert_eq!(trade.outcomes[&ActorId(2)].damage_taken, 160);
        assert_eq!(
            trade.outcomes[&ActorId(2)].staggered_ticks,
            STAGGER_DURATION_TICKS
        );
        assert!(
            trade.outcomes[&ActorId(2)].post_stagger_immunity_ticks >= POST_STAGGER_IMMUNITY_TICKS
        );
    }

    /// Armor decides a hit only where poise cannot break, so A has just been
    /// staggered here. Otherwise the same hit staggers through the armor.
    #[test]
    fn a_strike_held_by_hitstop_keeps_its_hyper_armor_against_a_third_fighter() {
        // A's heavy has hit B, and hitstop holds A when C strikes from behind.
        let mut a = fighter(1, 0);
        a.action = CombatActionState::Active;
        a.active_strike = Some(StrikeSpec::heavy(10, [1, 0]));
        a.active_contacts = ActiveAttackContacts::for_attack(10);
        a.active_contacts.record_target(ActorId(2), true);
        a.poise_damage_taken = 90;
        a.post_stagger_immunity_ticks = 20;
        a.held = true;
        // In A's reach and out of C's.
        let b = fighter(2, 1_600);
        let mut c = fighter(3, -1_400);
        c.action = CombatActionState::Active;
        c.active_strike = Some(StrikeSpec::light(11, [1, 0]));
        let tick = |a: CombatantSnapshot, b: CombatantSnapshot| {
            resolve_combat_tick(CombatRuleset::PvpDuel, &[a, b, c]).unwrap()
        };

        let held = tick(a, b);
        assert_eq!(
            held,
            resolve_combat_tick(CombatRuleset::PvpDuel, &[c, b, a]).unwrap()
        );
        let out = held.outcomes[&ActorId(1)];
        assert!(out.damage_taken > 0, "C must land the hit");
        assert_eq!((out.hitstun_ticks, out.staggered_ticks), (0, 0));
        assert!(held.events.iter().any(|event| matches!(
            event,
            CombatEvent::Hit {
                defender: ActorId(1),
                attacker: ActorId(3),
                classification: HitClassification::ArmoredTrade,
                ..
            }
        )));
        assert_eq!(out.active_contacts, a.active_contacts);
        assert_eq!(held.outcomes[&ActorId(2)].damage_taken, 0);

        // The hold changes nothing about how A takes the hit.
        assert_eq!(tick(CombatantSnapshot { held: false, ..a }, b), held);
        // Without the strike the same hit flinches A.
        let bare = CombatantSnapshot {
            active_strike: None,
            ..a
        };
        assert!(tick(bare, b).outcomes[&ActorId(1)].hitstun_ticks > 0);

        // Someone who steps into a held strike is hit only after the release,
        // and a held strike that has touched nobody has not missed yet.
        let fresh = CombatantSnapshot {
            active_contacts: ActiveAttackContacts::for_attack(10),
            ..a
        };
        let waiting = tick(fresh, b);
        assert_eq!(waiting.outcomes[&ActorId(2)].damage_taken, 0);
        assert!(!waiting.outcomes[&ActorId(1)].whiffed);
        let released = tick(
            CombatantSnapshot {
                held: false,
                ..fresh
            },
            b,
        );
        assert!(released.outcomes[&ActorId(2)].damage_taken > 0);
    }

    #[test]
    fn perfect_evade_standard_evade_and_dodge_window_alignment() {
        let mut attacker = fighter(1, 0);
        attacker.action = CombatActionState::Active;
        attacker.active_strike = Some(StrikeSpec::heavy(5, [1, 0]));

        // PerfectEvade on offsets 4..=9: 0 damage, +120 stamina refund, RiposteReady.
        for offset in 4..=9 {
            let mut defender = fighter(2, 1_500);
            defender.stamina = 300;
            defender.action = CombatActionState::Dodge { offset };
            let res = resolve_combat_tick(CombatRuleset::PvpDuel, &[attacker, defender]).unwrap();
            let out = res.outcomes[&ActorId(2)];
            assert_eq!(out.damage_taken, 0, "offset {offset}");
            assert_eq!(out.stamina, 420, "offset {offset}");
            assert!(out.riposte_ready, "offset {offset}");
            assert!(res.outcomes[&ActorId(1)].whiffed, "offset {offset}");
            assert!(res.events.contains(&CombatEvent::PerfectEvade {
                defender: ActorId(2),
                attacker: ActorId(1),
                stamina_refund: PERFECT_EVADE_STAMINA_REFUND,
                riposte_ready: true,
            }));
        }

        // PerfectEvade stamina refund clamps at max_stamina.
        let mut near_full = fighter(2, 1_500);
        near_full.stamina = MAX_STAMINA - 20;
        near_full.action = CombatActionState::Dodge { offset: 4 };
        let clamped = resolve_combat_tick(CombatRuleset::PvpDuel, &[attacker, near_full]).unwrap();
        assert_eq!(clamped.outcomes[&ActorId(2)].stamina, MAX_STAMINA);
        assert!(clamped.events.contains(&CombatEvent::PerfectEvade {
            defender: ActorId(2),
            attacker: ActorId(1),
            stamina_refund: 20,
            riposte_ready: true,
        }));

        // StandardEvade on offsets 10..=15: 0 damage, 0 refund, no RiposteReady.
        for offset in 10..=15 {
            let mut defender = fighter(2, 1_500);
            defender.stamina = 300;
            defender.action = CombatActionState::Dodge { offset };
            let res = resolve_combat_tick(CombatRuleset::PvpDuel, &[attacker, defender]).unwrap();
            let out = res.outcomes[&ActorId(2)];
            assert_eq!(out.damage_taken, 0, "offset {offset}");
            assert_eq!(out.stamina, 300, "offset {offset}");
            assert!(!out.riposte_ready, "offset {offset}");
            assert!(res.events.contains(&CombatEvent::StandardEvade {
                defender: ActorId(2),
                attacker: ActorId(1),
            }));
        }

        // Offsets either side of the i-frames take the hit.
        for offset in [0, 3, 16, 19] {
            let mut defender = fighter(2, 1_500);
            defender.action = CombatActionState::Dodge { offset };
            let res = resolve_combat_tick(CombatRuleset::PvpDuel, &[attacker, defender]).unwrap();
            assert!(
                res.outcomes[&ActorId(2)].damage_taken > 0,
                "offset {offset}"
            );
        }

        // Verify bridge alignment with `dodge::Dodge` across all 44 ticks.
        let mut dodge = Dodge::new([1, 0]);
        for offset in 0..(DODGE_TICKS + DODGE_RECOVERY_TICKS) {
            dodge.advance();
            assert_eq!(
                evade_window_from_dodge(dodge),
                evade_window_for_offset(offset),
                "dodge offset {offset}"
            );
        }
    }

    #[test]
    fn just_guard_standard_guard_guard_broken_and_exhausted_penalty() {
        let mut attacker = fighter(1, 0);
        attacker.action = CombatActionState::Active;
        attacker.active_strike = Some(StrikeSpec::heavy(3, [1, 0]));

        // 1. JustGuard (guard_ticks <= 4): 0 chip, -2 blockstun, 50% stamina drain (75).
        let mut just_def = fighter(2, 1_200);
        just_def.stamina = 300;
        just_def.action = CombatActionState::Guard {
            facing: [-1, 0],
            guard_ticks: JUST_GUARD_MAX_TICKS,
        };
        let jg = resolve_combat_tick(CombatRuleset::PvpDuel, &[attacker, just_def]).unwrap();
        let jg_out = jg.outcomes[&ActorId(2)];
        assert_eq!(jg_out.damage_taken, 0);
        assert_eq!(jg_out.stamina, 300 - 75);
        assert_eq!(
            jg_out.blockstun_ticks,
            HEAVY_BLOCKSTUN_TICKS - JUST_GUARD_BLOCKSTUN_REDUCTION_TICKS
        );
        assert_eq!(jg_out.guard_broken_ticks, 0);

        // 2. Standard Guard (guard_ticks > 4): 25% chip (40), full 150 drain, normal blockstun.
        let mut std_def = fighter(2, 1_200);
        std_def.stamina = 300;
        std_def.action = CombatActionState::Guard {
            facing: [-1, 0],
            guard_ticks: 5,
        };
        let sg = resolve_combat_tick(CombatRuleset::PvpDuel, &[attacker, std_def]).unwrap();
        let sg_out = sg.outcomes[&ActorId(2)];
        assert_eq!(sg_out.damage_taken, 40);
        assert_eq!(sg_out.stamina, 150);
        assert_eq!(sg_out.blockstun_ticks, HEAVY_BLOCKSTUN_TICKS);
        assert_eq!(sg_out.guard_broken_ticks, 0);

        // 3. GuardBroken when stamina < guard_stamina_cost (150): 24 ticks guard break.
        let mut low_def = std_def;
        low_def.stamina = 100;
        let gb = resolve_combat_tick(CombatRuleset::PvpDuel, &[attacker, low_def]).unwrap();
        let gb_out = gb.outcomes[&ActorId(2)];
        assert_eq!(gb_out.stamina, 0);
        assert!(gb_out.exhausted);
        assert_eq!(gb_out.guard_broken_ticks, GUARD_BROKEN_DURATION_TICKS);
        assert!(gb.events.iter().any(|e| matches!(
            e,
            CombatEvent::GuardBroken {
                duration_ticks: GUARD_BROKEN_DURATION_TICKS,
                ..
            }
        )));

        // 4. Exhausted penalty: +4 extra blockstun and doubled chip (80 instead of 40).
        let mut exh_def = std_def;
        exh_def.exhausted = true;
        exh_def.stamina = 200;
        let exh = resolve_combat_tick(CombatRuleset::PvpDuel, &[attacker, exh_def]).unwrap();
        let exh_out = exh.outcomes[&ActorId(2)];
        assert_eq!(exh_out.damage_taken, 80);
        assert_eq!(
            exh_out.blockstun_ticks,
            HEAVY_BLOCKSTUN_TICKS + EXHAUSTED_BLOCKSTUN_PENALTY_TICKS
        );

        // 4b. Zero stamina (even with exhausted=false and guard_ticks <= 4) still
        // incurs the exhausted penalty and triggers GuardBroken.
        let mut zero_stam_def = just_def;
        zero_stam_def.stamina = 0;
        zero_stam_def.exhausted = false;
        let zs = resolve_combat_tick(CombatRuleset::PvpDuel, &[attacker, zero_stam_def]).unwrap();
        let zs_out = zs.outcomes[&ActorId(2)];
        assert_eq!(zs_out.damage_taken, 80);
        assert_eq!(
            zs_out.blockstun_ticks,
            HEAVY_BLOCKSTUN_TICKS + EXHAUSTED_BLOCKSTUN_PENALTY_TICKS
        );
        assert_eq!(zs_out.guard_broken_ticks, GUARD_BROKEN_DURATION_TICKS);

        // 5. Guard facing away does not block.
        let mut back_def = std_def;
        back_def.action = CombatActionState::Guard {
            facing: [1, 0],
            guard_ticks: 1,
        };
        let back = resolve_combat_tick(CombatRuleset::PvpDuel, &[attacker, back_def]).unwrap();
        assert_eq!(back.outcomes[&ActorId(2)].damage_taken, HEAVY_BASE_DAMAGE);
    }

    #[test]
    fn combo_proration_hitstun_decay_post_stagger_immunity_and_pushback_spacing() {
        let mut attacker = fighter(1, 0);
        attacker.action = CombatActionState::Active;
        let mut light = StrikeSpec::light(1, [1, 0]);
        light.poise_damage = 40;
        light.pushback_mm = 400;
        attacker.active_strike = Some(light);

        let mut defender = fighter(2, 1_200);
        defender.poise_threshold = 70;

        let expected_damages = [100_u32, 85, 70, 55, 40, 40];
        let expected_hitstuns = [9_u8, 7, 5, 3, 1, 0];
        let mut stagger_ticks = Vec::new();

        for (step, (&exp_dmg, &exp_stun)) in expected_damages
            .iter()
            .zip(expected_hitstuns.iter())
            .enumerate()
        {
            // Each combo follow-up uses a fresh attack_id; hold defender at
            // Standard spacing to isolate combo proration & immunity.
            light.attack_id = step as u32 + 1;
            attacker.active_strike = Some(light);
            defender.pos_mm = [1_200, 850, 0];
            let res = resolve_combat_tick(CombatRuleset::PvpDuel, &[attacker, defender]).unwrap();
            let out = res.outcomes[&ActorId(2)];
            assert_eq!(out.damage_taken, exp_dmg, "combo hit {step}");
            assert_eq!(out.hitstun_ticks, exp_stun, "combo hit {step}");
            assert_eq!(out.pushback_delta_mm[0], 400, "combo hit {step}");
            if out.staggered_ticks > 0 {
                stagger_ticks.push(step);
                assert!(out.post_stagger_immunity_ticks >= POST_STAGGER_IMMUNITY_TICKS);
            }
            attacker = apply_outcome(&attacker, &res.outcomes[&ActorId(1)]);
            defender = apply_outcome(&defender, &out);
        }

        // Poise breaks on hit 1 (40 + 40 >= 70), then immunity blocks all
        // subsequent staggers across hits 2..=5 (no infinite stunlock).
        assert_eq!(stagger_ticks, vec![1]);

        // Verify pushback naturally pushes target out of light reach to reset neutral spacing.
        let mut chain_att = fighter(1, 0);
        chain_att.action = CombatActionState::Active;
        let mut chain_def = fighter(2, 1_200);
        let mut hits_landed = 0_u32;
        for step in 0..10u32 {
            light.attack_id = 100 + step;
            chain_att.active_strike = Some(light);
            let res = resolve_combat_tick(CombatRuleset::PvpDuel, &[chain_att, chain_def]).unwrap();
            if res.outcomes[&ActorId(1)].whiffed {
                break;
            }
            hits_landed += 1;
            chain_att = apply_outcome(&chain_att, &res.outcomes[&ActorId(1)]);
            chain_def = apply_outcome(&chain_def, &res.outcomes[&ActorId(2)]);
        }
        assert!(hits_landed > 0 && hits_landed <= 5);
        assert!(chain_def.pos_mm[0] > i64::from(STRIKE_REACH_MM));
    }

    #[test]
    fn post_stagger_immunity_holds_across_18_stagger_and_6_recovery_ticks() {
        let mut attacker = fighter(1, 0);
        attacker.action = CombatActionState::Active;
        let mut heavy = StrikeSpec::heavy(1, [1, 0]);
        heavy.poise_damage = 100;
        heavy.base_damage = 10;
        heavy.pushback_mm = 0;

        let mut defender = fighter(2, 1_200);
        defender.hp = 10_000;
        defender.max_hp = 10_000;
        defender.poise_threshold = 70;

        // Tick 0: initial poise break triggers 18-tick stagger + 6-tick immunity.
        attacker.active_strike = Some(heavy);
        let tick0 = resolve_combat_tick(CombatRuleset::PvpDuel, &[attacker, defender]).unwrap();
        let out0 = tick0.outcomes[&ActorId(2)];
        assert_eq!(out0.staggered_ticks, STAGGER_DURATION_TICKS);
        assert_eq!(
            out0.post_stagger_immunity_ticks,
            POST_STAGGER_IMMUNITY_TICKS
        );
        attacker = apply_outcome(&attacker, &tick0.outcomes[&ActorId(1)]);
        defender = apply_outcome(&defender, &out0);

        // Ticks 1..=18: while Staggered, poise breaks are rejected and immunity
        // MUST NOT decrement (remains 6 throughout all 18 stagger ticks).
        for stagger_tick in 0..STAGGER_DURATION_TICKS {
            heavy.attack_id = 10 + u32::from(stagger_tick);
            attacker.active_strike = Some(heavy);
            defender.action = CombatActionState::Staggered {
                remaining_ticks: STAGGER_DURATION_TICKS - stagger_tick,
            };
            let res = resolve_combat_tick(CombatRuleset::PvpDuel, &[attacker, defender]).unwrap();
            let out = res.outcomes[&ActorId(2)];
            assert_eq!(
                out.staggered_ticks, 0,
                "staggered actor must not re-stagger on stagger tick {stagger_tick}"
            );
            assert_eq!(
                out.post_stagger_immunity_ticks, POST_STAGGER_IMMUNITY_TICKS,
                "immunity must not decrement while Staggered (tick {stagger_tick})"
            );
            assert_eq!(out.poise_damage_taken, 0);
            assert!(
                !res.events
                    .iter()
                    .any(|e| matches!(e, CombatEvent::Staggered { .. }))
            );
            attacker = apply_outcome(&attacker, &res.outcomes[&ActorId(1)]);
            defender = apply_outcome(&defender, &out);
        }

        // Ticks 19..=24: stagger recovery ended; immunity counts down 6 -> 0
        // across 6 recovery ticks while continuing to reject poise breaks.
        defender.action = CombatActionState::Neutral;
        for recovery_tick in 0..POST_STAGGER_IMMUNITY_TICKS {
            heavy.attack_id = 100 + u32::from(recovery_tick);
            attacker.active_strike = Some(heavy);
            let res = resolve_combat_tick(CombatRuleset::PvpDuel, &[attacker, defender]).unwrap();
            let out = res.outcomes[&ActorId(2)];
            assert_eq!(
                out.staggered_ticks, 0,
                "post-stagger immunity must hold on recovery tick {recovery_tick}"
            );
            assert_eq!(
                out.post_stagger_immunity_ticks,
                POST_STAGGER_IMMUNITY_TICKS - 1 - recovery_tick,
                "immunity should decrement on recovery tick {recovery_tick}"
            );
            assert_eq!(out.poise_damage_taken, 0);
            attacker = apply_outcome(&attacker, &res.outcomes[&ActorId(1)]);
            defender = apply_outcome(&defender, &out);
        }
        assert_eq!(defender.post_stagger_immunity_ticks, 0);

        // Tick 25: after all 18 stagger + 6 post-stagger ticks, poise can break again.
        heavy.attack_id = 200;
        attacker.active_strike = Some(heavy);
        let tick25 = resolve_combat_tick(CombatRuleset::PvpDuel, &[attacker, defender]).unwrap();
        let out25 = tick25.outcomes[&ActorId(2)];
        assert_eq!(out25.staggered_ticks, STAGGER_DURATION_TICKS);
        assert_eq!(
            out25.post_stagger_immunity_ticks,
            POST_STAGGER_IMMUNITY_TICKS
        );

        // Also verify a Staggered actor with 0 immunity still rejects poise breaks.
        let mut staggered_zero_imm = fighter(2, 1_200);
        staggered_zero_imm.poise_threshold = 70;
        staggered_zero_imm.post_stagger_immunity_ticks = 0;
        staggered_zero_imm.action = CombatActionState::Staggered { remaining_ticks: 5 };
        heavy.attack_id = 201;
        attacker.active_strike = Some(heavy);
        let res_zero =
            resolve_combat_tick(CombatRuleset::PvpDuel, &[attacker, staggered_zero_imm]).unwrap();
        assert_eq!(res_zero.outcomes[&ActorId(2)].staggered_ticks, 0);
        assert_eq!(res_zero.outcomes[&ActorId(2)].poise_damage_taken, 0);
    }

    #[test]
    fn simultaneous_attackers_id_swap_invariance_for_proration_and_guard() {
        let make_light = |id: u64| {
            let mut a = fighter(id, 0);
            a.action = CombatActionState::Active;
            a.active_strike = Some(StrikeSpec::light(1, [1, 0]));
            a
        };
        let make_heavy = |id: u64| {
            let mut a = fighter(id, 0);
            a.action = CombatActionState::Active;
            a.active_strike = Some(StrikeSpec::heavy(2, [1, 0]));
            a
        };

        // 1. Unblocked simultaneous hits (100 + 160) on fresh and mid-combo defender.
        for initial_combo in [0u8, 1u8, 2u8] {
            let mut defender = fighter(100, 1_200);
            defender.combo_hits_received = initial_combo;

            let res_lh = resolve_combat_tick(
                CombatRuleset::PvpDuel,
                &[make_light(1), make_heavy(2), defender],
            )
            .unwrap();
            let res_hl = resolve_combat_tick(
                CombatRuleset::PvpDuel,
                &[make_heavy(1), make_light(2), defender],
            )
            .unwrap();

            let out_lh = res_lh.outcomes[&ActorId(100)];
            let out_hl = res_hl.outcomes[&ActorId(100)];
            assert_eq!(
                out_lh, out_hl,
                "unblocked outcome must be bit-identical under attacker ID swap (combo={initial_combo})"
            );
            assert_eq!(out_lh.combo_hits_received, initial_combo + 2);
            if initial_combo == 0 {
                assert_eq!(out_lh.damage_taken, 260);
            } else if initial_combo == 1 {
                assert_eq!(out_lh.damage_taken, 221);
            }
        }

        // 2. Guard depletion across hold (250), exact-drain (210), and break (150, 100) regimes.
        for initial_stamina in [100u16, 150u16, 210u16, 250u16] {
            let mut defender = fighter(100, 1_200);
            defender.stamina = initial_stamina;
            defender.action = CombatActionState::Guard {
                facing: [-1, 0],
                guard_ticks: 5,
            };

            let res_lh = resolve_combat_tick(
                CombatRuleset::PvpDuel,
                &[make_light(1), make_heavy(2), defender],
            )
            .unwrap();
            let res_hl = resolve_combat_tick(
                CombatRuleset::PvpDuel,
                &[make_heavy(1), make_light(2), defender],
            )
            .unwrap();

            let out_lh = res_lh.outcomes[&ActorId(100)];
            let out_hl = res_hl.outcomes[&ActorId(100)];
            assert_eq!(
                out_lh, out_hl,
                "guard outcome must be bit-identical under attacker ID swap (stamina={initial_stamina})"
            );
            if initial_stamina < 210 {
                assert_eq!(out_lh.stamina, 0);
                assert!(out_lh.exhausted);
                assert_eq!(out_lh.guard_broken_ticks, GUARD_BROKEN_DURATION_TICKS);
                assert_eq!(out_lh.damage_taken, 65);
            } else {
                assert_eq!(out_lh.stamina, initial_stamina - 210);
                assert_eq!(out_lh.guard_broken_ticks, 0);
                assert_eq!(out_lh.damage_taken, 65);
                assert_eq!(out_lh.exhausted, initial_stamina == 210);
            }
        }
    }

    #[test]
    fn active_strike_deduplicates_contact_across_three_active_ticks() {
        let mut attacker = fighter(1, 0);
        attacker.action = CombatActionState::Active;
        let mut strike = StrikeSpec::light(42, [1, 0]);
        strike.pushback_mm = 0;
        attacker.active_strike = Some(strike);

        let mut target_a = fighter(2, 1_200);
        // Target B starts out of reach on tick 1, then steps in on tick 2.
        let mut target_b = fighter(3, 4_000);

        // Tick 1: target A takes 100 damage; target B is out of reach.
        let t1 =
            resolve_combat_tick(CombatRuleset::PvpDuel, &[attacker, target_a, target_b]).unwrap();
        assert_eq!(t1.outcomes[&ActorId(2)].damage_taken, 100);
        assert_eq!(t1.outcomes[&ActorId(3)].damage_taken, 0);
        assert!(!t1.outcomes[&ActorId(1)].whiffed);
        assert!(
            t1.outcomes[&ActorId(1)]
                .active_contacts
                .contains(42, ActorId(2))
        );
        attacker = apply_outcome(&attacker, &t1.outcomes[&ActorId(1)]);
        target_a = apply_outcome(&target_a, &t1.outcomes[&ActorId(2)]);
        target_b = apply_outcome(&target_b, &t1.outcomes[&ActorId(3)]);

        // Tick 2: same attack_id=42 still active; target A is deduplicated (0 dmg),
        // target B steps into range and gets hit once; attacker does not whiff.
        target_b.pos_mm = [1_200, 850, 0];
        let t2 =
            resolve_combat_tick(CombatRuleset::PvpDuel, &[attacker, target_a, target_b]).unwrap();
        assert_eq!(t2.outcomes[&ActorId(2)].damage_taken, 0);
        assert_eq!(t2.outcomes[&ActorId(3)].damage_taken, 100);
        assert!(!t2.outcomes[&ActorId(1)].whiffed);
        assert!(!t2.events.iter().any(|e| matches!(
            e,
            CombatEvent::Hit {
                defender: ActorId(2),
                ..
            }
        )));
        attacker = apply_outcome(&attacker, &t2.outcomes[&ActorId(1)]);
        target_a = apply_outcome(&target_a, &t2.outcomes[&ActorId(2)]);
        target_b = apply_outcome(&target_b, &t2.outcomes[&ActorId(3)]);

        // Tick 3: same attack_id=42 final active tick; both A and B deduplicated,
        // zero hits and zero spurious whiff.
        let t3 =
            resolve_combat_tick(CombatRuleset::PvpDuel, &[attacker, target_a, target_b]).unwrap();
        assert_eq!(t3.outcomes[&ActorId(2)].damage_taken, 0);
        assert_eq!(t3.outcomes[&ActorId(3)].damage_taken, 0);
        assert!(!t3.outcomes[&ActorId(1)].whiffed);
        assert!(t3.events.is_empty());
        attacker = apply_outcome(&attacker, &t3.outcomes[&ActorId(1)]);
        target_a = apply_outcome(&target_a, &t3.outcomes[&ActorId(2)]);

        // Tick 4: a fresh activation (attack_id=43) hits target A again.
        strike.attack_id = 43;
        attacker.active_strike = Some(strike);
        let t4 = resolve_combat_tick(CombatRuleset::PvpDuel, &[attacker, target_a]).unwrap();
        assert_eq!(t4.outcomes[&ActorId(2)].damage_taken, 85);

        // Also verify PerfectEvade on tick 1 deduplicates ticks 2-3 (no repeat refund
        // and no delayed hit once i-frames end).
        let mut ev_att = fighter(1, 0);
        ev_att.action = CombatActionState::Active;
        strike.attack_id = 77;
        ev_att.active_strike = Some(strike);
        let mut ev_def = fighter(2, 1_200);
        ev_def.stamina = 300;
        ev_def.action = CombatActionState::Dodge { offset: 8 };

        let e1 = resolve_combat_tick(CombatRuleset::PvpDuel, &[ev_att, ev_def]).unwrap();
        assert_eq!(e1.outcomes[&ActorId(2)].stamina, 420);
        assert_eq!(e1.outcomes[&ActorId(2)].damage_taken, 0);
        ev_att = apply_outcome(&ev_att, &e1.outcomes[&ActorId(1)]);
        ev_def = apply_outcome(&ev_def, &e1.outcomes[&ActorId(2)]);

        // Tick 2 still in PerfectEvade offset 9: no second stamina refund.
        ev_def.action = CombatActionState::Dodge { offset: 9 };
        let e2 = resolve_combat_tick(CombatRuleset::PvpDuel, &[ev_att, ev_def]).unwrap();
        assert_eq!(e2.outcomes[&ActorId(2)].stamina, 420);
        assert_eq!(e2.outcomes[&ActorId(2)].damage_taken, 0);
        ev_att = apply_outcome(&ev_att, &e2.outcomes[&ActorId(1)]);
        ev_def = apply_outcome(&ev_def, &e2.outcomes[&ActorId(2)]);

        // Tick 3 leaves i-frames (Neutral): already evaded this activation, 0 damage.
        ev_def.action = CombatActionState::Neutral;
        let e3 = resolve_combat_tick(CombatRuleset::PvpDuel, &[ev_att, ev_def]).unwrap();
        assert_eq!(e3.outcomes[&ActorId(2)].damage_taken, 0);
    }

    #[test]
    fn active_strike_with_17_zero_pushback_targets_never_double_hits_across_ticks() {
        let mut attacker = fighter(1, 0);
        attacker.action = CombatActionState::Active;
        let mut strike = StrikeSpec::light(99, [1, 0]);
        strike.pushback_mm = 0;
        strike.cos_half_permille = FULL_CIRCLE_COS_PERMILLE;
        attacker.active_strike = Some(strike);

        // 17 surviving zero-pushback targets inside the hitbox at distinct distances;
        // target 18 (the 17th target, farthest at 1_800 mm) is outside the 16-target cleave cap.
        let mut roster = Vec::with_capacity(18);
        roster.push(attacker);
        for idx in 0..17u64 {
            let mut target = fighter(idx + 2, 1_000 + (idx as i64) * 50);
            target.hp = 1_000;
            target.max_hp = 1_000;
            roster.push(target);
        }

        let mut hit_counts = BTreeMap::<ActorId, u32>::new();
        for target in &roster[1..] {
            hit_counts.insert(target.actor_id, 0);
        }

        let mut scratch = CombatScratch::with_capacity(roster.len());
        let (tick_hits, used) = crate::heap::allocated(|| {
            let mut per_tick = [0usize; 3];
            for (tick_idx, slot) in per_tick.iter_mut().enumerate() {
                let view = scratch.resolve(CombatRuleset::PvpDuel, &roster).unwrap();
                let hits_this_tick = view
                    .events
                    .iter()
                    .filter(|e| matches!(e, CombatEvent::Hit { .. }))
                    .count();
                *slot = hits_this_tick;

                let att_out = view.outcome(ActorId(1)).unwrap();
                assert!(!att_out.whiffed, "tick {tick_idx}");
                assert_eq!(att_out.active_contacts.len as usize, MAX_ACTIVE_CONTACTS);
                assert_eq!(att_out.active_contacts.remaining_capacity(), 0);

                for actor in &mut roster {
                    let out = view.outcome(actor.actor_id).unwrap();
                    if actor.actor_id != ActorId(1) && out.damage_taken > 0 {
                        *hit_counts.get_mut(&actor.actor_id).unwrap() += 1;
                    }
                    *actor = apply_outcome(actor, out);
                }
            }
            per_tick
        });

        assert_eq!(used.calls, 0);
        assert_eq!(used.bytes, 0);
        assert_eq!(tick_hits, [MAX_ACTIVE_CONTACTS, 0, 0]);

        // Every one of the 17 targets receives at most 1 hit across all 3 ticks;
        // closest 16 targets take 1 hit and farthest target (ActorId(18)) takes 0.
        assert_eq!(hit_counts[&ActorId(18)], 0);
        let mut total_hits = 0u32;
        for (&actor_id, &count) in &hit_counts {
            assert!(
                count <= 1,
                "target {actor_id:?} was hit {count} times in one activation"
            );
            total_hits += count;
        }
        assert_eq!(total_hits, MAX_ACTIVE_CONTACTS as u32);

        // Also verify equal-distance 17-target cleave cap is permutation-invariant
        // and produces 0 hits on ticks 2-3.
        let mut eq_roster = Vec::with_capacity(18);
        eq_roster.push(attacker);
        for idx in 0..17u64 {
            eq_roster.push(fighter(idx + 2, 1_200));
        }
        let mut rev_roster = eq_roster.clone();
        rev_roster.reverse();
        let eq_fwd = resolve_combat_tick(CombatRuleset::PvpDuel, &eq_roster).unwrap();
        let eq_rev = resolve_combat_tick(CombatRuleset::PvpDuel, &rev_roster).unwrap();
        assert_eq!(eq_fwd, eq_rev);
        assert_eq!(
            eq_fwd
                .events
                .iter()
                .filter(|e| matches!(e, CombatEvent::Hit { .. }))
                .count(),
            MAX_ACTIVE_CONTACTS
        );
    }

    #[test]
    fn scratch_sparse_to_dense_ten_overlapping_attackers_zero_alloc() {
        // Sparse roster: 2 distant combatants (0 contacts).
        let mut s0 = fighter(1, 0);
        s0.action = CombatActionState::Active;
        s0.active_strike = Some(StrikeSpec::light(1, [1, 0]));
        let s1 = fighter(2, 10_000);
        let sparse = [s0, s1];

        // Dense roster: 10 mutually overlapping active attackers generating all
        // 10 * 9 = 90 directed pairs, with distinct poise thresholds so every pair
        // resolves as an ArmoredTrade hit plus stagger events (worst-case events).
        let dense_trades: Vec<CombatantSnapshot> = (0..10u64)
            .map(|i| {
                let mut f = fighter(i + 1, 0);
                f.action = CombatActionState::Active;
                f.poise_threshold = 50 + (i as u32) * 10;
                let mut spec = StrikeSpec::heavy((i as u32) + 1, [1, 0]);
                spec.cos_half_permille = FULL_CIRCLE_COS_PERMILLE;
                spec.poise_damage = 100;
                f.active_strike = Some(spec);
                f
            })
            .collect();

        // Dense mutual-clash roster: 10 identical-poise overlapping attackers.
        let dense_clashes: Vec<CombatantSnapshot> = (0..10u64)
            .map(|i| {
                let mut f = fighter(i + 1, 0);
                f.action = CombatActionState::Active;
                let mut spec = StrikeSpec::light((i as u32) + 1, [1, 0]);
                spec.cos_half_permille = FULL_CIRCLE_COS_PERMILLE;
                f.active_strike = Some(spec);
                f
            })
            .collect();

        let mut scratch = CombatScratch::with_capacity(10);
        let ((trade_events, clash_events), used) = crate::heap::allocated(|| {
            let _ = scratch.resolve(CombatRuleset::PvpDuel, &sparse).unwrap();
            let trade_view = scratch
                .resolve(CombatRuleset::PvpDuel, &dense_trades)
                .unwrap();
            let te = trade_view.events.len();
            let clash_view = scratch
                .resolve(CombatRuleset::PvpDuel, &dense_clashes)
                .unwrap();
            let ce = clash_view.events.len();
            (te, ce)
        });
        assert_eq!(used.calls, 0);
        assert_eq!(used.bytes, 0);
        // 90 Hit events + 10 Staggered events = 100 events in dense trade tick.
        assert_eq!(trade_events, 100);
        // 10 * 9 / 2 = 45 Clash events in dense clash tick.
        assert_eq!(clash_events, 45);
    }

    #[test]
    fn coincident_position_identical_facing_clash_separates_oppositely() {
        for (facing_a, facing_b) in [
            ([1i16, 0], [1i16, 0]),
            ([3, 4], [3, 4]),
            ([1, 0], [2, 0]),
            ([i16::MIN, 0], [i16::MIN, 0]),
        ] {
            let mut a = fighter(10, 0);
            a.action = CombatActionState::Active;
            a.active_strike = Some(StrikeSpec::light(1, facing_a));

            let mut b = fighter(20, 0);
            b.action = CombatActionState::Active;
            b.active_strike = Some(StrikeSpec::light(2, facing_b));

            let res_ab = resolve_combat_tick(CombatRuleset::PvpDuel, &[a, b]).unwrap();
            let res_ba = resolve_combat_tick(CombatRuleset::PvpDuel, &[b, a]).unwrap();
            assert_eq!(res_ab, res_ba);

            let out_a = res_ab.outcomes[&ActorId(10)];
            let out_b = res_ab.outcomes[&ActorId(20)];
            assert!(out_a.clashed && out_b.clashed);
            assert_ne!(out_a.pushback_delta_mm, [0, 0, 0]);
            assert_eq!(
                out_a.pushback_delta_mm,
                [-out_b.pushback_delta_mm[0], 0, -out_b.pushback_delta_mm[2],],
                "coincident clash must apply exact opposite vectors for facings {facing_a:?} / {facing_b:?}"
            );
            let sep = horizontal_distance_mm(out_a.final_pos_mm, out_b.final_pos_mm);
            assert!(
                sep >= u64::from(CLASH_MIN_PUSHBACK_MM) * 2 - 2,
                "expected full separation, got {sep} for facings {facing_a:?} / {facing_b:?}"
            );
        }
    }

    #[test]
    fn horizontal_distance_mm_exact_at_extreme_coordinates() {
        let edge = (1i64 << 62) + 1;
        assert_eq!(
            horizontal_distance_mm([0, 0, 0], [edge, 0, 0]),
            (1u64 << 62) + 1
        );
        assert_eq!(
            horizontal_distance_mm([0, 0, 0], [0, 0, edge]),
            (1u64 << 62) + 1
        );
        assert_eq!(
            horizontal_distance_mm([i64::MIN, 0, 0], [i64::MAX, 0, 0]),
            u64::MAX
        );
        // [0, 0, 0] to [i64::MAX, 0, i64::MAX]: exact distance < u64::MAX, must not saturate.
        let diag = horizontal_distance_mm([0, 0, 0], [i64::MAX, 0, i64::MAX]);
        let expected_diag =
            (2u128 * u128::from(i64::MAX as u64) * u128::from(i64::MAX as u64)).isqrt() as u64;
        assert_eq!(diag, expected_diag);
        assert!(diag < u64::MAX);
        // [i64::MIN, 0, i64::MIN] to [i64::MAX, 0, i64::MAX]: exact distance > u64::MAX, saturates.
        assert_eq!(
            horizontal_distance_mm([i64::MIN, 0, i64::MIN], [i64::MAX, 0, i64::MAX]),
            u64::MAX
        );
    }

    #[test]
    fn scratch_hot_path_performs_zero_heap_allocations_and_rejects_duplicates() {
        let mut a = fighter(1, 0);
        a.action = CombatActionState::Active;
        a.active_strike = Some(StrikeSpec::light(1, [1, 0]));
        let mut b = fighter(2, 1_800);
        b.action = CombatActionState::Guard {
            facing: [-1, 0],
            guard_ticks: 2,
        };
        let mut c = fighter(3, 1_600);
        c.pos_mm[2] = 400;
        c.action = CombatActionState::Dodge { offset: 5 };
        let roster = [c, a, b];

        // Duplicate ID rejection.
        assert_eq!(
            resolve_combat_tick(CombatRuleset::PvpDuel, &[a, a]),
            Err(CombatError::DuplicateActorId(ActorId(1)))
        );

        let mut scratch = CombatScratch::with_capacity(8);
        // Warm up once, then verify 1,000 ticks perform zero heap allocations.
        let _ = scratch.resolve(CombatRuleset::PvpDuel, &roster).unwrap();
        let ((), used) = crate::heap::allocated(|| {
            for _ in 0..1_000 {
                let view = scratch.resolve(CombatRuleset::PvpDuel, &roster).unwrap();
                std::hint::black_box(view.outcomes.len());
                std::hint::black_box(view.events.len());
            }
        });
        assert_eq!(used.calls, 0);
        assert_eq!(used.bytes, 0);
    }

    #[test]
    fn geometry_cone_vertical_rise_overlap_clash_and_json_digest_parity() {
        let mut attacker = fighter(1, 0);
        attacker.pos_mm = position_mm_to_i64(PositionMm([0, 850, 0]));
        attacker.action = CombatActionState::Active;
        let spec = StrikeSpec::light(9, [1, 0]);
        attacker.active_strike = Some(spec);

        // Behind the 90-degree frontal cone misses.
        let behind = fighter(2, -1_200);
        assert!(!swing_touches(&spec, attacker.pos_mm, behind.pos_mm));

        // Vertical rise boundary: rise (500) + half-segment (550) + radius (300) = 1350 mm.
        let mut high_in = fighter(2, 1_200);
        high_in.pos_mm[1] = 850 + 1_350;
        assert!(swing_touches(&spec, attacker.pos_mm, high_in.pos_mm));
        let mut high_out = high_in;
        high_out.pos_mm[1] = 850 + 1_351;
        assert!(!swing_touches(&spec, attacker.pos_mm, high_out.pos_mm));

        // Identical-position mutual clash pushes apart symmetrically along negated facings.
        let mut a = fighter(10, 0);
        a.action = CombatActionState::Active;
        a.active_strike = Some(StrikeSpec::light(1, [1, 0]));
        let mut b = fighter(20, 0);
        b.action = CombatActionState::Active;
        b.active_strike = Some(StrikeSpec::light(2, [-1, 0]));
        let res_ab = resolve_combat_tick(CombatRuleset::PvpDuel, &[a, b]).unwrap();
        let res_ba = resolve_combat_tick(CombatRuleset::PvpDuel, &[b, a]).unwrap();
        assert_eq!(
            res_ab.outcomes[&ActorId(10)].pushback_delta_mm[0],
            -i64::from(CLASH_MIN_PUSHBACK_MM)
        );
        assert_eq!(
            res_ab.outcomes[&ActorId(20)].pushback_delta_mm[0],
            i64::from(CLASH_MIN_PUSHBACK_MM)
        );

        // JSON round-trip and canonical BLAKE3 digest parity across permutations.
        let json = serde_json::to_vec(&res_ab).unwrap();
        let decoded: CombatTickResolution = serde_json::from_slice(&json).unwrap();
        assert_eq!(decoded, res_ab);
        assert_eq!(
            crate::digest(&res_ab).unwrap(),
            crate::digest(&res_ba).unwrap()
        );
    }

    fn arb_ruleset() -> impl Strategy<Value = CombatRuleset> {
        prop_oneof![Just(CombatRuleset::Pve), Just(CombatRuleset::PvpDuel)]
    }

    fn arb_faction() -> impl Strategy<Value = CombatFaction> {
        prop_oneof![Just(CombatFaction::Player), Just(CombatFaction::HostileNpc)]
    }

    fn arb_action() -> impl Strategy<Value = CombatActionState> {
        prop_oneof![
            Just(CombatActionState::Neutral),
            Just(CombatActionState::Startup),
            Just(CombatActionState::Active),
            any::<bool>().prop_map(|punishable| CombatActionState::Recovery { punishable }),
            (any::<[i16; 2]>(), 0u8..=16u8).prop_map(|(facing, guard_ticks)| {
                CombatActionState::Guard {
                    facing,
                    guard_ticks,
                }
            }),
            (0u8..=12u8).prop_map(|offset| CombatActionState::Dodge { offset }),
            (1u8..=24u8)
                .prop_map(|remaining_ticks| CombatActionState::GuardBroken { remaining_ticks }),
            (1u8..=18u8)
                .prop_map(|remaining_ticks| CombatActionState::Staggered { remaining_ticks }),
        ]
    }

    fn arb_strike() -> impl Strategy<Value = StrikeSpec> {
        (
            any::<u32>(),
            prop_oneof![Just(StrikeWeight::Light), Just(StrikeWeight::Heavy)],
            (-1000i16..=1000i16, -1000i16..=1000i16),
            (500u32..=4_000u32, -1_000i16..=1_000i16, 0u32..=1_000u32),
            (1u32..=300u32, 0u32..=150u32, 0u32..=120u32),
            (0u8..=24u8, 0u8..=20u8, 0u8..=10u8),
            (0u16..=200u16, 0u16..=1_000u16, 0u32..=1_000u32, 0u8..=12u8),
        )
            .prop_map(
                |(
                    attack_id,
                    weight,
                    (fx, fz),
                    (reach_mm, cos_half_permille, rise_mm),
                    (base_damage, poise_damage, hyper_armor_poise),
                    (hitstun_ticks, blockstun_ticks, hitstop_ticks),
                    (guard_stamina_cost, chip_permille, pushback_mm, whiff_extra_recovery_ticks),
                )| StrikeSpec {
                    attack_id,
                    weight,
                    facing: if fx == 0 && fz == 0 { [1, 0] } else { [fx, fz] },
                    reach_mm,
                    cos_half_permille,
                    rise_mm,
                    base_damage,
                    poise_damage,
                    hyper_armor_poise,
                    hitstun_ticks,
                    blockstun_ticks,
                    hitstop_ticks,
                    guard_stamina_cost,
                    chip_permille,
                    pushback_mm,
                    whiff_extra_recovery_ticks,
                },
            )
    }

    fn arb_combatant(actor_id: u64) -> impl Strategy<Value = CombatantSnapshot> {
        (
            arb_faction(),
            (-4_000i64..=4_000i64, -500i64..=500i64, -4_000i64..=4_000i64),
            (-200i32..=200i32, -50i32..=50i32, -200i32..=200i32),
            (0u32..=1_000u32, 1u32..=1_000u32),
            (0u16..=MAX_STAMINA, 1u16..=MAX_STAMINA, any::<bool>()),
            (0u32..=200u32, 0u32..=200u32, 0u8..=8u8, 0u8..=10u8),
            (
                any::<bool>(),
                prop_oneof![Just(None), Just(Some(1)), Just(Some(2))],
            ),
            arb_action(),
            prop::option::of(arb_strike()),
            any::<bool>(),
        )
            .prop_map(
                move |(
                    faction,
                    (x, y, z),
                    (dx, dy, dz),
                    (hp, max_hp),
                    (stamina, max_stamina, exhausted),
                    (poise_damage_taken, poise_threshold, combo_hits_received, immunity),
                    (in_sanctuary, duel_id),
                    action,
                    active_strike,
                    held,
                )| CombatantSnapshot {
                    actor_id: ActorId(actor_id),
                    faction,
                    pos_mm: [x, y, z],
                    move_delta_mm: [dx, dy, dz],
                    hp: hp.min(max_hp),
                    max_hp,
                    stamina: stamina.min(max_stamina),
                    max_stamina,
                    exhausted,
                    poise_damage_taken,
                    poise_threshold,
                    combo_hits_received,
                    post_stagger_immunity_ticks: immunity,
                    in_sanctuary,
                    duel_id,
                    action,
                    active_strike,
                    held,
                    active_contacts: ActiveAttackContacts::empty(),
                },
            )
    }

    fn arb_extreme_strike() -> impl Strategy<Value = StrikeSpec> {
        (
            any::<u32>(),
            prop_oneof![Just(StrikeWeight::Light), Just(StrikeWeight::Heavy)],
            any::<[i16; 2]>(),
            (any::<u32>(), any::<i16>(), any::<u32>()),
            (any::<u32>(), any::<u32>(), any::<u32>()),
            (any::<u8>(), any::<u8>(), any::<u8>()),
            (any::<u16>(), any::<u16>(), any::<u32>(), any::<u8>()),
        )
            .prop_map(
                |(
                    attack_id,
                    weight,
                    facing,
                    (reach_mm, cos_half_permille, rise_mm),
                    (base_damage, poise_damage, hyper_armor_poise),
                    (hitstun_ticks, blockstun_ticks, hitstop_ticks),
                    (guard_stamina_cost, chip_permille, pushback_mm, whiff_extra_recovery_ticks),
                )| StrikeSpec {
                    attack_id,
                    weight,
                    facing,
                    reach_mm,
                    cos_half_permille,
                    rise_mm,
                    base_damage,
                    poise_damage,
                    hyper_armor_poise,
                    hitstun_ticks,
                    blockstun_ticks,
                    hitstop_ticks,
                    guard_stamina_cost,
                    chip_permille,
                    pushback_mm,
                    whiff_extra_recovery_ticks,
                },
            )
    }

    fn arb_extreme_combatant(actor_id: u64) -> impl Strategy<Value = CombatantSnapshot> {
        (
            arb_faction(),
            any::<[i64; 3]>(),
            any::<[i32; 3]>(),
            (any::<u32>(), any::<u32>()),
            (any::<u16>(), any::<u16>(), any::<bool>()),
            (any::<u32>(), any::<u32>(), any::<u8>(), any::<u8>()),
            (any::<bool>(), any::<Option<u64>>()),
            arb_action(),
            prop::option::of(arb_extreme_strike()),
            any::<bool>(),
        )
            .prop_map(
                move |(
                    faction,
                    pos_mm,
                    move_delta_mm,
                    (hp, max_hp),
                    (stamina, max_stamina, exhausted),
                    (poise_damage_taken, poise_threshold, combo_hits_received, immunity),
                    (in_sanctuary, duel_id),
                    action,
                    active_strike,
                    held,
                )| CombatantSnapshot {
                    actor_id: ActorId(actor_id),
                    faction,
                    pos_mm,
                    move_delta_mm,
                    hp,
                    max_hp,
                    stamina,
                    max_stamina,
                    exhausted,
                    poise_damage_taken,
                    poise_threshold,
                    combo_hits_received,
                    post_stagger_immunity_ticks: immunity,
                    in_sanctuary,
                    duel_id,
                    action,
                    active_strike,
                    held,
                    active_contacts: ActiveAttackContacts::empty(),
                },
            )
    }

    proptest! {
        #![proptest_config(ProptestConfig {
            failure_persistence: None,
            cases: 128,
            ..ProptestConfig::default()
        })]

        #[test]
        fn proptest_permutation_order_invariance(
            ruleset in arb_ruleset(),
            c0 in arb_combatant(10),
            c1 in arb_combatant(20),
            c2 in arb_combatant(30),
            c3 in arb_combatant(40),
            c4 in arb_combatant(50),
            seed in any::<u64>(),
        ) {
            let base_roster = vec![c0, c1, c2, c3, c4];
            let baseline = resolve_combat_tick(ruleset, &base_roster).unwrap();

            // Deterministic Fisher-Yates shuffle from `seed`.
            let mut shuffled = base_roster.clone();
            let mut state = seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
            for i in (1..shuffled.len()).rev() {
                state ^= state >> 12;
                state ^= state << 25;
                state ^= state >> 27;
                let j = (state.wrapping_mul(0x2545_F491_4F6C_DD1D) as usize) % (i + 1);
                shuffled.swap(i, j);
            }
            let permuted = resolve_combat_tick(ruleset, &shuffled).unwrap();
            prop_assert_eq!(&baseline, &permuted);

            let mut reversed = base_roster;
            reversed.reverse();
            let rev_res = resolve_combat_tick(ruleset, &reversed).unwrap();
            prop_assert_eq!(&baseline, &rev_res);
        }

        #[test]
        fn proptest_extreme_inputs_never_panic_and_preserve_bounds(
            ruleset in arb_ruleset(),
            c0 in arb_extreme_combatant(1),
            c1 in arb_extreme_combatant(2),
            c2 in arb_extreme_combatant(3),
        ) {
            let roster = [c0, c1, c2];
            let res = resolve_combat_tick(ruleset, &roster).unwrap();
            prop_assert_eq!(res.outcomes.len(), roster.len());
            for snap in &roster {
                let out = res.outcomes[&snap.actor_id];
                let clamped_initial_hp = snap.hp.min(snap.max_hp);
                prop_assert!(out.hp <= out.max_hp);
                prop_assert!(out.stamina <= out.max_stamina);
                prop_assert_eq!(out.hp.saturating_add(out.damage_taken), clamped_initial_hp);
                prop_assert_eq!(out.defeated, out.hp == 0);
            }
        }

        #[test]
        fn proptest_stamina_hp_conservation_and_no_consecutive_stunlock(
            ruleset in arb_ruleset(),
            mut a in arb_combatant(1),
            mut b in arb_combatant(2),
            actions_a in prop::collection::vec((arb_action(), prop::option::of(arb_strike())), 1..=12),
            actions_b in prop::collection::vec((arb_action(), prop::option::of(arb_strike())), 1..=12),
        ) {
            a.pos_mm = [0, 850, 0];
            b.pos_mm = [1_500, 850, 0];
            let steps = actions_a.len().min(actions_b.len());
            for step in 0..steps {
                a.action = actions_a[step].0;
                a.active_strike = actions_a[step].1;
                b.action = actions_b[step].0;
                b.active_strike = actions_b[step].1;

                let prev_a_hp = a.hp.min(a.max_hp);
                let prev_b_hp = b.hp.min(b.max_hp);
                let prev_a_imm = a.post_stagger_immunity_ticks;
                let prev_b_imm = b.post_stagger_immunity_ticks;

                let res = resolve_combat_tick(ruleset, &[a, b]).unwrap();
                let out_a = res.outcomes[&ActorId(1)];
                let out_b = res.outcomes[&ActorId(2)];

                prop_assert!(out_a.hp <= prev_a_hp && out_a.hp <= out_a.max_hp);
                prop_assert!(out_b.hp <= prev_b_hp && out_b.hp <= out_b.max_hp);
                prop_assert!(out_a.stamina <= out_a.max_stamina);
                prop_assert!(out_b.stamina <= out_b.max_stamina);
                prop_assert_eq!(out_a.hp + out_a.damage_taken, prev_a_hp);
                prop_assert_eq!(out_b.hp + out_b.damage_taken, prev_b_hp);

                if prev_a_imm > 0 || matches!(a.action, CombatActionState::Staggered { .. }) {
                    prop_assert_eq!(out_a.staggered_ticks, 0);
                }
                if prev_b_imm > 0 || matches!(b.action, CombatActionState::Staggered { .. }) {
                    prop_assert_eq!(out_b.staggered_ticks, 0);
                }
                if matches!(a.action, CombatActionState::Staggered { .. }) {
                    prop_assert_eq!(out_a.post_stagger_immunity_ticks, prev_a_imm);
                }
                if matches!(b.action, CombatActionState::Staggered { .. }) {
                    prop_assert_eq!(out_b.post_stagger_immunity_ticks, prev_b_imm);
                }
                if out_a.staggered_ticks > 0 {
                    prop_assert!(out_a.post_stagger_immunity_ticks >= POST_STAGGER_IMMUNITY_TICKS);
                }
                if out_b.staggered_ticks > 0 {
                    prop_assert!(out_b.post_stagger_immunity_ticks >= POST_STAGGER_IMMUNITY_TICKS);
                }

                a = apply_outcome(&a, &out_a);
                b = apply_outcome(&b, &out_b);
            }
        }
    }
}
